# Changelog

User-visible changes grouped by CLI release, newest first. Dates are publication dates in UTC.

## [2.0.0](https://github.com/useMagicMtn/magicmtn/releases/tag/v2.0.0) - 2026-12-21

- Download files with `magic computer cp <ID>:<PATH> [DESTINATION]`; omit the destination to save the remote filename in your current directory.
- Preserve Unix file permissions and verify file size and checksums before replacing downloaded files.
- Upload files into `/computer` when a sandbox starts in its home or root directory and `/computer` exists.
- Select a provider-managed workload secret binding with `magic computer new --secret-binding NAME`.

### Breaking

- Rename `magic computer scp` to `magic computer cp`; replace `scp` with `cp` in commands and scripts, keeping the existing upload arguments.

## [1.6.1](https://github.com/useMagicMtn/magicmtn/releases/tag/v1.6.1) - 2026-12-21

- Keep Pi attached across gateway restarts when the sandbox supports recovery, restoring buffered output and sending only input the terminal has yet to receive.
- Use Ctrl+] to detach while Pi is reconnecting.

## [1.6.0](https://github.com/useMagicMtn/magicmtn/releases/tag/v1.6.0) - 2026-12-16

- Install providers that declare computer egress capabilities, including E2B 0.3.0.
- Choose a private HTTPS provider registry with `MAGICMTN_PROVIDER_REGISTRY_URL` and optionally trust its CA with `MAGICMTN_PROVIDER_REGISTRY_CA_FILE`.
- Use `magic computer new --restricted` or `--unrestricted` to request internet access within your workspace policy.
- Serve a shared workspace with `magic server start --auth-config PATH` and recover an account from the host with `magic login --recover EMAIL`.

## [1.5.0](https://github.com/useMagicMtn/magicmtn/releases/tag/v1.5.0) - 2026-12-10

- Select a computer's operating system, CPU, memory, and disk with `magic computer new --os linux --vcpu 2 --ram 4 --disk 20`.
- Filter resources by a number, an inclusive range such as `2..4`, or `any`, with disk selections from 5–100 GiB.
- Configure providers to use host workload identity without a dummy credential file.
- Run `magic pi install` after updating the CLI to refresh the Pi extension.

### Breaking

- Require providers to advertise computer resource offerings and support resource-based creation for `magic computer new`; update existing sandbox providers before creating computers, including with an explicit `--provider`.

## [1.4.0](https://github.com/useMagicMtn/magicmtn/releases/tag/v1.4.0) - 2026-12-08

- Include PostgreSQL 18, jq, HTTPX, and Beautiful Soup in new MagicMtn Canonical sandboxes.
- Show “Hillclimb to the top” when the Pi editor input is empty.
- Run `magic pi install` after updating the CLI to refresh the Pi extension.

## [1.3.4](https://github.com/useMagicMtn/magicmtn/releases/tag/v1.3.4) - 2026-12-08

- Remove redundant validation from the standalone server and unused code from the CLI and local Pi supervisor.

## [1.3.3](https://github.com/useMagicMtn/magicmtn/releases/tag/v1.3.3) - 2026-12-04

- Show model names and providers in the model picker without internal registration IDs.
- Run `magic pi install` after updating the CLI and use `/reload` in Pi to refresh the extension.

### Breaking

- Move provider message limit settings from `MAGICMTN_RPC_MAX_MESSAGE_BYTES` and `MAGICMTN_RPC_PROVIDER_LIMITS` to `magicmtn.toml`; migrate custom limits to `[defaults.transport]` and `[provider.NAME.transport]` before restarting the server.

## [1.3.2](https://github.com/useMagicMtn/magicmtn/releases/tag/v1.3.2) - 2026-12-03

- Include Pi 1.8.0 in MagicMtn Canonical.
- Remove the setup notification when selecting an inference-only model.
- Run `magic pi install` after updating the CLI and restart Pi to refresh the extension.

## [1.3.1](https://github.com/useMagicMtn/magicmtn/releases/tag/v1.3.1) - 2026-12-02

- Preserve MagicMtn inference-only model selections across Pi restarts and clear the saved preference when selecting a native Pi model.
- Show MagicMtn models in Pi's bottom-right model display using its native styling.
- Show the serving provider in the model picker and footer, including Vertex AI for Gemini models.
- Run `magic pi install` after updating the CLI, restart Pi, and select your inference-only model once to save it.

## [1.3.0](https://github.com/useMagicMtn/magicmtn/releases/tag/v1.3.0) - 2026-12-01

- Discover available inference models from installed providers at runtime for local inference and managed sandboxes.
- Cache provider model catalogs and refresh them when a provider changes or a catalog refresh is requested.

## [1.2.0](https://github.com/useMagicMtn/magicmtn/releases/tag/v1.2.0) - 2026-11-30

- Support actionable structured provider errors through credentialed protocol v4 and credential-free protocol v5 while retaining v1/v2 provider support.

## [1.1.2](https://github.com/useMagicMtn/magicmtn/releases/tag/v1.1.2) - 2026-11-28

- Authenticate CLI installs and updates with a pinned project signing key, signed metadata, and executable hash checks before running downloads.
- Record the source commit in release metadata.
- Support optional Apple signing checks and upgrades through `magic update` or the installer.
