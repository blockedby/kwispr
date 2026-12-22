#!/usr/bin/env python3
"""Validate an installed kwispr native package inside a disposable container.

Usage: installed-test.py VERSION pacman|deb

Run as root after `pacman -U` / `apt-get install`. Runs user-facing commands
as the unprivileged "tester" account so nothing depends on root's HOME.
Never touches the host: it is copied into and executed in the container only.
"""
import json
import os
import pwd
import socket
import subprocess
import sys
import tempfile
import time
import tomllib
import urllib.request
from pathlib import Path

REQUIRED_FILES = [
    '/usr/bin/kwispr',
    '/usr/bin/kde-whisper',
    '/usr/lib/kwispr/kde-whisper',
    '/usr/lib/kwispr/start-local-stt',
    '/usr/lib/kwispr/local-stt/kwispr-local-stt',
    '/usr/lib/systemd/user/kwispr-local-stt.service',
    '/usr/share/kwispr/install.json',
    '/usr/share/kwispr/runtime/kwispr.sh',
    '/usr/share/kwispr/runtime/kwispr-models.py',
    '/usr/share/kwispr/runtime/kwispr-meetings.py',
    '/usr/share/kwispr/runtime/kwispr-meetings-setup.py',
    '/usr/share/kwispr/runtime/kwispr-files.py',
    '/usr/share/kwispr/runtime/kwispr_meetings/__init__.py',
    '/usr/share/kwispr/runtime/models/local-stt-catalog.json',
    '/usr/share/kwispr/runtime/sounds/start.wav',
    '/usr/share/kwispr/runtime/sounds/stop.wav',
    '/usr/share/kwispr/runtime/sounds/ready.wav',
    '/usr/share/applications/org.kwispr.KdeWhisper.desktop',
    '/usr/share/metainfo/org.kwispr.KdeWhisper.metainfo.xml',
    '/usr/share/icons/hicolor/scalable/apps/org.kwispr.KdeWhisper.svg',
    '/usr/share/licenses/kwispr/LICENSE',
]
EXECUTABLES = [
    '/usr/bin/kwispr', '/usr/bin/kde-whisper', '/usr/lib/kwispr/kde-whisper',
    '/usr/lib/kwispr/start-local-stt', '/usr/lib/kwispr/local-stt/kwispr-local-stt',
    '/usr/share/kwispr/runtime/kwispr.sh', '/usr/share/kwispr/runtime/kwispr-models.py',
]
# Live dictation is in the Arch package only (see docs/releases.md).
LIVE = Path('/usr/lib/kwispr/live')
LIVE_FILES = [
    '/usr/bin/kwispr-live',
    f'{LIVE}/bin/kwispr-live',
    f'{LIVE}/bin/kwispr-engine',
    f'{LIVE}/lib/libonnxruntime.so',
    f'{LIVE}/lib/engine/libtranscribe.so.0.6',
    f'{LIVE}/lib/engine/libggml-vulkan.so',
    '/usr/share/applications/org.kwispr.Live.desktop',
    '/usr/share/icons/hicolor/scalable/apps/kwispr-live.svg',
    '/usr/share/licenses/kwispr/live/OFL-golos-text.txt',
    '/usr/share/licenses/kwispr/live/NOTICE-common-words.txt',
    '/usr/share/licenses/kwispr/live/onnxruntime.LICENSE',
    '/usr/share/licenses/kwispr/live/onnxruntime.ThirdPartyNotices.txt',
    '/usr/share/licenses/kwispr/live/transcribe-cpp.LICENSE',
    '/usr/share/licenses/kwispr/live/ggml.LICENSE',
]
# Runtime commands kwispr.sh and the helpers expect from package dependencies.
COMMANDS = ['bash', 'python3', 'ffmpeg', 'curl', 'jq', 'wl-copy', 'notify-send', 'pactl', 'paplay']


def check(condition, message):
    if not condition:
        raise SystemExit(f'installed-test: FAIL: {message}')
    print(f'installed-test: ok: {message}')


def as_tester(command, home, **kwargs):
    user = pwd.getpwnam('tester')
    env = {
        'HOME': str(home), 'PATH': '/usr/bin:/bin', 'LANG': 'C.UTF-8',
        'XDG_CONFIG_HOME': str(home / '.config'), 'XDG_DATA_HOME': str(home / '.local/share'),
        'XDG_CACHE_HOME': str(home / '.cache'),
    }
    env.update(kwargs.pop('env', {}))
    return subprocess.run(command, env=env, user=user.pw_uid, group=user.pw_gid, extra_groups=[],
                          text=True, capture_output=True, **kwargs)


def unresolved_libraries(path, library_path=None):
    env = {**os.environ, 'LD_LIBRARY_PATH': library_path} if library_path else None
    result = subprocess.run(['ldd', path], text=True, capture_output=True, env=env)
    if result.returncode != 0:
        return [result.stderr.strip() or 'ldd failed']
    return [line.strip() for line in result.stdout.splitlines() if 'not found' in line]


def free_port():
    with socket.socket() as probe:
        probe.bind(('127.0.0.1', 0))
        return probe.getsockname()[1]


def check_live(home):
    for path in LIVE_FILES:
        check(Path(path).is_file(), f'{path} is installed')
    for name in ('kwispr-live', 'kwispr-engine'):
        check(os.access(LIVE / 'bin' / name, os.X_OK), f'{name} is executable')
    check(Path('/usr/bin/kwispr-live').resolve() == LIVE / 'bin/kwispr-live', 'kwispr-live on PATH is the packaged one')

    # The app starts the engine with exactly this library path.
    engine_libraries = str(LIVE / 'lib/engine')
    elves = [str(path) for path in LIVE.rglob('*') if path.is_file() and not path.is_symlink()]
    for path in elves:
        missing = unresolved_libraries(path, engine_libraries)
        check(not missing, f'{path} resolves all libraries {missing or ""}')
    for command in ('parec', 'pactl'):
        check(subprocess.run(['sh', '-c', f'command -v {command}'], capture_output=True).returncode == 0,
              f'runtime command {command} is available')

    printed = as_tester(['kwispr-live', '--print-config'], home, timeout=60)
    check(printed.returncode == 0, f'kwispr-live --print-config {printed.stderr.strip()}')
    settings = tomllib.loads(printed.stdout)
    check(settings['ort_library'] == str(LIVE / 'lib/libonnxruntime.so'), 'the packaged ONNX Runtime is used')
    for key in ('model_directory', 'models_directory'):
        check(Path(settings[key]).is_relative_to(home), f'{key} is in the user directory')
    check(not list(home.rglob('*')), 'printing the configuration writes nothing')

    devices = as_tester([str(LIVE / 'bin/kwispr-engine'), '--devices'], home,
                        env={'LD_LIBRARY_PATH': engine_libraries}, timeout=60)
    check(devices.returncode == 0 and devices.stdout.strip(),
          f'kwispr-engine lists devices: {devices.stdout.strip()} {devices.stderr.strip()}')

    entry = Path('/usr/share/applications/org.kwispr.Live.desktop').read_text()
    check('Exec="/usr/bin/kwispr-live" --settings' in entry, 'live desktop entry starts the packaged app')


def main():
    version, method = sys.argv[1:]
    check(method in ('pacman', 'deb'), f'method {method}')

    for path in REQUIRED_FILES:
        check(Path(path).is_file(), f'{path} is installed')
    for path in EXECUTABLES:
        check(os.access(path, os.X_OK), f'{path} is executable')
    check(not list(Path('/usr/share/kwispr').rglob('__pycache__')), 'no bytecode caches are shipped')

    metadata = json.loads(Path('/usr/share/kwispr/install.json').read_text())
    check(metadata == {'version': version, 'method': method, 'prefix': '/usr'}, f'install.json is {metadata}')

    # Every shipped ELF must resolve against declared dependencies only.
    elves = ['/usr/lib/kwispr/kde-whisper', '/usr/lib/kwispr/local-stt/kwispr-local-stt']
    elves += sorted(str(path) for path in Path('/usr/lib/kwispr/local-stt').glob('lib*.so*') if not path.is_symlink())
    check(any('libtranscribe' in path for path in elves), 'transcribe runtime library is shipped')
    for path in elves:
        missing = unresolved_libraries(path)
        check(not missing, f'{path} resolves all libraries {missing or ""}')

    for command in COMMANDS:
        check(subprocess.run(['sh', '-c', f'command -v {command}'], capture_output=True).returncode == 0,
              f'runtime command {command} is available')

    desktop = Path('/usr/share/applications/org.kwispr.KdeWhisper.desktop').read_text()
    check('Exec=kde-whisper' in desktop, 'desktop entry launches kde-whisper from PATH')
    unit = Path('/usr/lib/systemd/user/kwispr-local-stt.service').read_text()
    check('ExecStart=/usr/lib/kwispr/start-local-stt' in unit, 'user unit starts the packaged launcher')
    for location in ('/etc/systemd/user/default.target.wants', '/etc/xdg/autostart'):
        check(not list(Path(location).glob('*kwispr*')) if Path(location).exists() else True,
              f'nothing is enabled system-wide in {location}')

    if method == 'pacman':
        with tempfile.TemporaryDirectory(prefix='kwispr-live-home-') as temporary:
            os.chown(temporary, pwd.getpwnam('tester').pw_uid, pwd.getpwnam('tester').pw_gid)
            check_live(Path(temporary))
    else:
        check(not LIVE.exists() and not Path('/usr/bin/kwispr-live').exists(),
              'live dictation is not in this package')

    with tempfile.TemporaryDirectory(prefix='kwispr-home-') as temporary:
        home = Path(temporary)
        os.chown(home, pwd.getpwnam('tester').pw_uid, pwd.getpwnam('tester').pw_gid)

        listing = as_tester(['kwispr', 'models', 'list'], home)
        check(listing.returncode == 0 and listing.stdout.strip(), f'kwispr models list {listing.stderr.strip()}')
        files = as_tester(['kwispr', 'files', '--help'], home)
        check(files.returncode == 0 and 'transcribe' in files.stdout, f'kwispr files --help {files.stderr.strip()}')

        # The packaged service launcher must start the runtime as a normal user,
        # load the Vulkan/CPU backends and answer /health without any model.
        port = free_port()
        config = home / '.config/kwispr'
        config.mkdir(parents=True)
        (config / 'config.env').write_text(f'KWISPR_LOCAL_STT_PORT={port}\nKWISPR_LOCAL_STT_DEVICE=cpu\n')
        for path in (home / '.config', config, config / 'config.env'):
            os.chown(path, pwd.getpwnam('tester').pw_uid, pwd.getpwnam('tester').pw_gid)
        user = pwd.getpwnam('tester')
        server = subprocess.Popen(['/usr/lib/kwispr/start-local-stt'], user=user.pw_uid, group=user.pw_gid,
                                  extra_groups=[], text=True, stdout=subprocess.PIPE, stderr=subprocess.STDOUT,
                                  env={'HOME': str(home), 'PATH': '/usr/bin:/bin', 'LANG': 'C.UTF-8'})
        try:
            health = None
            direct = urllib.request.build_opener(urllib.request.ProxyHandler({}))
            deadline = time.monotonic() + 60
            while time.monotonic() < deadline and server.poll() is None:
                try:
                    with direct.open(f'http://127.0.0.1:{port}/health', timeout=2) as response:
                        health = json.loads(response.read())
                        break
                except OSError:
                    time.sleep(0.5)
        finally:
            server.terminate()
            try:
                output, _ = server.communicate(timeout=10)
            except subprocess.TimeoutExpired:
                server.kill()
                output, _ = server.communicate()
        check(health is not None and health.get('status') == 'ok', f'local STT /health answered {health}\n{output}')

    print('installed-test: all checks passed')


if __name__ == '__main__':
    main()
