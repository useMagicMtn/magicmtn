#!/usr/bin/env python3
"""Publish smoke-tested Canonical OCI archives and emit a CLI image lock."""
import argparse
import hashlib
import importlib.util
import json
from pathlib import Path
import re
import subprocess
import tarfile
import tempfile
import urllib.error
import urllib.parse
import urllib.request
import uuid

ROOT = Path(__file__).resolve().parents[1]
REPOSITORY = "ghcr.io/usemagicmtn/canonical"
LOCK = ROOT / "core/data/canonical-image.json"


spec = importlib.util.spec_from_file_location("canonical_builder", ROOT / "scripts/build-canonical-image.py")
builder = importlib.util.module_from_spec(spec)
spec.loader.exec_module(builder)
PLATFORMS = {"linux/amd64", "linux/arm64"}


def run(*args):
    subprocess.run(list(map(str, args)), check=True)


def inspect_archive(metadata_path):
    metadata = json.loads(metadata_path.read_text())
    archive = metadata_path.parent / Path(metadata["archive"]).name
    platform = metadata["platform"]
    if platform not in ("linux/amd64", "linux/arm64") or metadata["emulated_smoke_skips"]:
        raise ValueError("Canonical releases require native smoke tests on both architectures")
    # Check that the image was tested against these exact runtime/build sources.
    variant = metadata.get("variant")
    if variant not in builder.VARIANTS:
        raise ValueError("unknown Canonical image variant")
    expected = builder.runtime_sources(ROOT)
    if metadata["runtime_sources"] != expected:
        raise ValueError("runtime sources differ from the smoke-tested image")
    if metadata.get("build_sources") != builder.build_sources(ROOT, variant):
        raise ValueError("image build sources differ from the smoke-tested image")
    with tarfile.open(archive) as layout:
        index = json.load(layout.extractfile("index.json"))
        if len(index["manifests"]) != 1 or index["manifests"][0]["digest"] != metadata["digest"]:
            raise ValueError("archive manifest differs from smoke-test metadata")
        descriptor = index["manifests"][0]
        def blob(descriptor):
            algorithm, checksum = descriptor["digest"].split(":", 1)
            if algorithm != "sha256" or not re.fullmatch(r"[0-9a-f]{64}", checksum):
                raise ValueError("invalid OCI descriptor digest")
            member = layout.getmember("blobs/sha256/" + checksum)
            if not member.isfile() or member.size != descriptor["size"]:
                raise ValueError("OCI descriptor size differs")
            return layout.extractfile(member)
        manifest = json.load(blob(descriptor))
        configuration = json.load(blob(manifest["config"]))
        if configuration["os"] + "/" + configuration["architecture"] != platform:
            raise ValueError("archive platform differs from native smoke-test metadata")
        if configuration["config"]["Labels"]["org.opencontainers.image.title"] != builder.TITLES[variant]:
            raise ValueError("archive variant differs from native smoke-test metadata")
        for layer in manifest["layers"]:
            blob(layer).close()
        for member in layout.getmembers():
            if member.isfile() and member.name.startswith("blobs/sha256/"):
                checksum = hashlib.sha256()
                stream = layout.extractfile(member)
                for chunk in iter(lambda: stream.read(1024 * 1024), b""):
                    checksum.update(chunk)
                if checksum.hexdigest() != member.name.rsplit("/", 1)[-1]:
                    raise ValueError("OCI blob checksum mismatch")
    return {**metadata, "config_digest": manifest["config"]["digest"]}, archive


def anonymous_manifest(digest):
    """Verify that a new installation can retrieve the immutable public image."""
    if not re.fullmatch(r"sha256:[0-9a-f]{64}", digest):
        raise ValueError("invalid published digest")
    scope = "repository:usemagicmtn/canonical:pull"
    query = urllib.parse.urlencode({"service": "ghcr.io", "scope": scope})
    try:
        with urllib.request.urlopen("https://ghcr.io/token?" + query, timeout=30) as response:
            token = json.load(response)["token"]
        request = urllib.request.Request(
            "https://ghcr.io/v2/usemagicmtn/canonical/manifests/" + digest,
            headers={"Authorization": "Bearer " + token,
                     "Accept": "application/vnd.oci.image.manifest.v1+json, application/vnd.oci.image.index.v1+json"})
        with urllib.request.urlopen(request, timeout=30) as response:
            manifest = response.read(4 * 1024 * 1024)
    except urllib.error.HTTPError as error:
        raise RuntimeError("Set the GHCR canonical package visibility to Public, then retry publication") from error
    if "sha256:" + hashlib.sha256(manifest).hexdigest() != digest:
        raise ValueError("public registry manifest digest differs")
    return json.loads(manifest)


def verify_lock(path=LOCK):
    value = json.loads(path.read_text())
    # Existing releases have just the base entry. A new release always includes both variants.
    if (set(value) not in ({"repository", "manifests"}, {"repository", "manifests", "variants"})
            or value["repository"] != REPOSITORY):
        raise ValueError("invalid Canonical image lock")
    variants = value.get("variants", {})
    if "variants" in value and set(variants) != set(builder.VARIANTS) - {"canonical"}:
        raise ValueError("incomplete Canonical variants")
    releases = [value["manifests"], *variants.values()]
    if any(set(manifests) != PLATFORMS for manifests in releases):
        raise ValueError("incomplete Canonical platforms")
    digests = [digest for manifests in releases for digest in manifests.values()]
    if any(not isinstance(digest, str) or not re.fullmatch(r"sha256:[0-9a-f]{64}", digest) for digest in digests):
        raise ValueError("invalid Canonical image lock digest")
    if len(set(digests)) != len(digests):
        raise ValueError("Canonical images must have distinct digests")
    for digest in digests:
        anonymous_manifest(digest)
    print("Verified the committed Canonical images are publicly available.")


def publish_variant(images, tag):
    """Publish one tag and pin the two platform digests from the resulting OCI index."""
    name = "localhost/magicmtn-canonical-" + uuid.uuid4().hex
    with tempfile.TemporaryDirectory(prefix="magicmtn-canonical-") as temporary:
        run("podman", "manifest", "create", name)
        try:
            for metadata, archive in images:
                run("podman", "load", "--input", archive)
                # A bare tag can make Podman query a registry on localhost.
                image_id = metadata["config_digest"].removeprefix("sha256:")
                run("podman", "manifest", "add", name, "containers-storage:" + image_id)
            index_digest = Path(temporary) / "index.digest"
            run("podman", "manifest", "push", "--all", "--format", "oci", "--digestfile", index_digest,
                name, "docker://" + REPOSITORY + ":" + tag)
            index = anonymous_manifest(index_digest.read_text().strip())
        finally:
            run("podman", "manifest", "rm", name)

    manifests = {item["platform"]["os"] + "/" + item["platform"]["architecture"]: item["digest"]
                 for item in index["manifests"]}
    if len(index["manifests"]) != len(PLATFORMS) or set(manifests) != PLATFORMS:
        raise ValueError("published index has incorrect platforms")
    for metadata, _ in images:
        # Registry compression may change layer digests, but the config pins
        # every uncompressed layer and every runtime setting.
        manifest = anonymous_manifest(manifests[metadata["platform"]])
        if manifest["config"]["digest"] != metadata["config_digest"]:
            raise ValueError("published configuration differs from smoke-tested image")
    return manifests


def publish(metadata_paths, tag, output):
    # Validate every artifact before uploading any of them.
    images = [inspect_archive(path) for path in metadata_paths]
    expected = {(name, platform) for name in builder.VARIANTS for platform in PLATFORMS}
    actual = {(m["variant"], m["platform"]) for m, _ in images}
    if len(images) != len(expected) or actual != expected:
        raise ValueError("provide one native archive per Canonical variant and platform")
    releases = {}
    for variant in builder.VARIANTS:
        group = [(m, archive) for m, archive in images if m["variant"] == variant]
        releases[variant] = publish_variant(group, tag + variant.removeprefix("canonical"))
    lock = {"repository": REPOSITORY, "manifests": releases.pop("canonical"), "variants": releases}
    output.parent.mkdir(parents=True, exist_ok=True)
    # The completed lock is the release commit point. Existing locks survive failures.
    with tempfile.NamedTemporaryFile(mode="w", dir=output.parent, delete=False) as handle:
        json.dump(lock, handle, indent=2)
        handle.write("\n")
        candidate = Path(handle.name)
    candidate.replace(output)
    print("Published MagicMtn Canonical; image lock:", output)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("metadata", nargs="*", type=Path)
    parser.add_argument("--tag")
    parser.add_argument("--verify-lock", action="store_true")
    parser.add_argument("--output", type=Path, default=LOCK)
    args = parser.parse_args()
    if args.verify_lock:
        if args.metadata or args.tag:
            parser.error("--verify-lock cannot be combined with publication arguments")
        verify_lock()
        return
    if not args.metadata or not args.tag:
        parser.error("publication requires metadata and --tag")
    if not re.fullmatch(r"[A-Za-z0-9_][A-Za-z0-9_.-]{0,100}", args.tag):
        parser.error("invalid release tag")
    publish(args.metadata, args.tag, args.output)


if __name__ == "__main__":
    main()
