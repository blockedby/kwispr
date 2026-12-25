#!/usr/bin/env python3
"""Self-update contracts: release lookup, verification and install commands.

All network traffic goes to a local fake GitHub server; nothing is installed.
"""

from __future__ import annotations

import hashlib
import importlib.util
import io
import json
import os
import sys
import tarfile
import tempfile
import threading
import unittest
from contextlib import redirect_stdout
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from unittest import mock

REPO_ROOT = Path(__file__).resolve().parents[1]
_spec = importlib.util.spec_from_file_location("kwispr_update", REPO_ROOT / "kwispr-update.py")
updater = importlib.util.module_from_spec(_spec)
assert _spec.loader is not None
sys.modules["kwispr_update"] = updater
_spec.loader.exec_module(updater)

REPO_PATH = "/repos/blockedby/kwispr/releases/latest"


class FakeGitHub:
    """Serves a latest-release document and its assets."""

    def __init__(self) -> None:
        self.release: dict = {}
        self.files: dict[str, bytes] = {}
        self.overrides: dict[str, bytes] = {}
        self.requests: list[str] = []
        fake = self

        class Handler(BaseHTTPRequestHandler):
            def log_message(self, *_args) -> None:
                pass

            def do_GET(self) -> None:  # noqa: N802
                fake.requests.append(self.path)
                if self.path == REPO_PATH:
                    body = json.dumps(fake.release).encode()
                else:
                    prefix = f"/blockedby/kwispr/releases/download/{fake.release.get('tag_name')}/"
                    name = self.path[len(prefix):] if self.path.startswith(prefix) else None
                    if name is None or name not in fake.files:
                        self.send_response(404)
                        self.end_headers()
                        return
                    body = fake.overrides.get(name, fake.files[name])
                self.send_response(200)
                self.send_header("Content-Length", str(len(body)))
                self.end_headers()
                self.wfile.write(body)

        self.server = ThreadingHTTPServer(("127.0.0.1", 0), Handler)
        self.base = f"http://127.0.0.1:{self.server.server_address[1]}"
        self.thread = threading.Thread(target=self.server.serve_forever, daemon=True)
        self.thread.start()

    def close(self) -> None:
        self.server.shutdown()
        self.server.server_close()

    def publish(self, version: str, files: dict[str, bytes], *, sums: dict[str, bytes] | None = None,
                draft: bool = False, prerelease: bool = False) -> None:
        checksum_source = sums if sums is not None else files
        lines = "".join(f"{hashlib.sha256(data).hexdigest()}  {name}\n" for name, data in checksum_source.items())
        self.files = dict(files)
        self.files["SHA256SUMS"] = lines.encode()
        self.release = {
            "tag_name": f"v{version}",
            "draft": draft,
            "prerelease": prerelease,
            "assets": [{"name": name, "size": len(data)} for name, data in self.files.items()],
        }

    def client(self):
        return updater.GitHubClient(api_base=self.base, download_base=self.base, idle_timeout=5)


def source_tarball(version: str, *, version_file: str | None = None, extra: dict[str, bytes] | None = None) -> bytes:
    buffer = io.BytesIO()
    top = f"kwispr-{version}"
    members = {
        f"{top}/install.sh": b"#!/usr/bin/env bash\necho installing\n",
        f"{top}/VERSION": (version_file if version_file is not None else version + "\n").encode(),
        f"{top}/kwispr.sh": b"#!/usr/bin/env bash\n",
    }
    members.update(extra or {})
    with tarfile.open(fileobj=buffer, mode="w:gz") as tar:
        for name, data in members.items():
            info = tarfile.TarInfo(name)
            info.size = len(data)
            info.mode = 0o755
            tar.addfile(info, io.BytesIO(data))
    return buffer.getvalue()


class RecordingRunner:
    """Stands in for pkexec/install.sh and simulates a successful install."""

    def __init__(self, metadata: Path, new_version: str | None, status: int = 0) -> None:
        self.metadata = metadata
        self.new_version = new_version
        self.status = status
        self.calls: list[dict] = []

    def __call__(self, command, cwd, env, reporter) -> int:
        record = {"command": list(command), "cwd": Path(cwd), "env": env, "files": {}}
        for entry in Path(cwd).iterdir():
            if entry.is_file():
                record["files"][entry.name] = entry.read_bytes()
        self.calls.append(record)
        if self.status == 0 and self.new_version:
            data = json.loads(self.metadata.read_text())
            data["version"] = self.new_version
            self.metadata.write_text(json.dumps(data))
        return self.status


class SelfUpdateTestCase(unittest.TestCase):
    def setUp(self) -> None:
        self.tmp = tempfile.TemporaryDirectory()
        self.root = Path(self.tmp.name)
        config = mock.patch.dict(os.environ, XDG_CONFIG_HOME=str(self.root / 'config'))
        config.start()
        self.addCleanup(config.stop)
        self.work = self.root / "work"
        self.work.mkdir()
        self.metadata = self.root / "share" / "kwispr" / "install.json"
        self.github = FakeGitHub()
        self.addCleanup(self.github.close)
        self.addCleanup(self.tmp.cleanup)
        self.reporter_stream = io.StringIO()

    def write_metadata(self, method: str, version: str | None = "1.2.0", **extra) -> None:
        data = {"method": method, "prefix": str(self.root / "prefix")}
        if version is not None:
            data["version"] = version
        data.update(extra)
        self.metadata.parent.mkdir(parents=True, exist_ok=True)
        self.metadata.write_text(json.dumps(data))

    def install(self, runner, **kwargs):
        reporter = updater.Reporter(stream=self.reporter_stream)
        return updater.install(self.metadata, self.github.client(), reporter, runner=runner,
                               work_root=self.work, as_root=False, **kwargs)

    def assert_work_clean(self) -> None:
        self.assertEqual(list(self.work.iterdir()), [], "temporary download directory was not removed")


class VersionTest(unittest.TestCase):
    def test_strict_parsing(self) -> None:
        self.assertEqual(updater.Version.parse("1.10.0"), updater.Version(1, 10, 0))
        for bad in ("1.2", "1.2.3.4", "01.2.3", "1.02.3", "v1.2.3", "1.2.3-rc1", " 1.2.3", "1.2.x", "", "1..3"):
            with self.subTest(bad=bad), self.assertRaises(updater.UpdateError):
                updater.Version.parse(bad)

    def test_numeric_ordering(self) -> None:
        v = updater.Version.parse
        self.assertGreater(v("1.10.0"), v("1.9.9"))
        self.assertGreater(v("2.0.0"), v("1.99.99"))
        self.assertGreater(v("0.1.1"), v("0.1.0"))
        self.assertEqual(v("1.2.3"), v("1.2.3"))

    def test_asset_selection_per_method(self) -> None:
        version = updater.Version.parse("1.3.0")
        self.assertEqual(updater.asset_name("pacman", version), "kwispr-1.3.0-1-x86_64.pkg.tar.zst")
        self.assertEqual(updater.asset_name("deb", version), "kwispr_1.3.0-1_amd64.deb")
        self.assertEqual(updater.asset_name("source", version), "kwispr-1.3.0.tar.gz")
        with self.assertRaises(updater.Unsupported):
            updater.asset_name("flatpak", version)


class ReleaseParsingTest(unittest.TestCase):
    def release(self, **overrides) -> bytes:
        data = {"tag_name": "v1.3.0", "draft": False, "prerelease": False,
                "assets": [{"name": "SHA256SUMS", "size": 10}]}
        data.update(overrides)
        return json.dumps(data).encode()

    def test_rejects_drafts_prereleases_and_bad_tags(self) -> None:
        for overrides in ({"draft": True}, {"prerelease": True}, {"tag_name": "1.3.0"},
                          {"tag_name": "v1.3"}, {"tag_name": "v1.3.0-beta"}):
            with self.subTest(overrides=overrides), self.assertRaises(updater.UpdateError):
                updater.parse_release(self.release(**overrides))

    def test_rejects_duplicate_or_malformed_assets(self) -> None:
        for assets in ([{"name": "a", "size": 1}, {"name": "a", "size": 1}],
                       [{"name": "../a", "size": 1}], [{"name": "a", "size": 0}],
                       [{"name": "a", "size": True}]):
            with self.subTest(assets=assets), self.assertRaises(updater.UpdateError):
                updater.parse_release(self.release(assets=assets))

    def test_checksum_file_parsing(self) -> None:
        digest = "a" * 64
        self.assertEqual(updater.parse_checksums(f"{digest}  x.deb\n{digest.upper()} *y.tar.gz\n".encode()),
                         {"x.deb": digest, "y.tar.gz": digest})
        for bad in (f"{digest} x\n", "zz  x\n", f"{digest}  x\n{digest}  x\n"):
            with self.subTest(bad=bad), self.assertRaises(updater.UpdateError):
                updater.parse_checksums(bad.encode())

    def test_redirects_only_to_github_over_https_or_same_origin(self) -> None:
        origin = "https://api.github.com/repos/x"
        self.assertTrue(updater._allowed_redirect(origin, "https://objects.githubusercontent.com/a"))
        self.assertTrue(updater._allowed_redirect(origin, "https://github.com/a"))
        self.assertFalse(updater._allowed_redirect(origin, "http://github.com/a"))
        self.assertFalse(updater._allowed_redirect(origin, "https://evil.example/a"))
        self.assertFalse(updater._allowed_redirect(origin, "https://githubusercontent.com.evil.example/a"))
        self.assertTrue(updater._allowed_redirect("http://127.0.0.1:5/a", "http://127.0.0.1:5/b"))


class CheckTest(SelfUpdateTestCase):
    def test_unknown_exit_depends_on_method(self):
        self.github.publish('1.3.0', {'notes.txt': b'x'})
        for method, expected in [('source', (4, 'unknown')), ('deb', (3, 'unsupported'))]:
            self.write_metadata(method, None)
            code, result = self.run_check()
            self.assertEqual((code, result['status']), expected)

    def test_legacy_options(self):
        runtime = self.root / 'share/kwispr/runtime'
        runtime.mkdir(parents=True)
        wrapper = self.root / 'bin/kwispr'
        wrapper.parent.mkdir()
        wrapper.touch(mode=0o755)
        config = self.root / 'config'
        path = runtime.parent / 'install.json'
        with mock.patch.object(updater, '__file__', str(runtime / 'kwispr-update.py')), mock.patch.dict(os.environ, XDG_CONFIG_HOME=str(config)):
            self.assertFalse(updater.load_installation(path).options['with_local_stt'])
            unit = config / 'systemd/user/kwispr-local-stt.service'
            unit.parent.mkdir(parents=True)
            unit.write_text(f'ExecStart="{runtime}/start-local-stt.sh"\n')
            with self.assertRaises(updater.Unsupported):
                updater.load_installation(path)
            binary = runtime / 'rust-local-stt/target/release/kwispr-local-stt'
            binary.parent.mkdir(parents=True)
            binary.touch(mode=0o755)
            desktop = config / 'autostart/org.kwispr.KdeWhisper.desktop'
            desktop.parent.mkdir()
            desktop.write_text(f'Exec="{self.root}/bin/kde-whisper"\n')
            for state, code in [('enabled', 0), ('disabled', 1)]:
                with mock.patch.object(updater.subprocess, 'run', return_value=mock.Mock(stdout=state, returncode=code)):
                    result = updater.load_installation(path)
                    self.assertTrue(result.inferred)
                    self.assertEqual(result.prefix, str(self.root))
                    self.assertEqual(result.options, dict(with_local_stt=True, local_stt_autostart=not code, tray_autostart=True))

    def test_override_origins(self):
        for value in ('https://localhost:8443', 'http://127.0.0.1', 'http://[::1]:8000/test'):
            with mock.patch.dict(os.environ, KWISPR_UPDATE_API_BASE=value):
                self.assertEqual(updater.GitHubClient().api_base, value)
        for value in ('https://localhost.example', 'https://localhost@evil.example', 'file://localhost/foo', 'http://[::1]:99999'):
            with mock.patch.dict(os.environ, KWISPR_UPDATE_DOWNLOAD_BASE=value):
                self.assertEqual(updater.GitHubClient().download_base, updater.DEFAULT_DOWNLOAD_BASE)

    def run_check(self) -> tuple[int, dict]:
        out = io.StringIO()
        with mock.patch.dict(os.environ, {"KWISPR_INSTALL_METADATA": str(self.metadata)}), redirect_stdout(out):
            code = updater.main(["--check", "--json"], client=self.github.client())
        return code, json.loads(out.getvalue())

    def test_reports_available_update(self) -> None:
        self.write_metadata("pacman", "1.2.0")
        self.github.publish("1.3.0", {"kwispr-1.3.0-1-x86_64.pkg.tar.zst": b"pkg"})
        code, result = self.run_check()
        self.assertEqual(code, 0)
        self.assertEqual(result["status"], "available")
        self.assertEqual((result["installed"], result["latest"], result["method"]), ("1.2.0", "1.3.0", "pacman"))

    def test_reports_up_to_date_for_same_or_older_release(self) -> None:
        for latest in ("1.2.0", "1.1.9"):
            with self.subTest(latest=latest):
                self.write_metadata("deb", "1.2.0")
                self.github.publish(latest, {"notes.txt": b"x"})
                code, result = self.run_check()
                self.assertEqual(code, 2)
                self.assertEqual(result["status"], "current")

    def test_development_checkout_is_unsupported_without_network(self) -> None:
        code, result = self.run_check()
        self.assertEqual(code, 3)
        self.assertEqual(result["status"], "unsupported")
        self.assertEqual(self.github.requests, [])

    def test_network_failure_is_a_clean_error(self) -> None:
        self.write_metadata("pacman", "1.2.0")
        self.github.close()
        self.addCleanup(lambda: None)
        client = updater.GitHubClient(api_base=self.github.base, download_base=self.github.base, idle_timeout=2)
        out = io.StringIO()
        with mock.patch.dict(os.environ, {"KWISPR_INSTALL_METADATA": str(self.metadata)}), redirect_stdout(out):
            code = updater.main(["--check", "--json"], client=client)
        self.assertEqual(code, 1)
        result = json.loads(out.getvalue())
        self.assertEqual(result["status"], "error")
        self.assertIn("network error", result["message"])
        # Prevent the cleanup from shutting the server down twice.
        self.github.close = lambda: None


class PackageInstallTest(SelfUpdateTestCase):
    def test_pacman_downloads_verifies_and_runs_pkexec_pacman(self) -> None:
        self.write_metadata("pacman", "1.2.0")
        name = "kwispr-1.3.0-1-x86_64.pkg.tar.zst"
        self.github.publish("1.3.0", {name: b"pacman package", "kwispr_1.3.0-1_amd64.deb": b"deb"})
        runner = RecordingRunner(self.metadata, "1.3.0")
        with mock.patch.object(updater.shutil, "which", return_value="/usr/bin/pkexec"):
            installed = self.install(runner)
        self.assertEqual(str(installed), "1.3.0")
        call = runner.calls[0]
        self.assertEqual(call["command"], ["pkexec", "pacman", "-U", "--noconfirm", str(call["cwd"].resolve() / name)])
        self.assertEqual(runner.calls[0]["files"], {name: b"pacman package"})
        self.assertNotIn(f"/blockedby/kwispr/releases/download/v1.3.0/kwispr_1.3.0-1_amd64.deb", self.github.requests)
        self.assert_work_clean()

    def test_deb_runs_pkexec_apt_get_on_local_file(self) -> None:
        self.write_metadata("deb", "1.2.0")
        name = "kwispr_1.3.0-1_amd64.deb"
        self.github.publish("1.3.0", {name: b"debian package"})
        runner = RecordingRunner(self.metadata, "1.3.0")
        with mock.patch.object(updater.shutil, "which", return_value="/usr/bin/pkexec"):
            self.install(runner)
        call = runner.calls[0]
        self.assertEqual(call["command"], ["pkexec", "apt-get", "install", "-y", str(call["cwd"].resolve() / name)])
        self.assertEqual(updater.package_install_command("deb", call["cwd"].resolve() / name, as_root=True)[:3],
                         ["apt-get", "install", "-y"])
        self.assertEqual(runner.calls[0]["files"], {name: b"debian package"})

    def test_checksum_mismatch_is_rejected_before_install(self) -> None:
        self.write_metadata("pacman", "1.2.0")
        name = "kwispr-1.3.0-1-x86_64.pkg.tar.zst"
        self.github.publish("1.3.0", {name: b"tampered!!"}, sums={name: b"original!!"})
        runner = RecordingRunner(self.metadata, "1.3.0")
        with self.assertRaisesRegex(updater.UpdateError, "checksum mismatch"):
            self.install(runner)
        self.assertEqual(runner.calls, [])
        self.assert_work_clean()

    def test_asset_without_checksum_or_wrong_size_is_rejected(self) -> None:
        self.write_metadata("pacman", "1.2.0")
        name = "kwispr-1.3.0-1-x86_64.pkg.tar.zst"
        self.github.publish("1.3.0", {name: b"package"}, sums={"other.deb": b"x"})
        runner = RecordingRunner(self.metadata, "1.3.0")
        with self.assertRaisesRegex(updater.UpdateError, "SHA256SUMS has no entry"):
            self.install(runner)

        self.github.publish("1.3.0", {name: b"package"})
        self.github.overrides[name] = b"package plus trailing bytes"
        with self.assertRaisesRegex(updater.UpdateError, "declared size"):
            self.install(runner)
        self.assertEqual(runner.calls, [])
        self.assert_work_clean()

    def test_refuses_downgrade_reinstall_and_moved_target(self) -> None:
        name = "kwispr-1.2.0-1-x86_64.pkg.tar.zst"
        for installed in ("1.2.0", "1.3.0"):
            with self.subTest(installed=installed):
                self.write_metadata("pacman", installed)
                self.github.publish("1.2.0", {name: b"pkg"})
                runner = RecordingRunner(self.metadata, "1.2.0")
                with self.assertRaisesRegex(updater.UpdateError, "up to date"):
                    self.install(runner)
                self.assertEqual(runner.calls, [])
        self.write_metadata("pacman", "1.0.0")
        with self.assertRaisesRegex(updater.UpdateError, "latest release is now 1.2.0"):
            self.install(RecordingRunner(self.metadata, "1.2.0"), want=updater.Version.parse("1.1.0"))

    def test_unknown_source_requires_cli_confirmation_or_yes(self) -> None:
        self.write_metadata("source", None)
        self.github.publish("1.3.0", {"kwispr-1.3.0.tar.gz": source_tarball("1.3.0")})
        runner = RecordingRunner(self.metadata, '1.3.0')
        confirm = mock.Mock(return_value=False)
        with self.assertRaisesRegex(updater.UpdateError, 'cancelled'):
            self.install(runner, confirm=confirm)
        self.assertIn('installed version unknown', confirm.call_args.args[0])
        self.assertEqual(runner.calls, [])
        self.assertEqual(str(self.install(runner)), '1.3.0')

    def test_missing_asset_for_method_is_reported(self) -> None:
        self.write_metadata("deb", "1.2.0")
        self.github.publish("1.3.0", {"kwispr-1.3.0-1-x86_64.pkg.tar.zst": b"pkg"})
        with self.assertRaisesRegex(updater.UpdateError, "no deb asset"):
            self.install(RecordingRunner(self.metadata, "1.3.0"))

    def test_denied_authorization_and_failed_install_are_reported(self) -> None:
        name = "kwispr-1.3.0-1-x86_64.pkg.tar.zst"
        for status, message in ((126, "permission"), (1, "still installed")):
            with self.subTest(status=status):
                self.write_metadata("pacman", "1.2.0")
                self.github.publish("1.3.0", {name: b"pkg"})
                with mock.patch.object(updater.shutil, "which", return_value="/usr/bin/pkexec"), \
                        self.assertRaisesRegex(updater.UpdateError, message):
                    self.install(RecordingRunner(self.metadata, None, status=status))
                self.assert_work_clean()

    def test_concurrent_upgrade_during_download_is_not_downgraded(self) -> None:
        self.write_metadata("pacman", "1.2.0")
        name = "kwispr-1.3.0-1-x86_64.pkg.tar.zst"
        self.github.publish("1.3.0", {name: b"pkg"})
        client = self.github.client()
        original = client.download

        def download_then_upgrade(*args, **kwargs):
            original(*args, **kwargs)
            self.write_metadata("pacman", "1.3.0")

        client.download = download_then_upgrade
        runner = RecordingRunner(self.metadata, "1.3.0")
        with mock.patch.object(updater.shutil, "which", return_value="/usr/bin/pkexec"), \
                self.assertRaisesRegex(updater.UpdateError, "changed during the download"):
            updater.install(self.metadata, client, updater.Reporter(stream=io.StringIO()),
                            runner=runner, work_root=self.work, as_root=False)
        self.assertEqual(runner.calls, [])


class SourceInstallTest(SelfUpdateTestCase):
    def test_programs_that_could_not_be_downloaded_are_a_network_error(self):
        self.write_metadata('source', options={'build_backend': 'podman'})
        self.github.publish('1.3.0', {'kwispr-1.3.0.tar.gz': source_tarball('1.3.0')})
        with self.assertRaisesRegex(updater.UpdateError, 'network error.*still installed'):
            self.install(RecordingRunner(self.metadata, None, status=updater.INSTALLER_NO_DOWNLOAD))
        self.assert_work_clean()

    def test_graphical_authorization_or_terminal_fallback(self):
        self.write_metadata('source', options={'build_backend': 'host'})
        archive = source_tarball('1.3.0', extra={'kwispr-1.3.0/install.sh': b'# accepts --graphical-auth\n'})
        self.github.publish('1.3.0', {'kwispr-1.3.0.tar.gz': archive})
        runner = RecordingRunner(self.metadata, '1.3.0')
        with mock.patch.object(sys.stdin, 'isatty', return_value=False), mock.patch.dict(os.environ, DISPLAY=':1'):
            with mock.patch.object(updater.shutil, 'which', side_effect=lambda name: name if name == 'pacman' else None):
                with self.assertRaisesRegex(updater.UpdateError, 'in a terminal'):
                    self.install(runner, allow_package_install=True)
            with mock.patch.object(updater.shutil, 'which', side_effect=lambda name: '/usr/bin/' + name):
                self.install(runner, allow_package_install=True)
        self.assertIn('--graphical-auth', runner.calls[0]['command'])

    def test_refuses_stale_options_that_would_remove_service(self):
        self.write_metadata('source', options={'with_local_stt': False})
        unit = updater.config_home() / 'systemd/user/kwispr-local-stt.service'
        unit.parent.mkdir(parents=True)
        unit.touch()
        with self.assertRaisesRegex(updater.Unsupported, 'existing local STT'):
            self.install(RecordingRunner(self.metadata, '1.3.0'))
        self.assertEqual(self.github.requests, [])

    def test_source_install_runs_verified_installer_with_recorded_options(self) -> None:
        self.write_metadata("source", "1.2.0", options={
            "with_local_stt": True, "local_stt_autostart": False, "tray_autostart": False,
            "build_backend": "podman", "keep_build_deps": False, "systemd_actions": True,
        })
        self.github.publish("1.3.0", {"kwispr-1.3.0.tar.gz": source_tarball("1.3.0")})
        runner = RecordingRunner(self.metadata, "1.3.0")
        with mock.patch.dict(os.environ, {"KWISPR_KDE_BINARY": "/tmp/evil", "KWISPR_INSTALL_PREFIX": "/elsewhere"}):
            self.install(runner)
        call = runner.calls[0]
        self.assertEqual(call["command"][0], "bash")
        self.assertEqual(Path(call["command"][1]), call["cwd"] / "install.sh")
        self.assertEqual(call["cwd"].name, "kwispr-1.3.0")
        self.assertEqual(call["command"][2:], [
            "--prefix", str(self.root / "prefix"), "--yes", "--plain", "--no-open-settings",
            "--with-local-stt", "--no-local-stt-autostart", "--no-autostart", "--build-backend", "podman",
        ])
        self.assertNotIn("KWISPR_KDE_BINARY", call["env"])
        self.assertNotIn("KWISPR_INSTALL_PREFIX", call["env"])
        self.assert_work_clean()

    def test_source_args_map_existing_backend_and_optional_flags(self) -> None:
        installation = updater.Installation("source", updater.Version(1, 0, 0), "/home/u/.local", {
            "with_local_stt": False, "tray_autostart": True, "build_backend": "existing",
            "keep_build_deps": True, "systemd_actions": False,
        })
        self.assertEqual(updater.source_install_args(installation, allow_package_install=True), [
            "--prefix", "/home/u/.local", "--yes", "--plain", "--no-open-settings",
            "--without-local-stt", "--autostart", "--build-backend", "auto",
            "--keep-build-deps", "--no-systemd-actions", "--allow-package-install",
        ])

    def test_existing_source_install_updates_with_auto_and_inherited_proxy(self) -> None:
        self.write_metadata("source", "1.2.0", options={
            "with_local_stt": True, "build_backend": "existing",
        })
        self.github.publish("1.3.0", {"kwispr-1.3.0.tar.gz": source_tarball("1.3.0")})
        runner = RecordingRunner(self.metadata, "1.3.0")
        proxy_env = {
            "http_proxy": "http://127.0.0.1:10890",
            "HTTPS_PROXY": "http://127.0.0.1:10890",
            "ALL_PROXY": "socks5h://127.0.0.1:10890",
            "no_proxy": "127.0.0.1",  # Keep the fake GitHub server local.
            "KWISPR_PODMAN_NETWORK": "auto",
        }
        with mock.patch.dict(os.environ, {**proxy_env, "KWISPR_LOCAL_STT_RELEASE_DIR": "/old/release"}):
            self.install(runner)
        call = runner.calls[0]
        self.assertEqual(call["command"][2:], [
            "--prefix", str(self.root / "prefix"), "--yes", "--plain", "--no-open-settings",
            "--with-local-stt", "--build-backend", "auto",
        ])
        self.assertNotIn("KWISPR_LOCAL_STT_RELEASE_DIR", call["env"])
        for key, value in proxy_env.items():
            self.assertEqual(call["env"][key], value)
        self.assert_work_clean()

    def test_rejects_unsafe_or_mismatched_source_archives(self) -> None:
        cases = {
            "traversal": source_tarball("1.3.0", extra={"kwispr-1.3.0/../../escape": b"x"}),
            "other top dir": source_tarball("1.3.0", extra={"other/file": b"x"}),
            "version mismatch": source_tarball("1.3.0", version_file="1.2.9"),
        }
        for label, archive in cases.items():
            with self.subTest(label=label):
                self.write_metadata("source", "1.2.0")
                self.github.publish("1.3.0", {"kwispr-1.3.0.tar.gz": archive})
                runner = RecordingRunner(self.metadata, "1.3.0")
                with self.assertRaises(updater.UpdateError):
                    self.install(runner)
                self.assertEqual(runner.calls, [])
                self.assert_work_clean()

    def test_rejects_escaping_symlink(self) -> None:
        buffer = io.BytesIO()
        with tarfile.open(fileobj=buffer, mode="w:gz") as tar:
            link = tarfile.TarInfo("kwispr-1.3.0/link")
            link.type = tarfile.SYMTYPE
            link.linkname = "../../etc"
            tar.addfile(link)
        archive = self.root / "a.tar.gz"
        archive.write_bytes(buffer.getvalue())
        dest = self.root / "x"
        dest.mkdir()
        with self.assertRaisesRegex(updater.UpdateError, "symlink"):
            updater.safe_extract_source(archive, dest, updater.Version(1, 3, 0))


class CliTest(SelfUpdateTestCase):
    def test_noninteractive_install_requires_yes(self) -> None:
        self.write_metadata("pacman", "1.2.0")
        out = io.StringIO()
        with mock.patch.dict(os.environ, {"KWISPR_INSTALL_METADATA": str(self.metadata)}), \
                mock.patch.object(updater.sys, "stdin", io.StringIO()), redirect_stdout(out):
            code = updater.main([], client=self.github.client())
        self.assertEqual(code, 1)
        self.assertIn("--yes", out.getvalue())
        self.assertEqual(self.github.requests, [])

    def test_status_file_records_phases_and_result(self) -> None:
        self.write_metadata("deb", "1.2.0")
        self.github.publish("1.2.0", {"notes.txt": b"x"})
        status = self.root / "status.jsonl"
        out = io.StringIO()
        env = {"KWISPR_INSTALL_METADATA": str(self.metadata), "XDG_CACHE_HOME": str(self.root / "cache")}
        with mock.patch.dict(os.environ, env), mock.patch.object(updater, "notify"), redirect_stdout(out):
            code = updater.main(["--yes", "--status-file", str(status)], client=self.github.client())
        self.assertEqual(code, 1)
        events = [json.loads(line) for line in status.read_text().splitlines()]
        self.assertEqual(events[0]["phase"], "checking")
        self.assertIs(events[-1]["ok"], False)
        self.assertIn("up to date", events[-1]["message"])


if __name__ == "__main__":
    unittest.main()
