import importlib.util
import io
import json
from pathlib import Path
import tempfile
import tomllib
import unittest
from unittest.mock import patch

spec = importlib.util.spec_from_file_location('builder', Path(__file__).with_name('build-provider-registry.py'))
builder = importlib.util.module_from_spec(spec)
spec.loader.exec_module(builder)


class ProviderSourceTests(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.root = Path(temp.name)
        self.provider = self.root / 'provider-example'
        (self.provider / 'src').mkdir(parents=True)
        (self.provider / 'src/main.rs').write_text('fn main() {}')
        (self.provider / 'Cargo.toml').write_text('[package]\nname = "example"\nversion = "0.1.0"\n')
        (self.provider / 'LICENSE').touch()
        (self.provider / '.cargo').mkdir()
        (self.provider / '.cargo/config.toml').write_text('developer override')
        self.context = self.root / 'build'
        self.context.mkdir()
        self.enterContext(patch.object(builder, 'SOURCES', self.root))

    def test_published_sdk_needs_no_checkout_or_patch(self):
        lock = ''.join(f'[[package]]\nname = "{name}"\nversion = "0.1.0"\n'
                       'source = "registry+https://github.com/rust-lang/crates.io-index"\n'
                       for name in ['magicmtn-sdk', 'magicmtn-provider-framework'])
        (self.provider / 'Cargo.lock').write_text(lock)
        source = builder.stage_provider(self.provider, self.context)
        self.assertEqual((source / 'Cargo.lock').read_text(), lock)
        self.assertFalse((source / '.cargo').exists())
        self.assertFalse((self.context / 'sdk').exists())

    def test_path_sdk_keeps_legacy_checkout_support(self):
        names = ['magicmtn-sdk', 'magicmtn-provider-framework']
        lock = ''.join(f'[[package]]\nname = "{name}"\nversion = "0.1.0"\n' for name in names)
        (self.provider / 'Cargo.lock').write_text(lock)
        for name in names:
            crate = self.root / 'provider-sdk/rust' / name
            crate.mkdir(parents=True)
            (crate / 'Cargo.toml').touch()
        source = builder.stage_provider(self.provider, self.context)
        config = tomllib.loads((source / '.cargo/config.toml').read_text())
        patches = config['patch']['crates-io']
        self.assertEqual(set(patches), set(names))
        for name in names:
            self.assertTrue((source / patches[name]['path'] / 'Cargo.toml').is_file())


class LinuxPackageTests(unittest.TestCase):
    def test_linux_builds_match_catalog_and_embed_runtime(self):
        catalog = json.loads((builder.ROOT / 'registry/providers.json').read_text())
        for provider in catalog['providers']:
            arches = [platform.removeprefix('linux-') for platform in provider['platforms']
                      if platform.startswith('linux-')]
            if not arches:
                continue
            name = provider['name']
            with self.subTest(provider=name):
                commands = []
                def run(command, **kwargs):
                    commands.append(command)
                    if command[1] == 'build':
                        context = Path(command[-1])
                        containerfile = (context / 'Containerfile').read_text()
                        runtime = {
                            'aws': ['aws_bridge.py', 'nitro_eks.py'],
                            'baseten': ['catalog.rs', 'inference.rs'],
                            'capsulate': ['api.rs', 'guest.rs'],
                            'createos': ['bootstrap.sh', 'runner.py'],
                            'e2b': ['e2b_bridge.py'],
                            'exa': ['search.rs'],
                            'gcp': ['sandbox/agent.py', 'sandbox/idle.py'],
                            'modal': ['modal_bridge.py'],
                        }.get(name, ['runtime.py'])
                        for filename in runtime:
                            self.assertTrue((context / 'provider/src' / filename).is_file())
                        self.assertEqual((context / 'provider/Cargo.lock').read_bytes(),
                                         (builder.provider_source(name) / 'Cargo.lock').read_bytes())
                        self.assertIn('RUN cargo zigbuild --locked', containerfile)
                        self.assertNotIn('COPY sdk ', containerfile)
                        self.assertEqual(containerfile.count('COPY --from=builder'), len(arches))
                        for arch in arches:
                            self.assertIn(f'--target {arch}-unknown-linux-musl', containerfile)
                            executable = 'magicmtn-provider-google' if name == 'gcp' else f'magicmtn-provider-{name}'
                            self.assertIn(f'/{executable} /{name}-{arch}', containerfile)
                    return None
                with patch.object(builder.subprocess, 'run', side_effect=run), \
                        patch.object(builder.subprocess, 'check_output', return_value='container-id\n') as create, \
                        patch.object(builder, 'package') as package:
                    builder.build_linux(name, arches)
                self.assertEqual([(call.args[0], call.args[2], call.args[3])
                                  for call in package.call_args_list],
                                 [(name, 'linux', arch) for arch in arches])
                self.assertEqual(create.call_args.args[0][-1], f'/{name}-{arches[0]}')
                self.assertEqual(commands[-1], ['podman', 'rm', 'container-id'])

    def test_release_builder_covers_every_catalog_platform(self):
        catalog = json.loads((builder.ROOT / 'registry/providers.json').read_text())
        with patch.object(builder.subprocess, 'run'), patch.object(builder, 'package') as package, \
                patch.object(builder, 'build_linux') as linux, patch('sys.stdout', new_callable=io.StringIO):
            builder.main()
        actual = {(call.args[0], f'{call.args[2]}-{call.args[3]}')
                  for call in package.call_args_list}
        actual.update((call.args[0], f'linux-{arch}')
                      for call in linux.call_args_list for arch in call.args[1])
        expected = {(provider['name'], platform)
                    for provider in catalog['providers'] for platform in provider['platforms']}
        self.assertEqual(actual, expected)


if __name__ == '__main__':
    unittest.main()
