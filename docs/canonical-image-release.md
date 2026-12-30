# Release MagicMtn Canonical

Build the three images from `images/canonical/Containerfile` and publish them in the same public OCI repository, `ghcr.io/usemagicmtn/canonical`. Canonical includes Pi and the [MagicMtn sandbox runtime](../runtime/README.md). Each subsequent image adds one CLI to the previous image.

| Build target and local name | Added agent | Multi-platform tag             |
| --------------------------- | ----------- | ------------------------------ |
| `canonical`                 | Pi          | `release-VERSION`              |
| `canonical-claude`          | Claude Code | `release-VERSION-claude`       |
| `canonical-codex-claude`    | Codex       | `release-VERSION-codex-claude` |

## Release with the CLI

Run **Publish Canonical image** on `main`. The workflow builds and smoke-tests each image on native Linux ARM64 and AMD64 runners, publishes the images to GHCR, verifies anonymous access and produces a `canonical-image-lock` artifact. Commit its `canonical-image.json` as `core/data/canonical-image.json`.

Run **Publish CLI binaries** on `main`. The workflow verifies anonymous access to every committed image digest before building. Every CLI binary embeds the same lock. The `manifests` field pins the default Canonical image by platform. The `variants` field pins both additional images by name and platform.

Use `magic --local images prepare canonical-claude --provider PROVIDER` to prepare the Claude image for the platform supported by that provider. Apple Container uses the host architecture. Modal uses AMD64. Omitting the image at creation selects `canonical` by default. Replaying an existing creation intent retains its saved digest.

## GHCR access

The workflow uses its repository's `GITHUB_TOKEN` with `packages: write`. Set the `canonical` container package under the UseMagicMtn organization to **Public** in GitHub's package settings. Publication verifies access without publisher credentials before emitting the lock.

Release tags contain the source commit, workflow run ID and attempt. Each multi-platform tag points to both native builds. CLI binaries launch the pinned platform manifests directly.

## Publish from a release machine

Authenticate Podman to GHCR with a publisher credential that has `write:packages`. Run the following commands on each native host. Use `arch=arm64` on ARM64 and `arch=amd64` on AMD64.

```sh
arch=arm64
for variant in canonical canonical-claude canonical-codex-claude; do
  python3 scripts/build-canonical-image.py \
    --variant "$variant" --platform "linux/$arch" \
    --tag "localhost/magicmtn/$variant:release-$arch" \
    --output dist/canonical || exit 1
done
```

Collect the six OCI archives and their metadata files in `dist/canonical`. Replace `VERSION` with a unique release identifier.

```sh
python3 scripts/publish-canonical-image.py \
  dist/canonical/canonical-*.oci.json \
  --tag release-VERSION
```

The publisher validates every archive and its source hashes before uploading. It writes the lock atomically after all six platform manifests and three indexes pass anonymous verification. Commit the resulting lock to select the release for CLI builds.

## Custom images and providers

Register and prepare custom images through the local catalog:

```sh
magic --local images add my-dev --from ghcr.io/my-org/dev:1.0
magic --local images prepare my-dev --provider modal
magic --local computer new --image my-dev --provider modal
```

The source tag is resolved once to immutable platform manifests. Preparation imports and validates the selected platform on the provider, saves its artifact ID locally, and reuses it on repeated calls. Prepared records are scoped to the connection, configuration generation, provider binary, platform, and digest. The local server refreshes bundled images at startup. Existing sandbox records keep their launch image and provider configuration.

Custom images provide Python, Pi, `/bin/sh`, an executable `/usr/local/bin/magicmtn-sandbox-agent`, and a `sandbox` user with UID and GID 10001 that can write to `/computer`. Build your image independently using [runtime/install.sh](../runtime/install.sh); editing or extending Canonical is optional. A preparation failure leaves the image unavailable for named-image launches.

`magic --local images list` shows the registered image catalog and preparation status per provider. `magic images list` shows enabled images in your Cloud workspace. Legacy providers that use preconfigured VM root filesystems or snapshots continue to accept explicit image references through their existing launch interface.

## Review bundled software

Record the licenses and notices for the tools in the image before distribution. The image includes the MagicMtn license at `/usr/share/licenses/magicmtn/LICENSE`. Review the terms for preinstalled third-party agents and keep their authentication flows intact. [Claude Code preinstallation terms](https://code.claude.com/docs/en/legal-and-compliance#can-customers-offer-claude-code-in-their-products)
