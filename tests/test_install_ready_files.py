#!/usr/bin/env python3
"""An update of a source install takes the programs from the release's Arch package."""

from __future__ import annotations

import hashlib
import os
import shutil
import socket
import ssl
import subprocess
import threading
import unittest
from pathlib import Path

from tests import test_install_live_contract as live

REPO_ROOT, updater = live.REPO_ROOT, live.updater

VERSION = (REPO_ROOT / "VERSION").read_text().strip()
PACKAGE = f"kwispr-{VERSION}-1-x86_64.pkg.tar.zst"
RELEASE = f"https://github.com/blockedby/kwispr/releases/download/v{VERSION}"

# Serves FAKE_RELEASE in place of GitHub and notes what was asked for.
FAKE_CURL = r"""#!/usr/bin/env bash
out= url=
while (($#)); do
  case $1 in -o) out=$2; shift ;; https://*) url=$1 ;; esac
  shift
done
echo "$url" >>"$FAKE_RELEASE.asked"
[[ ${FAKE_OFFLINE:-} != "${url##*/}" ]] || exit 6
cp "$FAKE_RELEASE/${url##*/}" "$out"
"""
FAKE_LDD = r"""#!/usr/bin/env bash
[[ -f $1 ]] || exit 1
echo '  libc.so.6 => /usr/lib/libc.so.6 (0x1)'
[[ ${FAKE_MISFIT:-} != "${1##*/}" ]] || echo '  libnew.so.7 => not found'
"""


@unittest.skipUnless(shutil.which("bsdtar"), "bsdtar comes with pacman")
class ReadyFilesTest(unittest.TestCase):
    # Not a subclass, which would run those tests a second time.
    tool = live.LiveInstallTest.tool
    recorded = live.LiveInstallTest.recorded
    developer_copy = live.LiveInstallTest.developer_copy
    user_files = live.LiveInstallTest.user_files
    snapshot = live.LiveInstallTest.snapshot

    def setUp(self) -> None:
        live.LiveInstallTest.setUp(self)
        self.built = self.root / "podman.log"
        # Whatever is built says so, and fails.
        self.tool("podman", f"#!/bin/sh\necho \"$@\" >>'{self.built}'\nexit 1\n")
        self.tool("curl", FAKE_CURL)
        self.tool("ldd", FAKE_LDD)
        self.tool("fake-pacman", "#!/bin/sh\nexit 0\n")
        self.release = self.root / "release"
        self.release.mkdir()
        self.temporary = self.root / "tmp"
        self.temporary.mkdir()
        self.publish()
        for name in ("KWISPR_KDE_BINARY", "KWISPR_LIVE_ONNXRUNTIME_DIR"):
            del self.env[name]
        self.env.update(KWISPR_PACMAN_BIN="fake-pacman", KWISPR_UPDATE_PRESERVE_STT="1",
                        FAKE_RELEASE=str(self.release), TMPDIR=str(self.temporary))

    def publish(self, version: str = VERSION) -> None:
        tree = self.root / "package"
        shutil.rmtree(tree, ignore_errors=True)
        files = {
            "kde-whisper": "ready tray\n",
            "local-stt/kwispr-local-stt": "ready server\n",
            "local-stt/libtranscribe.so.0.4": "ready server lib\n",
            "live/bin/kwispr-live": f"#!/bin/sh\necho 'kwispr-live {version}'\n",
            "live/bin/kwispr-engine": "ready engine\n",
            "live/lib/engine/libtranscribe.so.0.6": "ready lib\n",
            "live/lib/libonnxruntime.so.1.32.0": "ready onnx\n",
        }
        for name, text in files.items():
            path = tree / "usr/lib/kwispr" / name
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_text(text)
            path.chmod(0o755)
        subprocess.run(["bsdtar", "--zstd", "-cf", str(self.release / PACKAGE), "-C", str(tree), "usr"],
                       check=True)
        self.sums({PACKAGE: hashlib.sha256((self.release / PACKAGE).read_bytes()).hexdigest()})

    def sums(self, entries: dict[str, str]) -> None:
        lines = [f"{digest}  {name}\n" for name, digest in entries.items()]
        (self.release / "SHA256SUMS").write_text(f"{'0' * 64}  kwispr-{VERSION}.tar.gz\n" + "".join(lines))

    def update(self, *args: str, **env: str) -> subprocess.CompletedProcess[str]:
        """As the updater of a source install with local STT and Podman runs it."""
        command = [str(REPO_ROOT / "install.sh"), "--prefix", str(self.prefix), "--yes", "--plain",
                   "--no-open-settings", "--with-local-stt", "--no-local-stt-autostart", "--autostart",
                   "--build-backend", "podman", "--no-systemd-actions", "--defer-restart", *args]
        result = subprocess.run(command, cwd=REPO_ROOT, env={**self.env, **env}, text=True,
                                capture_output=True, timeout=120)
        # Whatever happens, the unpacked package goes.
        self.assertEqual([path.name for path in self.temporary.iterdir()
                          if (path / "usr").exists() or (path / "SHA256SUMS").exists()], [])
        return result

    def asked(self) -> list[str]:
        log = Path(f"{self.release}.asked")
        return log.read_text().splitlines() if log.exists() else []

    def assert_untouched(self, result: subprocess.CompletedProcess[str], before) -> None:
        self.assertNotEqual(result.returncode, 0)
        self.assertFalse(self.built.exists(), "nothing may be built")
        self.assertFalse((self.prefix / "bin").exists())
        self.assertFalse(self.metadata.exists())
        self.assertEqual((self.live / "bin/kwispr-live").read_text(), "old app\n")
        self.assertEqual(self.snapshot(before), before)

    def test_an_update_builds_nothing_and_keeps_every_setting(self) -> None:
        self.developer_copy()
        before = self.user_files()
        # Local STT adds its address here, as it always has; nothing of the user's goes.
        config = self.config / "kwispr/config.env"
        del before[config]
        own = config.read_text()
        result = self.update()
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        self.assertTrue(config.read_text().startswith(own))
        self.assertFalse(self.built.exists())
        self.assertEqual(self.asked(), [f"{RELEASE}/SHA256SUMS", f"{RELEASE}/{PACKAGE}"])
        server = self.prefix / "share/kwispr/runtime/rust-local-stt/target/release"
        for path, text in {
            self.prefix / "lib/kwispr/kde-whisper": "ready tray\n",
            server / "kwispr-local-stt": "ready server\n",
            server / "libtranscribe.so.0.4": "ready server lib\n",
            self.live / "bin/kwispr-engine": "ready engine\n",
            self.live / "lib/engine/libtranscribe.so.0.6": "ready lib\n",
            self.live / "lib/libonnxruntime.so.1.32.0": "ready onnx\n",
            self.live / "previous/bin/kwispr-live": "old app\n",
        }.items():
            self.assertEqual(path.read_text(), text, path)
        self.assertEqual(self.snapshot(before), before)
        self.assertEqual(self.recorded()["live"]["version"], VERSION)
        # The next update still knows how to build, should it have to.
        self.assertEqual(self.recorded()["options"]["build_backend"], "podman")
        args = updater.source_install_args(updater.load_installation(self.metadata))
        self.assertEqual(args[args.index("--build-backend") + 1], "podman")

    def drop_connections(self) -> list[str]:
        """Has the real curl ask a server that drops the first connection and then half a file."""
        key, cert = self.root / "key.pem", self.root / "cert.pem"
        subprocess.run(["openssl", "req", "-x509", "-newkey", "ec", "-pkeyopt", "ec_paramgen_curve:P-256",
                        "-nodes", "-days", "2", "-subj", "/CN=github.com", "-addext",
                        "subjectAltName=DNS:github.com", "-keyout", str(key), "-out", str(cert)],
                       check=True, capture_output=True)
        context = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
        context.load_cert_chain(cert, key)
        listener = socket.create_server(("127.0.0.1", 0))
        self.addCleanup(listener.close)
        served: list[str] = []

        def serve() -> None:
            while True:
                try:
                    connection, _ = listener.accept()
                except OSError:
                    return
                if not served:
                    served.append("dropped")
                    connection.close()
                    continue
                with context.wrap_socket(connection, server_side=True) as client:
                    name = client.recv(65536).split()[1].decode().rsplit("/", 1)[1]
                    body = (self.release / name).read_bytes()
                    half = name == PACKAGE and "half" not in served
                    served.append("half" if half else name)
                    client.sendall(b"HTTP/1.1 200 OK\r\nConnection: close\r\nContent-Length: %d\r\n\r\n" % len(body)
                                   + (body[:len(body) // 2] if half else body))

        threading.Thread(target=serve, daemon=True).start()
        self.tool("curl", f"#!/bin/sh\nexec '{shutil.which('curl')}' --noproxy '*' --cacert '{cert}' "
                          f"--connect-to github.com:443:127.0.0.1:{listener.getsockname()[1]} \"$@\"\n")
        return served

    @unittest.skipUnless(shutil.which("openssl"), "makes the certificate of the test server")
    def test_dropped_connections_are_tried_again(self) -> None:
        self.developer_copy()
        served = self.drop_connections()
        result = self.update()
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        self.assertEqual(served, ["dropped", "SHA256SUMS", "half", PACKAGE])
        self.assertFalse(self.built.exists())
        self.assertEqual((self.live / "bin/kwispr-engine").read_text(), "ready engine\n")

    def test_no_download_stops_the_update_and_is_worth_another_try(self) -> None:
        self.developer_copy()
        before = self.user_files()
        for missing in ("SHA256SUMS", PACKAGE):
            with self.subTest(missing):
                result = self.update(FAKE_OFFLINE=missing)
                self.assert_untouched(result, before)
                self.assertEqual(result.returncode, updater.INSTALLER_NO_DOWNLOAD)

    def test_a_wrong_checksum_or_a_broken_package_stops_the_update(self) -> None:
        self.developer_copy()
        before = self.user_files()
        self.sums({PACKAGE: "1" * 64})
        result = self.update()
        self.assert_untouched(result, before)
        self.assertIn("checksum", result.stderr)
        self.sums({PACKAGE: "123"})
        self.assert_untouched(self.update(), before)
        (self.release / PACKAGE).write_text("not a package")
        self.sums({PACKAGE: hashlib.sha256(b"not a package").hexdigest()})
        self.assert_untouched(self.update(), before)

    def test_programs_that_do_not_fit_are_built(self) -> None:
        cases = {
            "no package in the release": lambda: self.sums({}),
            "another version inside": lambda: self.publish("0.0.1"),
        }
        for name, prepare in cases.items():
            with self.subTest(name):
                self.publish()
                self.built.unlink(missing_ok=True)
                prepare()
                self.assertIn("building them", self.update().stderr)
                self.assertTrue(self.built.exists())
        self.publish()
        for program in ("kde-whisper", "kwispr-local-stt", "kwispr-live", "kwispr-engine"):
            with self.subTest(program):
                self.built.unlink(missing_ok=True)
                result = self.update(FAKE_MISFIT=program)
                self.assertIn("libnew.so.7 => not found", result.stderr)
                self.assertTrue(self.built.exists())

    def test_live_that_cannot_run_here_does_not_matter(self) -> None:
        self.tool("kwin_wayland", "#!/bin/sh\necho 'kwin 6.3.6'\n")
        result = self.update(FAKE_MISFIT="kwispr-live")
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertFalse(self.built.exists())
        self.assertFalse(self.live.exists())

    def test_only_updates_on_arch_get_them_and_only_if_wanted(self) -> None:
        config = self.config / "kwispr/config.env"
        config.parent.mkdir(parents=True)
        cases = {
            "by hand": {"KWISPR_UPDATE_PRESERVE_STT": "0"},
            "not Arch": {"KWISPR_PACMAN_BIN": "no-such-pacman"},
            "environment": {"KWISPR_UPDATE_BUILD": "1"},
            "config": {},
        }
        for name, env in cases.items():
            with self.subTest(name):
                self.built.unlink(missing_ok=True)
                config.write_text("KWISPR_UPDATE_BUILD='1'\n" if name == "config" else "KWISPR_UPDATE_BUILD=0\n")
                self.update(**env)
                self.assertTrue(self.built.exists())
                self.assertEqual(self.asked(), [])


if __name__ == "__main__":
    unittest.main()
