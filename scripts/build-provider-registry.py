#!/usr/bin/env python3
"""Build only the authority-curated Registry adapters; never publish source code."""
import hashlib
import gzip
import io
import json
from pathlib import Path
import shutil
import subprocess
import tarfile
import tempfile
import tomllib

ROOT = Path(__file__).resolve().parents[1]
SOURCES = ROOT.parent
OUT = ROOT / 'dist/registry/packages'


def provider_source(name):
    return SOURCES / f'provider-{name}'


def package(name, version, os_name, arch, executable, license_path, protocol_version=1):
    runtime = None
    runtime_builder = provider_source(name) / 'scripts/build-runtime.py'
    if runtime_builder.exists():
        runtime_output = ROOT / 'dist/registry/runtimes' / f'{name}-{version}-{os_name}-{arch}'
        subprocess.run(['python3', str(runtime_builder), '--platform', f'{os_name}-{arch}', '--output', str(runtime_output)], check=True)
        runtime = (json.loads((runtime_output / 'runtime.json').read_text()), (runtime_output / 'runtime.tar.gz').read_bytes())
    payload = executable.read_bytes()
    manifest = dict(name=name, version=version, protocol_version=protocol_version, os=os_name, arch=arch,
                    sha256=hashlib.sha256(payload).hexdigest())
    if runtime is not None:
        manifest["runtime"] = runtime[0]
    OUT.mkdir(parents=True, exist_ok=True)
    target = OUT / f'{name}-{version}-{os_name}-{arch}.tar.gz'
    with target.open('wb') as raw, gzip.GzipFile(filename='', mode='wb', fileobj=raw, mtime=0) as compressed, tarfile.open(fileobj=compressed, mode='w', format=tarfile.USTAR_FORMAT) as archive:
        entries = [('package.json', json.dumps(manifest).encode(), 0o644),
                                     ('provider', payload, 0o755), ('LICENSE', license_path.read_bytes(), 0o644)]
        if runtime is not None:
            entries.append(('runtime.tar.gz', runtime[1], 0o644))
        for filename, data, mode in entries:
            info = tarfile.TarInfo(filename)
            info.size, info.mode = len(data), mode
            archive.addfile(info, io.BytesIO(data))
    return target


def stage_provider(provider, context):
    """Keep developer Cargo overrides out of both native and Linux release builds."""
    source = context / 'provider'
    source.mkdir()
    for filename in ['Cargo.toml', 'Cargo.lock', 'LICENSE']:
        shutil.copy2(provider / filename, source / filename)
    shutil.copytree(provider / 'src', source / 'src')

    # Older providers lock the SDK as path dependencies, which have no source field.
    packages = tomllib.loads((source / 'Cargo.lock').read_text())['package']
    sdk_crates = {'magicmtn-sdk', 'magicmtn-provider-framework'}
    local = {p['name'] for p in packages if p['name'] in sdk_crates and 'source' not in p}
    if local:
        patches = ['[patch.crates-io]']
        for crate in sorted(local):
            shutil.copytree(SOURCES / 'provider-sdk/rust' / crate, context / 'sdk' / crate)
            patches.append(f'{crate} = {{ path = "../sdk/{crate}" }}')
        (source / '.cargo').mkdir()
        (source / '.cargo/config.toml').write_text('\n'.join(patches) + '\n')
    return source


def build_linux(name, arches):
    provider = provider_source(name)
    metadata = tomllib.loads((provider / 'Cargo.toml').read_text())['package']
    version = metadata['version']
    executable = metadata['name']
    protocol = metadata.get('metadata', {}).get('magicmtn', {}).get('protocol-version', 1)
    with tempfile.TemporaryDirectory(prefix='magic-registry-build-') as temporary:
        context = Path(temporary)
        stage_provider(provider, context)
        targets = [f'{arch}-unknown-linux-musl' for arch in arches]
        target_options = ' '.join(f'--target {target}' for target in targets)
        exports = '\n'.join(
            f'COPY --from=builder /build/provider/target/{arch}-unknown-linux-musl/release/{executable} /{name}-{arch}'
            for arch in arches)
        (context / 'Containerfile').write_text(f'''FROM docker.io/library/rust:1.100.0-bookworm@sha256:ade39a710ef85f3506cffcfec3e8a24ba090badef1dff2fb798f71d878833fea AS builder
RUN apt-get update && apt-get install -y --no-install-recommends python3-venv && rm -rf /var/lib/apt/lists/*
RUN python3 -m venv /opt/cross && /opt/cross/bin/pip install --no-cache-dir cargo-zigbuild==0.23.4 ziglang==0.14.1
ENV PATH=/opt/cross/bin:$PATH
RUN rustup target add {' '.join(targets)}
COPY . /build/
WORKDIR /build/provider
RUN cargo zigbuild --locked --release {target_options}
FROM scratch
{exports}
''')
        subprocess.run(['podman', 'build', '--platform', 'linux/arm64', '--layers', '-t', 'localhost/magicmtn-registry-build', str(context)], check=True)
        container = subprocess.check_output(['podman', 'create', 'localhost/magicmtn-registry-build', f'/{name}-{arches[0]}'], text=True).strip()
        try:
            for arch in arches:
                binary = context / f'{name}-{arch}'
                subprocess.run(['podman', 'cp', f'{container}:/{name}-{arch}', str(binary)], check=True)
                package(name, version, 'linux', arch, binary, provider / 'LICENSE', protocol)
        finally:
            subprocess.run(['podman', 'rm', container], check=True)


def main():
    toolchain = tomllib.loads((ROOT / 'rust-toolchain.toml').read_text())['toolchain']['channel']
    cargo_build = ['cargo', f'+{toolchain}', 'build', '--release', '--locked']
    for name in ['aws', 'apple-container', 'baseten', 'capsulate', 'createos', 'e2b', 'exa', 'gcp',
                 'microsoft-mxc', 'modal', 'ollama']:
        provider = provider_source(name)
        metadata = tomllib.loads((provider / 'Cargo.toml').read_text())['package']
        version = metadata['version']
        executable = metadata['name']
        protocol = metadata.get('metadata', {}).get('magicmtn', {}).get('protocol-version', 1)
        with tempfile.TemporaryDirectory(prefix='magic-registry-build-') as temporary:
            source = stage_provider(provider, Path(temporary))
            subprocess.run(cargo_build, cwd=source, check=True)
            package(name, version, 'macos', 'aarch64', source / 'target/release' / executable,
                    source / 'LICENSE', protocol)
        if name in ('aws', 'baseten', 'capsulate', 'createos', 'e2b', 'exa', 'gcp', 'modal'):
            build_linux(name, ['x86_64', 'aarch64'])
    build_linux('firecracker', ['x86_64', 'aarch64'])
    print(OUT)


if __name__ == '__main__':
    main()
