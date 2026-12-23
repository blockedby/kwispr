#!/usr/bin/env python3
"""Release control-plane regression tests; GitHub writes are always mocked."""
import copy
import importlib.util
import io
import json
import re
import shutil
import subprocess
import sys
import tarfile
import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / 'scripts/release'))
import assemble  # noqa: E402
import plan  # noqa: E402
import publish  # noqa: E402

COMMIT = 'a' * 40
REPO = 'blockedby/kwispr'
EVENT = {'action': 'closed', 'repository': {'full_name': REPO}, 'pull_request': {
    'number': 50, 'merged': True, 'labels': [{'name': 'release'}],
    'base': {'ref': 'main', 'repo': {'full_name': REPO}}, 'merge_commit_sha': COMMIT,
}}
FILES = [{'filename': 'VERSION', 'status': 'modified'}]
NOTES = '## What changed\n\n- Fixture change.\n'
PUBLIC = {'kwispr-1.1.0-1-x86_64.pkg.tar.zst', 'kwispr_1.1.0-1_amd64.deb', 'kwispr-1.1.0.tar.gz'}


def checksums(directory):
    (directory / 'SHA256SUMS').write_text(''.join(
        f'{assemble.digest(p)}  {p.name}\n' for p in sorted(directory.iterdir()) if p.name != 'SHA256SUMS'))


def source_archive(path, version='1.1.0', top=None):
    top = top or f'kwispr-{version}'
    with tarfile.open(path, 'w:gz') as bundle:
        for name, content in [('VERSION', f'{version}\n'.encode()), ('kwispr.sh', b'#!/bin/sh\n')]:
            info = tarfile.TarInfo(f'{top}/{name}')
            info.size = len(content)
            bundle.addfile(info, io.BytesIO(content))


def fixtures(root):
    archive = root / 'kwispr-1.1.0.tar.gz'
    source_archive(archive)
    for distro, package in [('arch', 'kwispr-1.1.0-1-x86_64.pkg.tar.zst'), ('debian', 'kwispr_1.1.0-1_amd64.deb')]:
        directory = root / f'release-{distro}'
        directory.mkdir()
        (directory / package).write_bytes(f'{distro} package fixture'.encode())
        shutil.copyfile(archive, directory / archive.name)
        (directory / 'SOURCE.json').write_text(json.dumps({
            'version': '1.1.0', 'commit': COMMIT, 'source': archive.name, 'source_sha256': assemble.digest(archive)}))
        (directory / 'BUILDER.txt').write_text('sha256:' + 'b' * 64 + '\n')
        checksums(directory)
    archive.unlink()


class ReleasePlanTest(unittest.TestCase):
    def validate(self, event=EVENT, files=FILES, version='1.1.0\n', tags=('v1.0.0',), head=COMMIT):
        return plan.validate(event, files, version, tags, head, REPO)

    def test_release_notes_are_required(self):
        for text in [None, '', ' \n\n']:
            with self.subTest(text=text), self.assertRaises(ValueError):
                plan.check_notes(text)
        self.assertEqual(plan.check_notes('\n- Fix.\n\n'), '- Fix.\n')
        self.assertEqual(plan.notes_path('1.1.0'), 'docs/releases/1.1.0.md')

    def test_merged_labelled_pr_uses_exact_revision(self):
        self.assertEqual(self.validate(), {'version': '1.1.0', 'tag': 'v1.1.0', 'commit': COMMIT, 'pr': 50})

    def test_events_without_release_authorization_are_rejected(self):
        for field, value in [('merged', False), ('labels', []), ('merge_commit_sha', 'b' * 40),
                             ('merge_commit_sha', None), ('number', '50')]:
            with self.subTest(field=field, value=value):
                event = copy.deepcopy(EVENT)
                event['pull_request'][field] = value
                with self.assertRaises(ValueError):
                    self.validate(event=event)
        for key, value in [('ref', 'openrouter-backend'), ('repo', {'full_name': 'MaksBoi/kwispr'})]:
            event = copy.deepcopy(EVENT)
            event['pull_request']['base'][key] = value
            with self.subTest(key=key), self.assertRaises(ValueError):
                self.validate(event=event)
        event = copy.deepcopy(EVENT)
        event['action'] = 'labeled'
        with self.assertRaises(ValueError):
            self.validate(event=event)

    def test_version_must_change_and_be_new_stable_semver(self):
        with self.assertRaises(ValueError):
            self.validate(files=[])
        with self.assertRaises(ValueError):
            self.validate(files=[{'filename': 'VERSION', 'status': 'removed'}])
        for version in ['v1.1.0', '1.1', '1.01.0', '1.1.0-rc1', '1.1.0\n\n', '1.1.0\ncommit=evil', ' 1.1.0']:
            with self.subTest(version=version), self.assertRaises(ValueError):
                self.validate(version=version)

    def test_version_must_exceed_existing_v1_0_0(self):
        # v1.0.0 already exists in the repository; the first pipeline release must be newer.
        for version in ['1.0.0\n', '0.9.9\n']:
            with self.subTest(version=version), self.assertRaises(ValueError):
                self.validate(version=version)
        for tags in [('v1.1.0',), ('v1.2.0',), ('v2.0.0',)]:
            with self.subTest(tags=tags), self.assertRaises(ValueError):
                self.validate(tags=tags)
        # Non-semver tags never block a release.
        self.assertEqual(self.validate(tags=('v1.0.0', 'nightly', 'v2.0.0-rc1'))['tag'], 'v1.1.0')

    def test_repository_version_file_is_plain_semver(self):
        text = (ROOT / 'VERSION').read_text()
        self.assertRegex(text, r'^(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)\n?$')
        self.assertEqual(text.count('\n'), 1 if text.endswith('\n') else 0)


class ReleaseArtifactsTest(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.addCleanup(self.tmp.cleanup)
        self.root = Path(self.tmp.name)
        self.inputs = self.root / 'inputs'
        self.inputs.mkdir()
        fixtures(self.inputs)
        self.output = self.root / 'output'

    def assemble(self):
        assemble.assemble(self.inputs, self.output, '1.1.0', COMMIT)

    def test_public_assets_are_exactly_the_shared_contract(self):
        self.assemble()
        self.assertEqual({p.name for p in self.output.iterdir()}, PUBLIC | {'SHA256SUMS'})
        lines = (self.output / 'SHA256SUMS').read_text().splitlines()
        self.assertEqual(len(lines), 3)
        for line in lines:
            self.assertRegex(line, r'^[0-9a-f]{64}  [^/ ]+$')
        # The manifest is in sha256sum -c format with bare file names.
        subprocess.run(['sha256sum', '--check', '--strict', '--quiet', 'SHA256SUMS'], cwd=self.output, check=True)
        assemble.verify_manifest(self.output, PUBLIC)
        with self.assertRaises(FileExistsError):
            self.assemble()

    def test_changed_bytes_are_rejected_before_output_creation(self):
        (self.inputs / 'release-arch/BUILDER.txt').write_text('tampered')
        with self.assertRaises(ValueError):
            self.assemble()
        self.assertFalse(self.output.exists())

    def test_missing_or_extra_matrix_files_are_rejected(self):
        (self.inputs / 'release-debian/extra.txt').write_text('surprise')
        with self.assertRaises(ValueError):
            self.assemble()
        (self.inputs / 'release-debian/extra.txt').unlink()
        (self.inputs / 'release-debian/BUILDER.txt').unlink()
        with self.assertRaises(ValueError):
            self.assemble()
        self.assertFalse(self.output.exists())

    def test_valid_checksums_cannot_hide_wrong_source_commit_or_version(self):
        for key, value in [('commit', 'c' * 40), ('version', '1.0.9'), ('source_sha256', 'c' * 64)]:
            with self.subTest(key=key):
                directory = self.inputs / 'release-debian'
                path = directory / 'SOURCE.json'
                original = path.read_text()
                data = json.loads(original)
                data[key] = value
                path.write_text(json.dumps(data))
                checksums(directory)
                with self.assertRaises(ValueError):
                    self.assemble()
                self.assertFalse(self.output.exists())
                path.write_text(original)
                checksums(directory)

    def test_matrix_source_archives_must_be_identical(self):
        directory = self.inputs / 'release-debian'
        with open(directory / 'kwispr-1.1.0.tar.gz', 'ab') as handle:
            handle.write(b'\0')  # same content, different bytes
        data = json.loads((directory / 'SOURCE.json').read_text())
        data['source_sha256'] = assemble.digest(directory / 'kwispr-1.1.0.tar.gz')
        (directory / 'SOURCE.json').write_text(json.dumps(data))
        checksums(directory)
        with self.assertRaisesRegex(ValueError, 'different source archives'):
            self.assemble()

    def test_source_archive_layout_and_version_are_checked(self):
        for top, version in [('kwispr', '1.1.0'), ('kwispr-1.1.0', '1.0.0')]:
            with self.subTest(top=top, version=version):
                for distro in ('arch', 'debian'):
                    directory = self.inputs / f'release-{distro}'
                    archive = directory / 'kwispr-1.1.0.tar.gz'
                    archive.unlink()
                    source_archive(archive, version=version, top=top)
                    data = json.loads((directory / 'SOURCE.json').read_text())
                    data['source_sha256'] = assemble.digest(archive)
                    (directory / 'SOURCE.json').write_text(json.dumps(data))
                    checksums(directory)
                with self.assertRaises((ValueError, KeyError)):
                    self.assemble()
                self.assertFalse(self.output.exists())

    def test_manifest_traversal_and_symlinks_are_rejected(self):
        directory = self.inputs / 'release-arch'
        path = directory / 'SHA256SUMS'
        path.write_text(path.read_text().replace('  BUILDER.txt', '  ../BUILDER.txt'))
        with self.assertRaises(ValueError):
            self.assemble()
        checksums(directory)
        (directory / 'BUILDER.txt').unlink()
        (directory / 'BUILDER.txt').symlink_to('/etc/passwd')
        with self.assertRaises(ValueError):
            self.assemble()

    def fake_gh(self, calls, corrupt=False, seen=None):
        def gh(*args, **kwargs):
            calls.append(args)
            if args[0] == 'api':
                if args[-1].endswith('/releases'):
                    return '[[]]'
                if 'matching-refs' in args[-1]:
                    return json.dumps([{'ref': 'refs/tags/v1.0.0'}])
                if args[-1].endswith('/git/tags'):
                    return json.dumps({'sha': 'd' * 40})
                if '/commits/' in args[-1]:
                    return json.dumps({'sha': COMMIT})
                return '{}'
            if args[:2] == ('release', 'create') and seen is not None:
                seen['notes'] = Path(args[args.index('--notes-file') + 1]).read_text()
                seen['files'] = {Path(a).name for a in args if a.startswith(str(self.output))}
            if args[:2] == ('release', 'download'):
                destination = Path(args[args.index('--dir') + 1])
                shutil.copytree(self.output, destination)
                if corrupt:
                    (destination / 'kwispr_1.1.0-1_amd64.deb').write_bytes(b'corrupt')
            return ''
        return gh

    def test_publisher_stops_before_write_on_existing_tag_release_or_api_error(self):
        self.assemble()
        for existing in ['tag', 'newer-tag', 'release', 'api-error']:
            calls = []

            def gh(*args, **kwargs):
                calls.append(args)
                if existing == 'api-error':
                    raise RuntimeError('network unavailable')
                if 'releases' in args[-1]:
                    return json.dumps([[{'tag_name': 'v1.1.0'}]] if existing == 'release' else [[]])
                return json.dumps([{'ref': 'refs/tags/v1.1.0' if existing == 'tag' else 'refs/tags/v1.2.0'}])
            with self.subTest(existing=existing), patch.object(publish, 'gh', gh), \
                    self.assertRaises((ValueError, RuntimeError)):
                publish.publish(self.output, '1.1.0', COMMIT, '50', REPO, NOTES)
            self.assertFalse(any('POST' in args or args[:2] == ('release', 'create') for args in calls))

    def test_publish_uploads_draft_verifies_download_then_publishes(self):
        self.assemble()
        for corrupt in [False, True]:
            calls, seen = [], {}
            with self.subTest(corrupt=corrupt), patch.object(publish, 'gh', self.fake_gh(calls, corrupt, seen)):
                if corrupt:
                    with self.assertRaises(ValueError):
                        publish.publish(self.output, '1.1.0', COMMIT, '50', REPO, NOTES)
                else:
                    publish.publish(self.output, '1.1.0', COMMIT, '50', REPO, NOTES)
            edits = [args for args in calls if args[:2] == ('release', 'edit')]
            self.assertEqual(len(edits), 0 if corrupt else 1)
            creates = [args for args in calls if args[:2] == ('release', 'create')]
            self.assertIn('--draft', creates[0])
            self.assertIn('--verify-tag', creates[0])
            self.assertEqual(seen['files'], PUBLIC | {'SHA256SUMS'})
            self.assertFalse(any('--clobber' in args or 'PATCH' in args for args in calls))
            tag_payload = [args for args in calls if args[-1].endswith('/git/tags')]
            self.assertEqual(len(tag_payload), 1)

    def test_publisher_refuses_missing_notes_before_any_write(self):
        self.assemble()
        calls = []
        with patch.object(publish, 'gh', lambda *a, **k: calls.append(a) or '[]'), self.assertRaises(ValueError):
            publish.publish(self.output, '1.1.0', COMMIT, '50', REPO, None)
        self.assertEqual(calls, [])

    def test_published_notes_are_the_committed_text(self):
        self.assemble()
        calls, seen = [], {}
        with patch.object(publish, 'gh', self.fake_gh(calls, seen=seen)):
            publish.publish(self.output, '1.1.0', COMMIT, '50', REPO, NOTES)
        self.assertTrue(seen['notes'].startswith(NOTES))
        self.assertIn(COMMIT, seen['notes'])


class SourceArchiveScriptTest(unittest.TestCase):
    """source-archive.sh against a throwaway git repository."""

    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.addCleanup(self.tmp.cleanup)
        self.repo = Path(self.tmp.name) / 'repo'
        (self.repo / 'scripts/release').mkdir(parents=True)
        shutil.copy(ROOT / 'scripts/release/source-archive.sh', self.repo / 'scripts/release/')
        (self.repo / 'VERSION').write_text('1.1.0\n')
        (self.repo / 'kwispr.sh').write_text('#!/bin/sh\n')
        git = ['git', '-C', str(self.repo), '-c', 'user.name=t', '-c', 'user.email=t@example.invalid']
        subprocess.run(['git', 'init', '-q', str(self.repo)], check=True)
        subprocess.run([*git, 'add', '.'], check=True)
        subprocess.run([*git, 'commit', '-qm', 'fixture'], check=True)
        self.script = self.repo / 'scripts/release/source-archive.sh'

    def run_script(self, version, output):
        return subprocess.run(['bash', str(self.script), version, str(output)], capture_output=True, text=True)

    def test_archive_is_reproducible_and_has_versioned_top_directory(self):
        first, second = Path(self.tmp.name) / 'a', Path(self.tmp.name) / 'b'
        self.assertEqual(self.run_script('1.1.0', first).returncode, 0)
        self.assertEqual(self.run_script('1.1.0', second).returncode, 0)
        a, b = first / 'kwispr-1.1.0.tar.gz', second / 'kwispr-1.1.0.tar.gz'
        self.assertEqual(a.read_bytes(), b.read_bytes())
        with tarfile.open(a) as bundle:
            names = bundle.getnames()
            self.assertIn('kwispr-1.1.0/VERSION', names)
            self.assertTrue(all(name.startswith('kwispr-1.1.0') for name in names))
        meta = json.loads((first / 'SOURCE.json').read_text())
        self.assertEqual(meta['source_sha256'], assemble.digest(a))
        self.assertTrue(re.fullmatch(r'[0-9a-f]{40}', meta['commit']))
        self.assertNotEqual(self.run_script('1.1.0', first).returncode, 0, 'must refuse overwrite')

    def test_stable_version_must_match_committed_version_but_candidates_may_differ(self):
        self.assertNotEqual(self.run_script('1.2.0', Path(self.tmp.name) / 'c').returncode, 0)
        self.assertEqual(self.run_script('1.2.0-rc1', Path(self.tmp.name) / 'd').returncode, 0)
        self.assertNotEqual(self.run_script('v1.1.0', Path(self.tmp.name) / 'e').returncode, 0)


class WorkflowWiringTest(unittest.TestCase):
    """Cheap structural guards; actionlint covers syntax in scripts/check.sh."""

    def read(self, name):
        return (ROOT / '.github/workflows' / name).read_text()

    def test_release_runs_only_for_merged_labelled_prs_into_main(self):
        text = self.read('release.yml')
        self.assertIn('types: [closed]', text)
        self.assertIn('branches: [main]', text)
        self.assertIn("github.event.pull_request.merged == true && contains(github.event.pull_request.labels.*.name, 'release')", text)
        self.assertNotIn('pull_request_target', text)
        self.assertEqual(text.count('contents: write'), 1, 'only the publish job may write')

    def test_candidate_workflow_never_publishes(self):
        text = self.read('native-packages.yml')
        self.assertIn('workflow_dispatch', text)
        self.assertNotIn('contents: write', text)
        self.assertNotIn('publish.py', text)

    def test_checks_start_by_hand_only_and_no_release_waits_for_them(self):
        triggers = self.read('ci.yml').split('\non:\n', 1)[1].split('\npermissions:\n', 1)[0]
        self.assertEqual(re.findall(r'^  (\w+):', triggers, re.M), ['workflow_dispatch'])
        self.assertNotIn('ci.yml', self.read('release.yml'))

    def test_local_check_covers_every_ci_job_and_python_group(self):
        script = (ROOT / 'scripts/check.sh').read_text()
        groups = re.search(r'^all=\((.*)\)$', script, re.M).group(1).split()
        jobs = re.findall(r'^  (\w+):$', self.read('ci.yml').split('\njobs:\n', 1)[1], re.M)
        self.assertEqual(set(jobs) - {'python'} - set(groups), set())
        self.assertEqual(set(self.python_groups().groups()) - set(groups), set())

    def python_groups(self):
        spec = importlib.util.spec_from_file_location('python_tests', ROOT / 'scripts/ci/python-tests.py')
        module = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(module)
        return module

    def test_rust_ci_uses_shared_cache_without_other_refs_export(self):
        text = self.read('ci.yml').split('\n  rust:\n', 1)[1].split('\n  lint:\n', 1)[0]
        self.assertEqual(text.count('docker/build-push-action@'), 1)
        self.assertIn('ref: ${{ inputs.ref || github.sha }}', text)
        self.assertIn('cache-from: type=gha,scope=rust-deps', text)
        self.assertIn("inputs.ref == '' &&", text)
        self.assertEqual(text.count('cargo test --locked'), 1)
        self.assertNotIn('podman run', text)

    def test_realtime_ci_covers_both_feature_sets(self):
        text = self.read('ci.yml').split('\n  realtime:\n', 1)[1].split('\n  rust:\n', 1)[0]
        self.assertIn('ref: ${{ inputs.ref || github.sha }}', text)
        self.assertIn('cache-from: type=gha,scope=realtime-deps', text)
        self.assertIn("inputs.ref == '' &&", text)
        self.assertIn('-v "$PWD":/repo:ro', text)
        for command in ('cargo fmt --check', 'cargo test --locked', 'cargo clippy --locked --all-targets'):
            self.assertIn(command, text)
        self.assertEqual(text.count('--features speech-core/transcribe-cpp'), 2)

    def test_native_compiler_caches_are_isolated_by_distro_and_dependencies(self):
        for workflow in ('release.yml', 'native-packages.yml'):
            text = self.read(workflow)
            self.assertIn('native-ccache-v1-${{ matrix.distro }}-${{ runner.arch }}-', text)
            self.assertIn("'rust-local-stt/Cargo.lock', 'rust-local-stt/vendor/**'", text)
            self.assertIn('KWISPR_NATIVE_CCACHE_DIR: ${{ runner.temp }}/native-ccache', text)
        self.assertIn('inputs.commit == github.sha', self.read('native-packages.yml'))

    def test_ci_runs_every_python_group(self):
        text = self.read('ci.yml')
        module = self.python_groups()
        groups = module.groups()
        for name in groups:
            self.assertRegex(text, rf'\b{name}\b')
        covered = [path for paths in groups.values() for path in paths]
        self.assertEqual(len(covered), len(set(covered)), 'groups must be disjoint')
        self.assertEqual(set(covered), set(module.all_modules()))
        self.assertIn('tests/test_release_workflow.py', covered)


class LivePackagingTests(unittest.TestCase):
    def test_arch_package_pins_the_same_onnx_runtime_as_the_source_install(self):
        setup = (ROOT / 'realtime/scripts/live-lib.sh').read_text()
        package = (ROOT / 'packaging/arch/PKGBUILD.in').read_text()
        for pattern in (r'onnxruntime-linux-x64-[0-9.]+[0-9]', r'\b[0-9a-f]{64}\b'):
            pinned = re.findall(pattern, setup)
            self.assertIn(re.findall(pattern, package)[-1], pinned)


if __name__ == '__main__':
    unittest.main()
