import hashlib
import importlib.util
import io
import json
from pathlib import Path
import tarfile
import tempfile
import unittest
from unittest import mock

ROOT = Path(__file__).resolve().parents[1]


def module(name):
    spec = importlib.util.spec_from_file_location(name, ROOT / 'scripts' / (name + '.py'))
    value = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(value)
    return value


publisher = module('publish-canonical-image')
builder = module('build-canonical-image')


class CanonicalReleaseTests(unittest.TestCase):
    def archive(self, root, architecture='arm64', corrupt=False, variant='canonical'):
        blobs = {}

        def descriptor(value):
            data = json.dumps(value).encode()
            digest = hashlib.sha256(data).hexdigest()
            blobs['blobs/sha256/' + digest] = data
            return {'digest': 'sha256:' + digest, 'size': len(data)}

        configuration = descriptor({
            'os': 'linux', 'architecture': architecture,
            'config': {'Labels': {'org.opencontainers.image.title': builder.TITLES[variant]}},
        })
        manifest = descriptor({'config': configuration, 'layers': []})
        archive = root / (variant + '-' + architecture + '.oci.tar')
        index = json.dumps({'manifests': [manifest]}).encode()
        if corrupt:
            blobs['blobs/sha256/' + manifest['digest'].split(':')[1]] += b' '
        with tarfile.open(archive, 'w') as output:
            for name, data in {'index.json': index, **blobs}.items():
                member = tarfile.TarInfo(name)
                member.size = len(data)
                output.addfile(member, io.BytesIO(data))
        metadata = dict(platform='linux/' + architecture, digest=manifest['digest'],
                        tag=f'localhost/{variant}:test-{architecture}', variant=variant,
                        build_sources=builder.build_sources(ROOT, variant),
                        archive='/build-machine/' + archive.name,
                        runtime_sources=builder.runtime_sources(ROOT),
                        emulated_smoke_skips=[])
        path = archive.with_suffix('.json')
        path.write_text(json.dumps(metadata))
        return path

    def release(self, root):
        return [self.archive(root, architecture, variant=variant)
                for variant in builder.VARIANTS for architecture in ['arm64', 'amd64']]

    def test_archive_requires_verified_blobs_native_smoke_and_matching_sources(self):
        with tempfile.TemporaryDirectory() as directory:
            path = self.archive(Path(directory))
            publisher.inspect_archive(path)
            original = json.loads(path.read_text())
            for changed in [dict(emulated_smoke_skips=['fd']),
                            dict(build_sources={}), dict(runtime_sources={}), dict(digest='sha256:' + '0' * 64),
                            dict(variant='canonical-claude',
                                 build_sources=builder.build_sources(ROOT, 'canonical-claude')),
                            dict(platform='linux/amd64')]:
                path.write_text(json.dumps({**original, **changed}))
                with self.assertRaises(ValueError):
                    publisher.inspect_archive(path)
            path = self.archive(Path(directory), corrupt=True)
            with self.assertRaises(ValueError):
                publisher.inspect_archive(path)

    def test_release_verifies_committed_pins_without_modifying_source(self):
        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory) / 'lock.json'
            value = {'repository': publisher.REPOSITORY, 'manifests': {
                'linux/arm64': 'sha256:' + '1' * 64, 'linux/amd64': 'sha256:' + '2' * 64}}
            path.write_text(json.dumps(value))
            original = path.read_bytes()
            with mock.patch.object(publisher, 'anonymous_manifest') as verify:
                publisher.verify_lock(path)
                self.assertEqual(verify.call_count, 2)
            self.assertEqual(path.read_bytes(), original)
            value['manifests']['linux/arm64'] = 'latest'
            path.write_text(json.dumps(value))
            with mock.patch.object(publisher, 'anonymous_manifest') as verify:
                with self.assertRaises(ValueError):
                    publisher.verify_lock(path)
                verify.assert_not_called()

    def test_incomplete_or_duplicated_builds_never_push(self):
        with tempfile.TemporaryDirectory() as directory, mock.patch.object(publisher, 'run') as run:
            root = Path(directory)
            paths = self.release(root)
            for invalid in [paths[:-1], paths[:-1] + [paths[0]], paths + [paths[0]]]:
                with self.assertRaisesRegex(ValueError, 'per Canonical variant'):
                    publisher.publish(invalid, 'release-test', root / 'lock.json')
            run.assert_not_called()

    def registry(self, paths):
        # Simulate the registry serving each pushed multi-platform index.
        registry = {}
        for name in builder.VARIANTS:
            index = {'manifests': []}
            for path in paths:
                metadata, _ = publisher.inspect_archive(path)
                if metadata['variant'] != name:
                    continue
                digest = metadata['digest']
                registry[digest] = {'config': {'digest': metadata['config_digest']}}
                index['manifests'].append({
                    'platform': {'os': 'linux', 'architecture': metadata['platform'].split('/')[1]},
                    'digest': digest,
                })
            tag = 'release-test' + name.removeprefix('canonical')
            registry[tag] = index
        return registry

    @staticmethod
    def push(*args):
        if '--digestfile' in args:
            Path(args[args.index('--digestfile') + 1]).write_text(args[-1].split(':')[-1])

    def test_failed_public_verification_preserves_previous_lock(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            paths = self.release(root)
            registry = self.registry(paths)
            output = root / 'lock.json'
            output.write_text('previous release\n')
            last = registry['release-test-codex-claude']['manifests'][-1]
            registry[last['digest']]['config']['digest'] = 'sha256:' + '0' * 64

            with mock.patch.object(publisher, 'run', side_effect=self.push), \
                 mock.patch.object(publisher, 'anonymous_manifest', side_effect=registry.__getitem__):
                with self.assertRaisesRegex(ValueError, 'published configuration differs'):
                    publisher.publish(paths, 'release-test', output)
                last['platform']['architecture'] = 'wrong'
                with self.assertRaisesRegex(ValueError, 'incorrect platforms'):
                    publisher.publish(paths, 'release-test', output)
            self.assertEqual(output.read_text(), 'previous release\n')

    def test_success_records_every_variant_after_public_verification(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            paths = self.release(root)
            registry = self.registry(paths)
            output = root / 'lock.json'
            with mock.patch.object(publisher, 'run', side_effect=self.push) as commands, \
                 mock.patch.object(publisher, 'anonymous_manifest', side_effect=registry.__getitem__) as verify:
                publisher.publish(paths, 'release-test', output)
                self.assertEqual(verify.call_count, 9)
                sources = [call.args[-1] for call in commands.call_args_list
                           if call.args[:3] == ('podman', 'manifest', 'add')]
                self.assertEqual(sources, [
                    'containers-storage:' + publisher.inspect_archive(path)[0]['config_digest'].removeprefix('sha256:')
                    for path in paths
                ])
                tags = [call.args[-1] for call in commands.call_args_list if 'push' in call.args]
                self.assertEqual(tags, [f'docker://{publisher.REPOSITORY}:release-test{suffix}'
                                        for suffix in ('', '-claude', '-codex-claude')])
                verify.reset_mock()
                publisher.verify_lock(output)
                self.assertEqual(verify.call_count, 6)
            result = json.loads(output.read_text())
            self.assertEqual(result['repository'], publisher.REPOSITORY)
            self.assertEqual(set(result['manifests']), publisher.PLATFORMS)
            self.assertEqual(set(result['variants']), {'canonical-claude', 'canonical-codex-claude'})
            for manifests in result['variants'].values():
                self.assertEqual(set(manifests), publisher.PLATFORMS)
            del result['variants']['canonical-claude']
            output.write_text(json.dumps(result))
            with self.assertRaisesRegex(ValueError, 'incomplete Canonical variants'):
                publisher.verify_lock(output)


if __name__ == '__main__':
    unittest.main()
