#!/usr/bin/env python3
"""Verify matrix provenance/checksums, then collect the publishable assets.

Usage: assemble.py ARTIFACTS_DIR OUTPUT_DIR VERSION COMMIT

ARTIFACTS_DIR holds release-arch/ and release-debian/ as produced by
native-packages.sh. OUTPUT_DIR receives exactly the public release assets:
the Arch package, the Debian package, the source archive and SHA256SUMS.
"""
import hashlib
import json
import re
import shutil
import sys
import tarfile
from pathlib import Path

from plan import SHA, version_tuple


def digest(path):
    with path.open('rb') as source:
        return hashlib.file_digest(source, 'sha256').hexdigest()


def asset_names(version):
    """Public asset names; a shared contract with the self-update client."""
    return {
        'arch': f'kwispr-{version}-1-x86_64.pkg.tar.zst',
        'debian': f'kwispr_{version}-1_amd64.deb',
        'source': f'kwispr-{version}.tar.gz',
    }


def verify_manifest(directory, expected):
    """Require exactly EXPECTED + SHA256SUMS as regular files, all hashes matching."""
    entries = list(directory.iterdir())
    if any(not path.is_file() or path.is_symlink() for path in entries):
        raise ValueError('Non-regular artifact refused')
    if {path.name for path in entries} != set(expected) | {'SHA256SUMS'}:
        raise ValueError('Missing or unexpected artifact files')
    found = {}
    for line in (directory / 'SHA256SUMS').read_text().splitlines():
        match = re.fullmatch(r'([0-9a-f]{64})  (?:\./)?([^/]+)', line)
        if not match or match[2] not in expected or match[2] in found:
            raise ValueError('Unsafe or duplicate checksum entry')
        found[match[2]] = match[1]
    if found.keys() != set(expected):
        raise ValueError('Checksum manifest does not cover expected payloads')
    for name, checksum in found.items():
        if digest(directory / name) != checksum:
            raise ValueError('Artifact checksum mismatch')
    return found


def check_source_archive(path, version):
    prefix = f'kwispr-{version}/'
    with tarfile.open(path) as bundle:
        members = bundle.getmembers()
        if not members or any(not (m.name + '/').startswith(prefix) for m in members):
            raise ValueError('Source archive must contain a single kwispr-<VERSION>/ directory')
        if any(m.name.startswith('/') or '..' in Path(m.name).parts for m in members):
            raise ValueError('Unsafe path in source archive')
        info = bundle.getmember(prefix + 'VERSION')
        if not info.isfile() or bundle.extractfile(info).read().decode().strip() != version:
            raise ValueError('Source archive VERSION does not match the release')


def assemble(source, output, version, commit):
    version_tuple(version)
    if not SHA.fullmatch(commit):
        raise ValueError('Expected full source SHA')
    names = asset_names(version)
    archive_hashes = set()
    for distro in ('arch', 'debian'):
        directory = source / f'release-{distro}'
        hashes = verify_manifest(directory, {names[distro], names['source'], 'SOURCE.json', 'BUILDER.txt'})
        provenance = json.loads((directory / 'SOURCE.json').read_text())
        if provenance.get('commit') != commit or provenance.get('version') != version:
            raise ValueError('Package source revision/version mismatch')
        if provenance.get('source_sha256') != hashes[names['source']]:
            raise ValueError('Package source archive mismatch')
        archive_hashes.add(hashes[names['source']])
    if len(archive_hashes) != 1:
        raise ValueError('Matrix jobs produced different source archives')
    check_source_archive(source / 'release-arch' / names['source'], version)

    output.mkdir(parents=True, exist_ok=False)
    copies = [
        (source / 'release-arch' / names['arch'], names['arch']),
        (source / 'release-debian' / names['debian'], names['debian']),
        (source / 'release-arch' / names['source'], names['source']),
    ]
    for path, name in copies:
        shutil.copyfile(path, output / name)
    (output / 'SHA256SUMS').write_text(''.join(f'{digest(output / name)}  {name}\n' for name in sorted(names.values())))


if __name__ == '__main__':
    assemble(Path(sys.argv[1]), Path(sys.argv[2]), sys.argv[3], sys.argv[4])
