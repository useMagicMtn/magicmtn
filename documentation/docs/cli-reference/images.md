---
title: images
---

List images available on the [selected server](../cli-reference.md#select-a-server). For a shared workspace, sign in from your workstation to list images and use the host to prepare them.

## list

```sh
magic images list
```

With MagicMtn Cloud selected, sign in with `magic login` first. The command lists enabled Cloud images with their IDs, names, default selection, and descriptions. MagicMtn Canonical follows the current Cloud release; previous releases retained for rollback do not appear as selectable images.

## List local images

```sh
magic --local images list
```

Use `--local` to list registered images and their preparation status for each provider. This works without starting the server or signing in. After `magic server start` selects your deployment, `magic images list` uses that catalog automatically. Use `--format json` for machine-readable output.

Choose the image with the agents you need. All three include the same development tools and MagicMtn runtime.

| Image                    | Included agents        |
| ------------------------ | ---------------------- |
| `canonical` (default)    | Pi                     |
| `canonical-claude`       | Pi, Claude Code        |
| `canonical-codex-claude` | Pi, Codex, Claude Code |

## Prepare an image

With the local server running and the provider configured:

```sh
magic images prepare canonical --provider modal
```

Preparation imports or pulls the image for the provider's platform, validates the MagicMtn runtime and Pi, and saves the prepared artifact locally. Repeated calls reuse the saved preparation. Create a computer with `magic computer new --image canonical --provider modal`.

## Add a custom image

```sh
magic images add my-dev --from ghcr.io/my-org/dev:1.0
magic images prepare my-dev --provider modal
magic computer new --image my-dev --provider modal
```

Registration resolves the source tag to immutable platform digests. Use a new name for another version. Custom images must be readable from their registry and include Python, Pi, the MagicMtn runtime, and a writable `/computer` for user 10001. Preparation validates the image without modifying it or Canonical. Pi's `/magic new` picker offers prepared image and provider combinations. See the [computer command reference](computer.md) for execution options.
