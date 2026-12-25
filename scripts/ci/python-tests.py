#!/usr/bin/env python3
"""Run one group of the Python unittest suite, so CI can shard it in parallel.

Usage: python-tests.py GROUP | --list

The full suite takes ~10 minutes serially (installer contract tests spend
most of that waiting on subprocess timeouts). Groups are disjoint and their
union is every test module: "other" collects anything not named explicitly,
so new test files are never silently skipped.
"""
import subprocess
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]

NAMED = {
    'shell': ['tests/test_kwispr_sh_contract.py', 'tests/test_setup_contract.py'],
    'installer': ['tests/test_install_contract.py', 'tests/test_install_live_contract.py',
                  'tests/test_install_ready_files.py',
                  'tests/test_arch_build_backend_contract.py'],
    'meetings': sorted(str(p.relative_to(ROOT)) for p in ROOT.glob('tests/test_meeting_*.py')),
}


def all_modules():
    found = sorted(str(p.relative_to(ROOT)) for p in ROOT.glob('tests/test_*.py'))
    found += sorted(str(p.relative_to(ROOT)) for p in ROOT.glob('test_*.py'))
    return found


def groups():
    named = {path for paths in NAMED.values() for path in paths}
    missing = named - set(all_modules())
    if missing:
        raise SystemExit(f'Named test modules do not exist: {sorted(missing)}')
    return {**NAMED, 'other': [path for path in all_modules() if path not in named]}


def module_name(path):
    return path.removesuffix('.py').replace('/', '.')


def main():
    if sys.argv[1:] == ['--list']:
        for name, paths in groups().items():
            print(f'{name}: {" ".join(paths)}')
        return 0
    if len(sys.argv) != 2 or sys.argv[1] not in groups():
        print(f'Usage: python-tests.py {"|".join(groups())}|--list', file=sys.stderr)
        return 2
    modules = [module_name(path) for path in groups()[sys.argv[1]]]
    return subprocess.call([sys.executable, '-m', 'unittest', '-v', *modules], cwd=ROOT)


if __name__ == '__main__':
    sys.exit(main())
