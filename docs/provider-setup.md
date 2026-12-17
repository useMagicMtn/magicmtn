# Install and configure providers

Provider installation makes an executable runnable. Provider configuration establishes a connection to the user's account. Sandbox and inference operations use that saved connection.

## Package a runtime

A provider package contains `package.json`, `provider`, and `LICENSE`. Add `runtime.tar.gz` and an optional `runtime` declaration in `package.json` to include a private Python runtime and its dependencies:

```json
{
  "runtime": {
    "sha256": "SHA256_OF_RUNTIME_ARCHIVE",
    "environment": {
      "MAGICMTN_EXAMPLE_PYTHON": "python/bin/python3.13",
      "SSL_CERT_FILE": "python/lib/python3.13/site-packages/certifi/cacert.pem"
    },
    "check": {
      "executable": "python/bin/python3.13",
      "args": ["-I", "-c", "import example_sdk"]
    }
  }
}
```

The declaration is part of `magicmtn_provider_framework::host::Package`. Runtime paths are relative to the unpacked runtime directory. Supported environment entries are runtime selectors in your provider's `MAGICMTN_PROVIDER_` namespace and the certificate paths `SSL_CERT_FILE`, `REQUESTS_CA_BUNDLE`, and `GRPC_DEFAULT_SSL_ROOTS_FILE_PATH`. Connection settings cannot override the package's runtime environment.

Build one dependency closure for each package platform. Use regular files with relative paths; materialize symlinks when creating the archive. The installer verifies its checksum, extracts it into staging, runs the check with a clean environment and a 30-second deadline, and activates the provider only after discovery succeeds. It downloads no dependencies, modifies no global Python environment, and receives no provider credentials. Failed installation preserves the active release. Runtime archives are limited to 256 MiB compressed, 1 GiB expanded, and 50,000 regular files.

The Modal provider's `scripts/build-runtime.py` builds its closure with a pinned standalone Python and hash-locked binary dependencies. Registry and source-package builders include that closure in each package.

## Implement account setup

Implement `magicmtn_sdk::provider_setup::ProviderSetup` alongside the workload backend:

```rust
pub trait ProviderSetup {
    fn configure<'a>(
        &'a self,
        options: &'a BTreeMap<String, String>,
    ) -> BoxFuture<'a, ConfiguredConnection>;

    fn verify(&self) -> BoxFuture<'_, String>;
}
```

Attach explicit credentials before invoking either method. `configure` may idempotently create or select required account resources. It returns `ConfiguredConnection { account, configuration }`: a stable account or resource identity and nonsecret provider settings. Resolve omitted options from the saved configuration before applying defaults. Reconfiguration must preserve the saved identity; missing resources must not be silently replaced. Setup must not launch workload compute.

`verify` returns the same identity through a read-only check. Use the framework's `run_credentialed_with_setup` helper with a `SetupSpec`, an initializer returning the credentialed backend, and a workload dispatcher. The helper advertises setup options, routes `Operation::ProviderConfigure` to `configure`, and routes verification startup to `verify`. Credential-free discovery advertises setup without initializing the SDK or accessing an account. Other language hosts can implement the same RPC frames directly.

The host validates declared options, rejects credential fields and settings outside the provider's `MAGICMTN_PROVIDER_` namespace, and persists configuration separately from encrypted credentials. It preserves setup across restarts and provider upgrades. Changed settings advance the connection generation for future resources; existing resources retain their frozen bindings. Providers without setup support keep the credential-verification flow.

Providers that manage persistent resource receipts or generated credentials can declare a `state_directory` setup option. The local host supplies an absolute directory scoped to the installation and provider connection when the user omits that option. The provider creates private files there and returns the path in its own configuration namespace; SDK and other hosts supply an equivalent persistent directory. Preserve this directory across process restarts and provider upgrades. Generated credentials belong in private credential files, and setup responses contain their locations rather than their contents.

## Use a configured connection

```sh
magic provider install modal
magic server start
```

In another terminal, configure an account and prepare an image:

```sh
magic provider configure modal --secret-file ./credentials.json --option app=my-workspaces
magic provider verify modal
magic images prepare canonical --provider modal
```

Configuration creates or selects the Modal app and stores its immutable ID. Verification reports missing or inaccessible apps without creating replacements. Image preparation imports and validates the image in that app. Ordinary sandbox operations reuse the saved configuration and prepared image; they never install dependencies or invoke provider setup.


## Discover available models

An inference provider declares `inference_model_discovery: true` in its capabilities and implements `InferenceBackend::list_models`. The `inference_models_list` runtime operation returns `DiscoveredModel` entries containing an `InferenceModel` and `deployment_required`. Return selectable chat models with tool support, their context and output budgets, and whether selection needs a serving deployment. Package inspection remains independent of credentials and backend connectivity.

MagicMtn caches each connection's result in memory and on disk. Provider version, configuration, and connection-generation changes invalidate that snapshot. Account configuration and explicit refresh also update it. Provider removal removes its offerings from future selections; existing sessions retain their frozen bindings. An unsuccessful refresh preserves the last successful snapshot.

After changing the backend's models outside MagicMtn, refresh the local catalog:

```sh
magic --local pi catalog --refresh
```

For a PostgreSQL installation, refresh a configured connection with `POST /v1/provider-connections/<CONNECTION_UUID>/models/refresh`. Discovered registrations keep their identities and user settings. Catalog availability is stored separately from an administrator's enabled/disabled setting, and manually registered models retain their own lifecycle.

Mutable SDK registries persist snapshots beneath their provider directory in `.model-catalogs`. Hosts using immutable deployment catalogs can supply a writable directory with `Registry::with_model_catalog_directory` or `MAGICMTN_MODEL_CATALOG_DIRECTORY`.

## Workload secret bindings

A provider can declare the `secret_bindings` setup option and return an operator-configured JSON map in `MAGICMTN_<PROVIDER>_SECRET_BINDINGS`. Use the uppercase provider name with hyphens replaced by underscores. Each map key is a binding name and each value contains provider-native references. Keep secret values in the workload secret store.

A client supplies the optional `secret_binding` name on `POST /v1/sandboxes`, or uses `magic computer new --secret-binding NAME`. The host checks the selected connection and includes `MAGICMTN_SANDBOX_SECRET_BINDING` in the sandbox-specific provider process configuration at creation. A directly hosted, credential-aware provider advertising this option must resolve that name against its configured map, scope delivery to the new machine, and fail creation or initialization if it cannot load the requested binding. Both sized and unsized creates use the same contract.
