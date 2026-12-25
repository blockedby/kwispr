"""Source build wrappers must reach proxies bound to the host loopback."""

import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest

from tests.kwispr_contract_utils import REPO_ROOT


class PodmanNetworkContractTest(unittest.TestCase):
    wrappers = (
        "rust-local-stt/build-in-podman.sh",
        "kde-whisper/scripts/podman-build.sh",
        "kde-whisper/scripts/podman-test.sh",
    )

    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.root = Path(tmp.name)
        self.log = self.root / "podman.jsonl"
        fake = self.root / "podman"
        fake.write_text(
            f"#!{sys.executable}\n"
            "import json, os, sys\n"
            "with open(os.environ['PODMAN_LOG'], 'a') as log:\n"
            "    print(json.dumps(sys.argv[1:]), file=log)\n"
        )
        fake.chmod(0o755)
        self.env = {
            k: v for k, v in os.environ.items()
            if not k.lower().endswith('_proxy') and not k.startswith('KWISPR_')
        }
        self.env.update(PATH=f"{self.root}:{self.env['PATH']}", PODMAN_LOG=str(self.log))

    def run_wrapper(self, wrapper, overrides, *args):
        self.log.unlink(missing_ok=True)
        result = subprocess.run(
            ["bash", str(REPO_ROOT / wrapper), *args],
            env={**self.env, **overrides}, cwd=self.root,
            capture_output=True, text=True, timeout=10,
        )
        calls = [json.loads(line) for line in self.log.read_text().splitlines()] if self.log.exists() else []
        return result, calls

    def test_proxy_and_override_matrix(self):
        cases = (
            ({}, False),
            ({"http_proxy": "http://127.0.0.1:10890"}, True),
            ({"HTTPS_PROXY": "http://127.255.254.253:8080"}, True),
            ({"ALL_PROXY": "socks5h://127.0.0.1:10890"}, True),
            ({"hTtPs_PrOxY": "http://user:pass@LOCALHOST:8080"}, True),
            ({"ftp_proxy": "http://[::1]:8888"}, True),
            ({"all_proxy": "localhost:1080"}, True),
            ({"http_proxy": "http://proxy.example:8080", "HTTPS_PROXY": "http://localhost:8080"}, True),
            ({"http_proxy": "http://proxy.example:8080"}, False),
            ({"https_proxy": "http://127.0.0.1.example:8080"}, False),
            ({"http_proxy": "http://localhost@proxy.example:8080/127.0.0.1"}, False),
            ({"http_proxy": "http://127.0.0.999:8080"}, False),
            ({"https_proxy": "http://[::2]:8080"}, False),
            ({"NO_PROXY": "localhost,127.0.0.1,::1"}, False),
            ({"KWISPR_PODMAN_NETWORK": "default", "http_proxy": "http://localhost:8080"}, False),
            ({"KWISPR_PODMAN_NETWORK": "host"}, True),
            ({"KWISPR_PODMAN_NETWORK": "auto", "http_proxy": "http://localhost:8080"}, True),
        )
        for wrapper in self.wrappers:
            for env, host in cases:
                with self.subTest(wrapper=wrapper, env=env):
                    result, calls = self.run_wrapper(wrapper, env)
                    self.assertEqual(result.returncode, 0, result.stderr)
                    self.assertEqual([call[0] for call in calls], ["build", "run"])
                    for call in calls:
                        self.assertEqual([arg for arg in call if arg.startswith("--network")],
                                         ["--network=host"] if host else [])

    def test_builds_pass_the_limits_on_compiler_jobs_on(self):
        for wrapper, names in {
            "rust-local-stt/build-in-podman.sh": ["CARGO_BUILD_JOBS", "CMAKE_BUILD_PARALLEL_LEVEL"],
            "kde-whisper/scripts/podman-build.sh": ["CMAKE_BUILD_PARALLEL_LEVEL"],
        }.items():
            with self.subTest(wrapper):
                _, calls = self.run_wrapper(wrapper, {})
                run = calls[-1]
                self.assertEqual([run[i + 1] for i, arg in enumerate(run) if arg == "-e"], names)

    def test_ephemeral_kde_test_run_uses_host_network(self):
        result, calls = self.run_wrapper(
            self.wrappers[2], {"KWISPR_KDE_EPHEMERAL": "1", "http_proxy": "http://localhost:8080"},
            "-R", "TrayControllerTest",
        )
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual([call[0] for call in calls], ["run"])
        self.assertIn("--network=host", calls[0])
        self.assertEqual(calls[0][-2:], ["-R", "TrayControllerTest"])

    def test_invalid_override_fails_before_podman(self):
        for wrapper in self.wrappers:
            with self.subTest(wrapper=wrapper):
                result, calls = self.run_wrapper(wrapper, {"KWISPR_PODMAN_NETWORK": "typo"})
                self.assertEqual(result.returncode, 2, result.stderr)
                self.assertIn("Invalid KWISPR_PODMAN_NETWORK", result.stderr)
                self.assertEqual(calls, [])
