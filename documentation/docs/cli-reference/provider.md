---
title: provider
---

Manage provider packages installed on this host. See [Local provider setup](../coding-agents/sandbox-backends/local.md) for host runtime and runner setup.

For standalone use without a Cloud account, see the [local server reference](server.md). Stop the local server before installing or uninstalling providers.

## list

List locally installed providers:

```sh
magic provider list
magic provider list --format json
```

| Flag                | Required | Description                                            |
| ------------------- | -------- | ------------------------------------------------------ |
| `--format <FORMAT>` | No       | Output format: `human` or `json`. Defaults to `human`. |

## install

Install the latest provider package for your operating system and architecture from the MagicMtn Registry:

```sh
magic provider install apple-container
```

To install a package from disk, use `--file` instead of a provider name:

```sh
magic provider install --file ./provider.tar.gz
```

| Flag               | Required | Description                                                        |
| ------------------ | -------- | ------------------------------------------------------------------ |
| `--file <PACKAGE>` | No       | Local package to install. Cannot be combined with a provider name. |

Installation verifies and stores the package locally, including any bundled private runtime and dependencies. Runtime checks must pass before the release becomes active. With the local server running, use `magic images prepare canonical --provider apple-container` to prepare Canonical for Apple Container. Install the host virtualization runtime separately. Listing and installing packages do not require sign-in.

## Use an internal registry

Set `MAGICMTN_PROVIDER_REGISTRY_URL` to the HTTPS directory containing your organization’s `index.json`. The CLI fetches both the index and packages from that location. If a package is missing, installation stops. Unset the variable to use the public Registry again.

```sh
export MAGICMTN_PROVIDER_REGISTRY_URL=https://packages.example.com/magicmtn
magic provider install acme
```

Only use a registry you trust. Its index supplies the checksums for executable packages. For a private certificate authority, set `MAGICMTN_PROVIDER_REGISTRY_CA_FILE` to the path of its PEM certificate. Keep credentials out of the URL.

### Publish an internal registry

From the MagicMtn source directory, create a file named `catalog.json` listing the providers and builds you approve. Each provider needs one archive per platform, all at the same version.

```json
{
  "schema_version": 1,
  "providers": [
    {
      "name": "acme",
      "description": "Run computers on our internal compute cluster.",
      "platforms": ["linux-x86_64"]
    }
  ]
}
```

Build a new directory with the index and verified packages.

```sh
python3 scripts/publish-provider-registry.py --catalog catalog.json --output-dir internal-registry ./acme-linux-x86_64.tar.gz
```

Serve the contents of `internal-registry` over HTTPS, preserving the `providers/` paths. Upload packages before replacing `index.json` so every listed package is available when clients fetch the index.

## configure

With the local server running, configure the installed provider using its credential JSON:

```sh
magic provider configure modal --secret-file ./modal-credentials.json
magic provider configure modal --secret-file ./modal-credentials.json --option app=my-workspaces
```

The provider validates the credentials and creates or selects the account resources it needs. Modal defaults to an app named `magicmtn` and saves its immutable app ID. Repeat the command to rotate credentials for the same account. Use `--option KEY=VALUE` for provider-specific setup options; repeat the flag for multiple options. `--secret-string JSON` is an alternative to `--secret-file PATH`. See the [provider credential broker](../open-source/security.md#provider-credential-broker) for how MagicMtn protects and supplies saved credentials.

## verify

Check the saved connection without creating resources:

```sh
magic provider verify modal
```

## uninstall

Remove all locally installed versions of a provider:

```sh
magic provider uninstall apple-container
```

Terminate the provider’s local computers and stop its runner first. If the host has registered local connections, the command checks whether any computers still use the provider before removing it.
