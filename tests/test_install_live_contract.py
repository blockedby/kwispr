#!/usr/bin/env python3
"""Kwispr Live in the source install and its update, with fake builds."""

from __future__ import annotations

import hashlib
import importlib.util
import json
import os
import shutil
import stat
import subprocess
import sys
import tempfile
import time
import unittest
from pathlib import Path

REPO_ROOT = Path(__file__).resolve().parents[1]
INSTALLER = REPO_ROOT / "install.sh"

spec = importlib.util.spec_from_file_location("kwispr_update_live", REPO_ROOT / "kwispr-update.py")
updater = importlib.util.module_from_spec(spec)
sys.modules[spec.name] = updater
spec.loader.exec_module(updater)

# Stands in for every container: the "Live build" writes programs into /target.
FAKE_PODMAN = r"""#!/usr/bin/env bash
[[ $1 == run ]] || exit 0
target=
for arg in "$@"; do [[ $arg != *:/target:z ]] || target=${arg%:/target:z}; done
[[ -n $target ]] || exit 0
[[ -z ${FAKE_LIVE_FAIL:-} ]] || { echo 'fake compile error' >&2; exit 101; }
mkdir -p "$target/release/engine-lib"
printf 'new app\n' >"$target/release/kwispr-live"
printf 'new engine\n' >"$target/release/kwispr-engine"
chmod +x "$target/release/kwispr-live" "$target/release/kwispr-engine"
printf 'lib\n' >"$target/release/engine-lib/libtranscribe.so.0.6"
"""


class LiveInstallTest(unittest.TestCase):
    def setUp(self) -> None:
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.root = Path(tmp.name)
        self.home = self.root / "home"
        # The default layout: ~/.local, as the updater of an installed 1.1.x passes it.
        self.prefix = self.home / ".local"
        self.config = self.home / ".config"
        self.live = self.prefix / "share" / "kwispr-live"
        self.metadata = self.prefix / "share" / "kwispr" / "install.json"
        self.fake_bin = self.root / "bin"
        self.sessions = self.root / "sessions"
        onnx = self.root / "onnx"
        for directory in (self.home, self.fake_bin, self.sessions, onnx):
            directory.mkdir()
        (onnx / "libonnxruntime.so.1.32.0").write_text("onnx\n")
        (self.sessions / "plasma.desktop").write_text("[Desktop Entry]\n")
        self.tool("podman", FAKE_PODMAN)
        self.tool("kwin_wayland", "#!/bin/sh\necho 'kwin 6.4.2'\n")
        self.tool("uname", "#!/bin/sh\necho x86_64\n")
        for name in ("notify-send", "systemctl", "dbus-send", "kbuildsycoca6"):
            self.tool(name, "#!/bin/sh\nexit 0\n")
        kde = self.tool("kde-whisper", "#!/bin/sh\nexit 0\n")
        self.env = {
            "PATH": f"{self.fake_bin}{os.pathsep}{os.environ['PATH']}",
            "HOME": str(self.home),
            "KWISPR_KDE_BINARY": str(kde),
            "KWISPR_LEGACY_CONFIG": str(self.root / "no-legacy.env"),
            "KWISPR_PACMAN_BIN": "no-such-pacman",
            "KWISPR_LIVE_ONNXRUNTIME_DIR": str(onnx),
            "KWISPR_LIVE_SESSIONS_DIR": str(self.sessions),
        }

    def tool(self, name: str, body: str) -> Path:
        path = self.fake_bin / name
        path.write_text(body)
        path.chmod(0o755)
        return path

    def args_of_1_1_1(self) -> list[str]:
        """What source_install_args of v1.1.1 passes; it knows nothing about Live."""
        return ["--prefix", str(self.prefix), "--yes", "--plain", "--no-open-settings",
                "--without-local-stt", "--autostart", "--build-backend", "podman",
                "--no-systemd-actions"]

    def run_installer(self, args: list[str], **env: str) -> subprocess.CompletedProcess[str]:
        result = subprocess.run([str(INSTALLER), *args], cwd=REPO_ROOT, env={**self.env, **env},
                                text=True, capture_output=True, timeout=120)
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        return result

    def recorded(self) -> dict:
        return json.loads(self.metadata.read_text())

    def developer_copy(self) -> None:
        for name, text in {"bin/kwispr-live": "old app\n", "bin/kwispr-engine": "old engine\n",
                           "lib/engine/libtranscribe.so.0.6": "old lib\n",
                           "lib/libonnxruntime.so.1.32.0": "old onnx\n"}.items():
            path = self.live / name
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_text(text)
            path.chmod(0o755)

    def user_files(self) -> dict[Path, tuple[str, int]]:
        """Everything of the user's that an update must leave exactly as it is."""
        entry = "[Desktop Entry]\nExec=\"{}\"\nX-Edited-By-User=true\n"
        files = {
            self.config / "kwispr/config.env": (
                "KWISPR_BACKEND=openrouter-chat\nKWISPR_API_KEY='fake-key-123'\n"
                "KWISPR_MODEL=some/model\n", 0o600),
            self.config / "kwispr/live.toml": (
                'hotkey = "Meta+F7"\naudio_device = "fake-mic"\nwords = ["Kwispr", "свои слова"]\n'
                '[api]\nport = 18765\nnetwork_key = "fake-network-key"\n', 0o600),
            self.config / "autostart/org.kwispr.KdeWhisper.desktop": (
                entry.format(self.prefix / "bin/kde-whisper"), 0o600),
            self.config / "autostart/org.kwispr.Live.desktop": (
                entry.format(self.live / "bin/kwispr-live"), 0o640),
            self.home / ".local/share/kwispr/models/whisper.gguf": ("fake whisper\n", 0o600),
            self.live / "model/gigaam-mobile.bin": ("fake gigaam\n", 0o640),
            self.live / "cuda/libonnxruntime_providers_cuda.so": ("fake cuda\n", 0o750),
            self.live / "verified.json": ('{"fake": true}\n', 0o600),
        }
        for path, (text, mode) in files.items():
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_text(text, encoding="utf-8")
            path.chmod(mode)
        return self.snapshot(files)

    def snapshot(self, paths) -> dict[Path, tuple[str, int]]:
        return {path: (hashlib.sha256(path.read_bytes()).hexdigest(), stat.S_IMODE(path.stat().st_mode))
                for path in paths}

    def test_update_from_1_1_1_installs_live_on_a_capable_machine(self) -> None:
        result = self.run_installer(self.args_of_1_1_1())
        self.assertIn("This takes a while", result.stdout)
        self.assertEqual((self.live / "bin/kwispr-live").read_text(), "new app\n")
        self.assertEqual(os.readlink(self.live / "lib/libonnxruntime.so"), "libonnxruntime.so.1.32.0")
        entry = self.prefix / "share/applications/org.kwispr.Live.desktop"
        self.assertIn(f'Exec="{self.live}/bin/kwispr-live" --settings', entry.read_text())
        self.assertTrue((self.prefix / "share/icons/hicolor/scalable/apps/kwispr-live.svg").is_file())
        self.assertFalse((self.config / "autostart/org.kwispr.Live.desktop").exists())
        data = self.recorded()
        version = (REPO_ROOT / "VERSION").read_text().strip()
        self.assertEqual(data["live"], {"status": "installed", "covered": True,
                                        "path": str(self.live), "version": version})
        # What Kwispr Live looks for before offering updates of this copy.
        self.assertIs(data["options"]["with_live"], True)
        args = updater.source_install_args(updater.load_installation(self.metadata))
        self.assertIn("--with-live", args)
        # Recorded or not, nothing is built where KWin cannot run it.
        self.tool("kwin_wayland", "#!/bin/sh\necho 'kwin 6.3.6'\n")
        self.assertNotIn("Building Kwispr Live", self.run_installer(args).stdout)

    def test_update_from_1_1_1_skips_live_on_an_incapable_machine(self) -> None:
        cases = {
            "old KWin": ({}, "6.3.6"),
            "X11": ({"XDG_SESSION_TYPE": "x11"}, "6.8.4"),
            "GNOME": ({"XDG_CURRENT_DESKTOP": "GNOME"}, "6.8.4"),
            "server": ({"KWISPR_LIVE_SESSIONS_DIR": str(self.root / "none")}, "6.8.4"),
        }
        for name, (env, kwin) in cases.items():
            with self.subTest(name):
                self.tool("kwin_wayland", f"#!/bin/sh\necho 'kwin {kwin}'\n")
                result = self.run_installer(self.args_of_1_1_1(), **env)
                self.assertEqual(result.stdout.count("Kwispr Live skipped:"), 1)
                self.assertNotIn("Building Kwispr Live", result.stdout)
                self.assertFalse(self.live.exists())
                self.assertEqual(self.recorded()["live"]["status"], "skipped")
                self.assertNotIn("with_live", self.recorded()["options"])

    def test_update_keeps_every_setting_and_replaces_a_developer_copy(self) -> None:
        self.developer_copy()
        before = self.user_files()
        self.run_installer(self.args_of_1_1_1())
        self.assertEqual(self.snapshot(before), before)
        self.assertEqual((self.live / "bin/kwispr-live").read_text(), "new app\n")
        self.assertEqual((self.live / "previous/bin/kwispr-live").read_text(), "old app\n")

    def test_update_replaces_a_running_copy_without_stopping_it(self) -> None:
        self.developer_copy()
        program = self.live / "bin/kwispr-live"
        shutil.copy(shutil.which("sleep"), program)
        running = subprocess.Popen([str(program), "600"])
        self.addCleanup(running.wait)
        self.addCleanup(running.kill)
        time.sleep(0.2)
        result = self.run_installer(self.args_of_1_1_1())
        self.assertIsNone(running.poll())
        self.assertIn("left alone", result.stderr)
        self.assertEqual(program.read_text(), "new app\n")
        # Renamed over, not written into: the process still has the old file.
        self.assertTrue(os.readlink(f"/proc/{running.pid}/exe").endswith(" (deleted)"))

    def test_failed_live_build_keeps_the_old_copy_and_every_setting(self) -> None:
        self.developer_copy()
        before = self.user_files()
        result = self.run_installer(self.args_of_1_1_1(), FAKE_LIVE_FAIL="1")
        self.assertIn("Kwispr Live was NOT installed", result.stderr)
        self.assertIn("To retry now", result.stderr)
        self.assertNotIn("Kwispr Live installed", result.stdout)
        self.assertEqual((self.live / "bin/kwispr-live").read_text(), "old app\n")
        self.assertEqual(self.snapshot(before), before)
        self.assertTrue((self.prefix / "bin/kwispr").is_file())
        self.assertEqual(self.recorded()["live"]["status"], "failed")
        # The next update tries again.
        self.run_installer(self.args_of_1_1_1())
        self.assertEqual(self.recorded()["live"]["status"], "installed")

    def test_explicit_choice_is_recorded_and_replayed(self) -> None:
        for flag, value, status in (("--without-live", False, "skipped"), ("--with-live", True, "installed")):
            with self.subTest(flag):
                self.run_installer([*self.args_of_1_1_1(), flag])
                self.assertIs(self.recorded()["options"]["with_live"], value)
                args = updater.source_install_args(updater.load_installation(self.metadata))
                self.assertIn(flag, args)
                self.run_installer(args)
                self.assertEqual(self.recorded()["live"]["status"], status)

    def test_uninstall_removes_programs_and_keeps_models_and_settings(self) -> None:
        self.run_installer(self.args_of_1_1_1())
        before = self.user_files()
        del before[self.config / "autostart/org.kwispr.KdeWhisper.desktop"]
        del before[self.config / "autostart/org.kwispr.Live.desktop"]
        self.run_installer(["--prefix", str(self.prefix), "--uninstall", "--yes", "--plain",
                            "--no-systemd-actions"])
        for gone in (self.live / "bin", self.live / "lib", self.live / "previous",
                     self.prefix / "share/applications/org.kwispr.Live.desktop",
                     self.config / "autostart/org.kwispr.Live.desktop"):
            self.assertFalse(gone.exists(), gone)
        self.assertEqual(self.snapshot(before), before)

    def test_package_uses_the_same_onnx_runtime_pin(self) -> None:
        library = (REPO_ROOT / "realtime/scripts/live-lib.sh").read_text()
        pin = library.split("LIVE_ORT_SHA256=")[1].split()[0]
        self.assertIn(pin, (REPO_ROOT / "packaging/arch/PKGBUILD.in").read_text())


if __name__ == "__main__":
    unittest.main()
