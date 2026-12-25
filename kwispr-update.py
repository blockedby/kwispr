#!/usr/bin/env python3
"""Check for and install newer Kwispr releases from GitHub.

Usage (normally through ``kwispr.sh update``):

    kwispr-update.py --check [--json]
    kwispr-update.py [--yes] [--version X.Y.Z] [--allow-package-install]
                     [--status-file PATH]

``--check`` exit codes: 0 a newer release is available, 2 already up to date,
3 this installation cannot be updated automatically, 4 source version unknown, 1 error.

Safety properties:
- only stable releases (tag ``vX.Y.Z``; drafts/prereleases refused);
- strictly newer versions only, never a reinstall or downgrade;
- every downloaded file is checked against the release's SHA256SUMS and its
  declared size before it is used; nothing is installed until then;
- bounded response sizes, per-read network timeouts, HTTPS-only redirects
  to GitHub hosts;
- one update at a time (lock file), and the install metadata is re-read just
  before installing so a concurrent upgrade is never downgraded.
"""

from __future__ import annotations

import argparse
import contextlib
import fcntl
import hashlib
import json
import os
import re
import shutil
import signal
import subprocess
import sys
import tarfile
import tempfile
import urllib.error
import urllib.parse
import urllib.request
from dataclasses import dataclass, field
from pathlib import Path, PurePosixPath
from typing import Callable, IO, Iterable

REPOSITORY = "blockedby/kwispr"
DEFAULT_API_BASE = "https://api.github.com"
DEFAULT_DOWNLOAD_BASE = "https://github.com"
USER_AGENT = "kwispr-updater"

MAX_RELEASE_BODY = 1 << 20
MAX_CHECKSUMS_BODY = 64 << 10
MAX_ASSET_SIZE = 512 << 20
MAX_EXTRACTED_SIZE = 2 << 30
MAX_ARCHIVE_MEMBERS = 20000
IDLE_TIMEOUT = 60.0

EXIT_AVAILABLE = 0
EXIT_ERROR = 1
EXIT_CURRENT = 2
EXIT_UNSUPPORTED = 3
EXIT_UNKNOWN = 4

METHODS = ("pacman", "deb", "source")
BUILD_BACKENDS = ("auto", "host", "podman")
# install.sh could not fetch the ready programs of the release (take_ready_files).
INSTALLER_NO_DOWNLOAD = 75
# Variables that would redirect install.sh away from the verified tarball.
INSTALLER_ENV_BLOCKLIST = (
    "KWISPR_INSTALL_PREFIX",
    "KWISPR_KDE_BINARY",
    "KWISPR_LOCAL_STT_RELEASE_DIR",
    "KWISPR_LEGACY_CONFIG",
    "KWISPR_PACMAN_BIN",
    "KWISPR_SUDO_BIN",
    "KWISPR_INSTALL_SKIP_METADATA",
    "KWISPR_LIVE_ONNXRUNTIME_DIR",
    "KWISPR_LIVE_RELEASE_DIR",
    "KWISPR_LIVE_SESSIONS_DIR",
)


class UpdateError(Exception):
    """A clean, user-facing failure."""


class Unsupported(UpdateError):
    """This installation cannot be updated automatically."""


# ---------------------------------------------------------------------------
# Versions
# ---------------------------------------------------------------------------

_VERSION_PART = re.compile(r"0|[1-9][0-9]{0,8}")


@dataclass(frozen=True, order=True)
class Version:
    major: int
    minor: int
    patch: int

    @classmethod
    def parse(cls, text: str) -> "Version":
        if not isinstance(text, str):
            raise UpdateError(f"invalid version {text!r}")
        parts = text.split(".")
        if len(parts) != 3 or not all(_VERSION_PART.fullmatch(part) for part in parts):
            raise UpdateError(f"invalid version {text!r}")
        return cls(*(int(part, 10) for part in parts))

    def __str__(self) -> str:
        return f"{self.major}.{self.minor}.{self.patch}"


# ---------------------------------------------------------------------------
# Install metadata
# ---------------------------------------------------------------------------


@dataclass(frozen=True)
class Installation:
    method: str
    version: Version | None
    prefix: str
    options: dict = field(default_factory=dict)
    path: Path | None = None
    inferred: bool = False

    def description(self) -> str:
        if not self.inferred:
            return self.method
        flags = ', '.join(f"{key}={'on' if value else 'off'}" for key, value in self.options.items())
        return f"Inferred source install: prefix={self.prefix}, {flags}, build backend=auto"

    def fingerprint(self) -> str:
        state = [self.method, str(self.version), self.prefix, self.options, self.inferred]
        return hashlib.sha256(json.dumps(state, sort_keys=True).encode()).hexdigest()


def config_home() -> Path:
    return Path(os.environ.get('XDG_CONFIG_HOME') or Path.home() / '.config')


def infer_source(path: Path) -> Installation:
    runtime = Path(__file__).resolve().parent
    if runtime.parts[-3:] != ('share', 'kwispr', 'runtime') or path != runtime.parent / 'install.json':
        raise Unsupported('No install metadata found; update the development checkout with git and ./install.sh.')
    prefix = runtime.parents[2]
    failure = Unsupported(f'Cannot safely infer source install options; run ./install.sh --prefix "{prefix}" once.')
    wrapper = prefix / 'bin/kwispr'
    if not wrapper.is_file() or not os.access(wrapper, os.X_OK):
        raise failure
    binary = runtime / 'rust-local-stt/target/release/kwispr-local-stt'
    unit = config_home() / 'systemd/user/kwispr-local-stt.service'
    desktop = config_home() / 'autostart/org.kwispr.KdeWhisper.desktop'
    local = binary.is_file() and os.access(binary, os.X_OK)
    if (local != os.path.lexists(unit) or local != os.path.lexists(runtime / 'rust-local-stt')
            or (os.path.lexists(desktop) and not desktop.is_file())):
        raise failure
    enabled = False
    try:
        if desktop.is_file():
            lines = desktop.read_text().splitlines()
            if (f'Exec="{prefix}/bin/kde-whisper"' not in lines or 'Hidden=true' in lines
                    or desktop.is_symlink()):
                raise failure
        if local and f'ExecStart="{runtime}/start-local-stt.sh"' not in unit.read_text().splitlines():
            raise failure
    except (OSError, UnicodeError):
        raise failure from None
    if local:
        if not unit.is_file() or unit.is_symlink():
            raise failure
        try:
            result = subprocess.run(['systemctl', '--user', 'is-enabled', unit.name], capture_output=True,
                                    text=True, timeout=5)
        except (OSError, subprocess.TimeoutExpired):
            raise failure from None
        state = result.stdout.strip()
        if (state, result.returncode) not in [('enabled', 0), ('disabled', 1)]:
            raise failure
        enabled = state == 'enabled'
    return Installation('source', None, str(prefix), dict(with_local_stt=local, local_stt_autostart=enabled,
                        tray_autostart=desktop.is_file()), path, inferred=True)


def default_metadata_path() -> Path:
    override = os.environ.get("KWISPR_INSTALL_METADATA", "").strip()
    if override:
        return Path(override)
    # Installed layout: <prefix>/share/kwispr/runtime/kwispr-update.py
    return Path(__file__).resolve().parent.parent / "install.json"


def load_installation(path: Path) -> Installation:
    try:
        raw = path.read_bytes()
    except FileNotFoundError:
        return infer_source(path)
    except OSError as exc:
        raise UpdateError(f"cannot read {path}: {exc.strerror}") from None
    if len(raw) > 64 << 10:
        raise UpdateError(f"{path} is too large")
    try:
        data = json.loads(raw)
    except ValueError:
        raise UpdateError(f"{path} is not valid JSON") from None
    if not isinstance(data, dict):
        raise UpdateError(f"{path} must contain a JSON object")
    method = data.get("method")
    if method not in METHODS:
        raise Unsupported(f"Unsupported install method {method!r} in {path}; update Kwispr manually.")
    version_text = data.get("version")
    version = None
    if version_text not in (None, "", "unknown"):
        version = Version.parse(version_text)
    prefix = data.get("prefix")
    if not isinstance(prefix, str) or not prefix.startswith("/"):
        raise UpdateError(f"{path} has no absolute install prefix")
    options = data.get("options") or {}
    if not isinstance(options, dict):
        raise UpdateError(f"{path} has invalid install options")
    return Installation(method=method, version=version, prefix=prefix, options=options, path=path)


# ---------------------------------------------------------------------------
# GitHub release client
# ---------------------------------------------------------------------------


@dataclass(frozen=True)
class Release:
    version: Version
    tag: str
    assets: dict[str, int]


def _allowed_redirect(original: str, target: str) -> bool:
    new = urllib.parse.urlsplit(target)
    old = urllib.parse.urlsplit(original)
    host = (new.hostname or "").lower()
    github = new.scheme == "https" and (
        host in ("github.com", "api.github.com") or host.endswith(".githubusercontent.com")
    )
    same_origin = new.scheme == old.scheme and new.netloc.lower() == old.netloc.lower()
    return github or same_origin


class _RedirectGuard(urllib.request.HTTPRedirectHandler):
    max_redirections = 5

    def redirect_request(self, req, fp, code, msg, headers, newurl):  # noqa: N802 - stdlib API
        origin = getattr(req, "kwispr_origin", req.full_url)
        if not _allowed_redirect(origin, newurl):
            raise urllib.error.URLError(f"redirect to {urllib.parse.urlsplit(newurl).netloc} is not allowed")
        new = super().redirect_request(req, fp, code, msg, headers, newurl)
        if new is not None:
            new.kwispr_origin = origin
        return new


Opener = Callable[[urllib.request.Request, float], IO[bytes]]


def _default_opener() -> Opener:
    opener = urllib.request.build_opener(_RedirectGuard)
    return lambda request, timeout: opener.open(request, timeout=timeout)


def loopback_base(variable: str, default: str) -> str:
    value = os.environ.get(variable, '')
    if value:
        if re.fullmatch(r'https?://(?:localhost|127\.0\.0\.1|\[::1\])(?::[0-9]{1,5})?(?:/[A-Za-z0-9/._~-]*)?', value, re.I):
            try:
                urllib.parse.urlsplit(value).port
                return value
            except ValueError:
                pass
        print(f'Ignoring {variable}: expected a loopback HTTP(S) URL', file=sys.stderr)
    return default


class GitHubClient:
    def __init__(
        self,
        api_base: str | None = None,
        download_base: str | None = None,
        opener: Opener | None = None,
        idle_timeout: float = IDLE_TIMEOUT,
    ) -> None:
        self.api_base = (api_base or loopback_base("KWISPR_UPDATE_API_BASE", DEFAULT_API_BASE)).rstrip("/")
        self.download_base = (
            download_base or loopback_base("KWISPR_UPDATE_DOWNLOAD_BASE", DEFAULT_DOWNLOAD_BASE)
        ).rstrip("/")
        self.opener = opener or _default_opener()
        self.idle_timeout = idle_timeout

    def _open(self, url: str, api: bool) -> IO[bytes]:
        headers = {"User-Agent": USER_AGENT}
        if api:
            headers["Accept"] = "application/vnd.github+json"
        request = urllib.request.Request(url, headers=headers)
        try:
            # urllib applies the timeout to every socket operation, so a stalled
            # body is aborted after idle_timeout rather than hanging forever.
            response = self.opener(request, self.idle_timeout)
        except urllib.error.HTTPError as exc:
            raise UpdateError(f"HTTP status {exc.code} from {urllib.parse.urlsplit(url).netloc}") from None
        except (urllib.error.URLError, OSError) as exc:
            reason = getattr(exc, "reason", exc)
            raise UpdateError(f"network error: {reason}") from None
        status = getattr(response, "status", 200)
        if status != 200:
            response.close()
            raise UpdateError(f"HTTP status {status}")
        return response

    @staticmethod
    def _read_limited(response: IO[bytes], limit: int) -> bytes:
        try:
            data = response.read(limit + 1)
        except OSError as exc:
            raise UpdateError(f"network error: {exc}") from None
        if len(data) > limit:
            raise UpdateError(f"response exceeds {limit} bytes")
        return data

    def latest(self) -> Release:
        url = f"{self.api_base}/repos/{REPOSITORY}/releases/latest"
        with contextlib.closing(self._open(url, api=True)) as response:
            body = self._read_limited(response, MAX_RELEASE_BODY)
        return parse_release(body)

    def _asset_url(self, release: Release, name: str) -> str:
        if name not in release.assets:
            raise UpdateError(f"release {release.tag} has no asset {name}")
        quote = lambda part: urllib.parse.quote(part, safe="")  # noqa: E731
        return f"{self.download_base}/{REPOSITORY}/releases/download/{quote(release.tag)}/{quote(name)}"

    def checksums(self, release: Release) -> dict[str, str]:
        with contextlib.closing(self._open(self._asset_url(release, "SHA256SUMS"), api=False)) as response:
            body = self._read_limited(response, MAX_CHECKSUMS_BODY)
        return parse_checksums(body)

    def download(self, release: Release, name: str, sums: dict[str, str], destination: Path) -> None:
        size = release.assets.get(name)
        if size is None:
            raise UpdateError(f"release {release.tag} has no asset {name}")
        if size <= 0 or size > MAX_ASSET_SIZE:
            raise UpdateError(f"invalid declared size {size} for {name}")
        expected = sums.get(name)
        if expected is None:
            raise UpdateError(f"SHA256SUMS has no entry for {name}")
        digest = hashlib.sha256()
        written = 0
        fd = os.open(destination, os.O_WRONLY | os.O_CREAT | os.O_EXCL | os.O_CLOEXEC, 0o600)
        with os.fdopen(fd, "wb") as out, contextlib.closing(self._open(self._asset_url(release, name), api=False)) as response:
            while True:
                try:
                    chunk = response.read(min(1 << 16, size + 1 - written))
                except OSError as exc:
                    raise UpdateError(f"download of {name} failed: {exc}") from None
                if not chunk:
                    break
                written += len(chunk)
                if written > size:
                    raise UpdateError(f"{name} exceeds its declared size {size}")
                digest.update(chunk)
                out.write(chunk)
            out.flush()
            os.fsync(out.fileno())
        if written != size:
            raise UpdateError(f"{name} ended after {written} of {size} bytes")
        if digest.hexdigest() != expected:
            raise UpdateError(f"checksum mismatch for {name}; the download was discarded")


def parse_release(body: bytes) -> Release:
    try:
        data = json.loads(body)
    except ValueError:
        raise UpdateError("GitHub returned invalid release JSON") from None
    if not isinstance(data, dict):
        raise UpdateError("GitHub returned an unexpected release document")
    if data.get("draft") or data.get("prerelease"):
        raise UpdateError("the latest release is a draft or prerelease")
    tag = data.get("tag_name")
    if not isinstance(tag, str) or not tag.startswith("v"):
        raise UpdateError(f"invalid release tag {tag!r}")
    version = Version.parse(tag[1:])
    assets: dict[str, int] = {}
    for asset in data.get("assets") or []:
        if not isinstance(asset, dict):
            raise UpdateError("invalid asset entry in release")
        name, size = asset.get("name"), asset.get("size")
        if not isinstance(name, str) or not name or "/" in name or name in (".", ".."):
            raise UpdateError(f"invalid asset name {name!r}")
        if name in assets:
            raise UpdateError(f"duplicate asset {name!r}")
        if not isinstance(size, int) or isinstance(size, bool) or size <= 0:
            raise UpdateError(f"invalid size for asset {name!r}")
        assets[name] = size
    return Release(version=version, tag=tag, assets=assets)


_CHECKSUM_LINE = re.compile(r"^([0-9a-fA-F]{64}) [ *](.+)$")


def parse_checksums(body: bytes) -> dict[str, str]:
    try:
        text = body.decode("utf-8")
    except UnicodeDecodeError:
        raise UpdateError("SHA256SUMS is not UTF-8") from None
    sums: dict[str, str] = {}
    for line in text.splitlines():
        if not line:
            continue
        match = _CHECKSUM_LINE.match(line)
        if not match:
            raise UpdateError("malformed line in SHA256SUMS")
        digest, name = match.group(1).lower(), match.group(2)
        if name in sums:
            raise UpdateError(f"duplicate checksum for {name!r}")
        sums[name] = digest
    return sums


def asset_name(method: str, version: Version) -> str:
    if method == "pacman":
        return f"kwispr-{version}-1-x86_64.pkg.tar.zst"
    if method == "deb":
        return f"kwispr_{version}-1_amd64.deb"
    if method == "source":
        return f"kwispr-{version}.tar.gz"
    raise Unsupported(f"unsupported install method {method!r}")


# ---------------------------------------------------------------------------
# Install commands
# ---------------------------------------------------------------------------


def _flag(options: dict, key: str, on: str, off: str) -> list[str]:
    value = options.get(key)
    if value is True:
        return [on]
    if value is False:
        return [off]
    return []


def source_install_args(installation: Installation, allow_package_install: bool = False) -> list[str]:
    """Reproduce the recorded source install noninteractively."""
    options = installation.options
    args = ["--prefix", installation.prefix, "--yes", "--plain", "--no-open-settings"]
    args += _flag(options, "with_local_stt", "--with-local-stt", "--without-local-stt")
    if options.get("with_local_stt") is True:
        args += _flag(options, "local_stt_autostart", "--local-stt-autostart", "--no-local-stt-autostart")
    args += _flag(options, "tray_autostart", "--autostart", "--no-autostart")
    args += _flag(options, "with_live", "--with-live", "--without-live")
    backend = options.get("build_backend")
    # "existing" artifacts do not exist in a fresh release tarball.
    args += ["--build-backend", backend if backend in BUILD_BACKENDS else "auto"]
    if options.get("keep_build_deps") is True:
        args.append("--keep-build-deps")
    if options.get("systemd_actions") is False:
        args.append("--no-systemd-actions")
    if allow_package_install:
        args.append("--allow-package-install")
    return args


def package_install_command(method: str, path: Path, as_root: bool) -> list[str]:
    """Install a verified local package file.

    The path is absolute because pkexec changes the working directory; apt-get
    treats an argument starting with "/" (like "./") as a local .deb file.
    """
    if not path.is_absolute():
        raise UpdateError("package path must be absolute")
    if method == "pacman":
        command = ["pacman", "-U", "--noconfirm", str(path)]
    elif method == "deb":
        command = ["apt-get", "install", "-y", str(path)]
    else:
        raise UpdateError(f"{method} is not a package install method")
    return command if as_root else ["pkexec", *command]


def safe_extract_source(archive: Path, destination: Path, version: Version) -> Path:
    """Extract a verified source tarball; every member must stay inside kwispr-<ver>/."""
    top = f"kwispr-{version}"
    total = 0
    try:
        with tarfile.open(archive, "r:gz") as tar:
            members = tar.getmembers()
            if len(members) > MAX_ARCHIVE_MEMBERS:
                raise UpdateError("source archive has too many entries")
            for member in members:
                path = PurePosixPath(member.name)
                if path.is_absolute() or ".." in path.parts or not path.parts or path.parts[0] != top:
                    raise UpdateError(f"unexpected path in source archive: {member.name!r}")
                if not (member.isfile() or member.isdir() or member.issym()):
                    raise UpdateError(f"unsupported entry type in source archive: {member.name!r}")
                if member.issym():
                    target = PurePosixPath(member.linkname)
                    resolved = (path.parent / target).parts
                    depth = 0
                    for part in resolved:
                        depth += -1 if part == ".." else (0 if part == "." else 1)
                        if depth < 1:
                            break
                    if target.is_absolute() or depth < 1:
                        raise UpdateError(f"symlink escapes the source archive: {member.name!r}")
                total += max(member.size, 0)
                if total > MAX_EXTRACTED_SIZE:
                    raise UpdateError("source archive is too large when extracted")
            if not hasattr(tarfile, "data_filter"):
                raise UpdateError("Python with tarfile extraction filters (3.12+) is required")
            tar.extractall(destination, members=members, filter="data")
    except (tarfile.TarError, OSError) as exc:
        raise UpdateError(f"cannot extract source archive: {exc}") from None
    root = destination / top
    installer = root / "install.sh"
    if not installer.is_file() or installer.is_symlink():
        raise UpdateError("source archive has no install.sh")
    version_file = root / "VERSION"
    try:
        packaged = version_file.read_text(encoding="utf-8").strip()
    except OSError:
        raise UpdateError("source archive has no VERSION file") from None
    if packaged != str(version):
        raise UpdateError(f"source archive VERSION {packaged!r} does not match release {version}")
    return root


# ---------------------------------------------------------------------------
# Progress reporting
# ---------------------------------------------------------------------------


class Reporter:
    """Write progress to stdout (best effort) and an optional JSON-lines status file.

    The tray may be stopped while a source install replaces it; output must never
    fail the update because the reader went away.
    """

    def __init__(self, status_file: Path | None = None, stream: IO[str] | None = None) -> None:
        self.stream = stream if stream is not None else sys.stdout
        self.status_file = status_file
        if status_file is not None:
            status_file.parent.mkdir(parents=True, exist_ok=True)
            fd = os.open(status_file, os.O_WRONLY | os.O_CREAT | os.O_TRUNC | os.O_CLOEXEC, 0o600)
            os.close(fd)

    def _emit(self, text: str) -> None:
        if self.stream is None:
            return
        try:
            self.stream.write(text + "\n")
            self.stream.flush()
        except (OSError, ValueError):
            self.stream = None

    def _record(self, event: dict) -> None:
        if self.status_file is None:
            return
        try:
            with open(self.status_file, "a", encoding="utf-8") as handle:
                handle.write(json.dumps(event, ensure_ascii=False) + "\n")
        except OSError:
            pass

    def phase(self, phase: str, message: str) -> None:
        self._emit(message)
        self._record({"phase": phase, "message": message})

    def log(self, line: str) -> None:
        self._emit(line)
        self._record({"log": line})

    def result(self, ok: bool, message: str, version: str | None = None) -> None:
        self._emit(message)
        event = {"ok": ok, "message": message}
        if version:
            event["version"] = version
        self._record(event)


def notify(title: str, body: str) -> None:
    if shutil.which("notify-send"):
        with contextlib.suppress(OSError, subprocess.SubprocessError):
            subprocess.run(["notify-send", "-a", "kwispr", "-t", "8000", title, body],
                           stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL,
                           stderr=subprocess.DEVNULL, timeout=10)


# ---------------------------------------------------------------------------
# Check / install
# ---------------------------------------------------------------------------


@dataclass(frozen=True)
class CheckResult:
    installation: Installation
    release: Release

    @property
    def available(self) -> bool:
        installed = self.installation.version
        return installed is not None and self.release.version > installed


def check(metadata_path: Path, client: GitHubClient) -> CheckResult:
    installation = load_installation(metadata_path)
    return CheckResult(installation=installation, release=client.latest())


Runner = Callable[..., int]


def _default_runner(command: list[str], cwd: Path, env: dict[str, str] | None, reporter: Reporter) -> int:
    # A closing terminal or a tray replaced by the installer must not stop the
    # installation midway; its output is relayed best-effort by the Reporter.
    for sig in (signal.SIGHUP, signal.SIGPIPE):
        with contextlib.suppress(ValueError, OSError):
            signal.signal(sig, signal.SIG_IGN)
    process = subprocess.Popen(
        command, cwd=cwd, env=env, stdin=subprocess.DEVNULL,
        stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True, errors="replace",
    )
    assert process.stdout is not None
    for line in process.stdout:
        reporter.log(line.rstrip("\n"))
    return process.wait()


@contextlib.contextmanager
def update_lock(path: Path):
    path.parent.mkdir(parents=True, exist_ok=True)
    fd = os.open(path, os.O_RDWR | os.O_CREAT | os.O_CLOEXEC, 0o600)
    try:
        try:
            fcntl.flock(fd, fcntl.LOCK_EX | fcntl.LOCK_NB)
        except BlockingIOError:
            raise UpdateError("another Kwispr update is already running") from None
        yield
    finally:
        os.close(fd)


def cache_dir() -> Path:
    base = os.environ.get("XDG_CACHE_HOME") or os.path.join(os.path.expanduser("~"), ".cache")
    return Path(base) / "kwispr"


def install(
    metadata_path: Path,
    client: GitHubClient,
    reporter: Reporter,
    *,
    want: Version | None = None,
    allow_package_install: bool = False,
    expected_install: str | None = None,
    confirm: Callable[[str], bool] | None = None,
    runner: Runner = _default_runner,
    work_root: Path | None = None,
    as_root: bool | None = None,
) -> Version:
    if as_root is None:
        as_root = os.geteuid() == 0
    reporter.phase("checking", "Checking the latest Kwispr release…")
    installation = load_installation(metadata_path)
    if expected_install and installation.fingerprint() != expected_install:
        raise UpdateError('Install settings changed since confirmation; check again')
    if installation.method == "source" and as_root:
        raise UpdateError("run the update as the user who installed Kwispr, not as root")
    if (installation.method == 'source' and installation.options.get('with_local_stt') is not True
            and os.path.lexists(config_home() / 'systemd/user/kwispr-local-stt.service')):
        raise Unsupported('Install options would remove the existing local STT service; reconcile them before updating.')
    release = client.latest()
    target = release.version
    if want is not None and want != target:
        raise UpdateError(f"the latest release is now {target}, not {want}; check again")
    if installation.version is None and installation.method != 'source':
        raise Unsupported(
            f"The installed Kwispr version is unknown, so v{target} cannot be confirmed as newer. "
            "Reinstall from a release to enable automatic updates."
        )
    if installation.version is not None and target <= installation.version:
        raise UpdateError(f"Kwispr {installation.version} is up to date (latest release is {target})")
    name = asset_name(installation.method, target)
    if name not in release.assets:
        raise UpdateError(f"release {release.tag} has no {installation.method} asset ({name})")
    if confirm is not None and not confirm(f"Update Kwispr {installation.version or 'installed version unknown'} → {target}?\n{installation.description()}"):
        raise UpdateError("update cancelled")

    work_root = work_root or Path(tempfile.gettempdir())
    workdir = Path(tempfile.mkdtemp(prefix="kwispr-update-", dir=work_root))
    try:
        reporter.phase("downloading", f"Downloading {name}…")
        sums = client.checksums(release)
        if name not in sums:
            raise UpdateError(f"SHA256SUMS has no entry for {name}")
        download_dir = workdir / "download"
        download_dir.mkdir(mode=0o755)
        os.chmod(workdir, 0o755)  # pkexec'd package managers must reach the file
        asset_path = download_dir / name
        client.download(release, name, sums, asset_path)
        os.chmod(asset_path, 0o644)
        reporter.phase("verifying", f"Verified {name} against SHA256SUMS")

        if installation.method == "source":
            extract_dir = workdir / "source"
            extract_dir.mkdir(mode=0o700)
            source_root = safe_extract_source(asset_path, extract_dir, target)
            command = ["bash", str(source_root / "install.sh"),
                       *source_install_args(installation, allow_package_install)]
            cwd = source_root
            env = {k: v for k, v in os.environ.items() if k not in INSTALLER_ENV_BLOCKLIST}
            env['KWISPR_UPDATE_PRESERVE_STT'] = '1'
            if reporter.status_file:
                command.append('--defer-restart')
            if allow_package_install and shutil.which('pacman') and not sys.stdin.isatty():
                if not (shutil.which('pkexec') and (env.get('DISPLAY') or env.get('WAYLAND_DISPLAY'))):
                    raise UpdateError('Graphical authorization unavailable; run `kwispr update` in a terminal')
                command.append('--graphical-auth')
            for flag in ('--defer-restart', '--graphical-auth'):
                if flag in command and flag not in (source_root / 'install.sh').read_text():
                    raise UpdateError('Release lacks tray installation support; run `kwispr update` in a terminal')
        else:
            command = package_install_command(installation.method, asset_path.resolve(), as_root)
            if not as_root and shutil.which("pkexec") is None:
                raise UpdateError("pkexec is required to install the update package (install polkit)")
            cwd = download_dir
            env = None

        # The download can take minutes; never downgrade a concurrent upgrade.
        current = load_installation(metadata_path)
        if current != installation:
            raise UpdateError("the installed Kwispr changed during the download; check again")

        reporter.phase("installing", f"Installing Kwispr {target}…")
        try:
            status = runner(command, cwd, env, reporter)
        except FileNotFoundError as exc:
            raise UpdateError(f"cannot run {command[0]}: {exc.strerror}") from None
        if installation.method != "source" and not as_root and status in (126, 127):
            raise UpdateError("permission to install the update was not granted")
        if installation.method == "source" and status == INSTALLER_NO_DOWNLOAD:
            raise UpdateError(f"network error: the programs of the release could not be downloaded; Kwispr {installation.version or 'unknown'} is still installed")
        if status != 0:
            if '--graphical-auth' in command:
                raise UpdateError(f'Graphical installation failed ({status}); run `kwispr update` in a terminal')
            raise UpdateError(f"the installer failed with exit status {status}; Kwispr {installation.version or 'unknown'} is still installed")
    finally:
        shutil.rmtree(workdir, ignore_errors=True)

    try:
        after = load_installation(metadata_path)
    except UpdateError as exc:
        raise UpdateError(f"installed, but the result could not be confirmed: {exc}") from None
    if after.version != target:
        raise UpdateError(f"installation finished but the installed version is {after.version or 'unknown'}")
    if installation.method == "source" and _live_failed(metadata_path):
        reporter.phase("installing", "Kwispr Live was not installed; the next update tries again. See the log.")
    return target


def _live_failed(metadata_path: Path) -> bool:
    try:
        return json.loads(metadata_path.read_text(encoding="utf-8"))["live"]["status"] == "failed"
    except (OSError, ValueError, KeyError, TypeError):
        return False


# ---------------------------------------------------------------------------
# CLI
# ---------------------------------------------------------------------------


def _interactive_confirm(prompt: str) -> bool:
    try:
        answer = input(f"{prompt} [y/N] ")
    except EOFError:
        return False
    return answer.strip().lower() in ("y", "yes")


def main(argv: Iterable[str] | None = None, client: GitHubClient | None = None) -> int:
    parser = argparse.ArgumentParser(prog="kwispr update", description="Check for or install a newer Kwispr release.")
    parser.add_argument("--check", action="store_true", help="0 available, 1 error, 2 up to date, 3 unsupported, 4 source version unknown")
    parser.add_argument("--json", action="store_true", help="with --check, print one JSON object")
    parser.add_argument("--yes", "-y", action="store_true", help="install without asking")
    parser.add_argument("--version", dest="want", metavar="X.Y.Z", help="install only if this is the latest release")
    parser.add_argument("--allow-package-install", action="store_true",
                        help="source installs: let install.sh install missing Arch build packages")
    parser.add_argument("--status-file", type=Path, help=argparse.SUPPRESS)
    parser.add_argument("--expected-install", help=argparse.SUPPRESS)
    args = parser.parse_args(list(argv) if argv is not None else None)

    metadata_path = default_metadata_path()
    client = client or GitHubClient()

    if args.check:
        result: dict = {"status": "error"}
        code = EXIT_ERROR
        try:
            outcome = check(metadata_path, client)
            inst = outcome.installation
            result.update(method=inst.method, installed=str(inst.version) if inst.version else None,
                          latest=str(outcome.release.version), fingerprint=inst.fingerprint())
            if inst.version is None:
                result["status"], code = ("unknown", EXIT_UNKNOWN) if inst.method == 'source' else ("unsupported", EXIT_UNSUPPORTED)
                message = f"Installed version unknown; latest release is {outcome.release.version}"
                if inst.inferred:
                    message += '\n' + inst.description()
            elif outcome.available:
                result["status"], code = "available", EXIT_AVAILABLE
                message = f"Update available: {inst.version} → {outcome.release.version}"
            else:
                result["status"], code = "current", EXIT_CURRENT
                message = f"Kwispr {inst.version} is up to date (latest release: {outcome.release.version})"
        except Unsupported as exc:
            result["status"], code, message = "unsupported", EXIT_UNSUPPORTED, str(exc)
        except UpdateError as exc:
            message = f"Update check failed: {exc}"
        result["message"] = message
        if args.json:
            print(json.dumps(result))
        elif code == EXIT_ERROR:
            print(message, file=sys.stderr)
        else:
            print(message)
        return code

    reporter = Reporter(status_file=args.status_file)
    confirm = None
    if not args.yes:
        if not sys.stdin.isatty():
            reporter.result(False, "Refusing to update noninteractively without --yes")
            return EXIT_ERROR
        confirm = _interactive_confirm
    want = None
    try:
        if args.want:
            want = Version.parse(args.want)
        with update_lock(cache_dir() / "update.lock"):
            installed = install(metadata_path, client, reporter, want=want,
                                allow_package_install=args.allow_package_install, confirm=confirm, expected_install=args.expected_install)
    except Unsupported as exc:
        reporter.result(False, str(exc))
        return EXIT_UNSUPPORTED
    except UpdateError as exc:
        reporter.result(False, f"Update failed: {exc}")
        notify("Kwispr update failed", str(exc))
        return EXIT_ERROR
    except KeyboardInterrupt:
        reporter.result(False, "Update cancelled")
        return 130
    reporter.result(True, f"Kwispr {installed} installed. Restart the Kwispr tray to use it.", str(installed))
    notify("Kwispr updated", f"Version {installed} is installed.")
    return 0


if __name__ == "__main__":
    sys.exit(main())
