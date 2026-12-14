---
title: server
---

Run a single-user server on your computer with bundled SQLite, or [host a shared workspace](#shared-workspace) for a team.

## start

If you are signed in to a remote server, run `magic logout` before starting the local server.

Install a sandbox provider and prepare its host runtime before creating sandboxes. On macOS, install [Apple Container](https://github.com/apple/container), then run:

```sh
container system start
magic provider install apple-container
magic server start
```

Keep this terminal open. The server listens on `127.0.0.1:1924` and creates its database automatically. In another terminal, create a sandbox and run a command:

```sh
magic computer new |
  xargs -I {} magic computer exec {} -- /bin/sh -lc 'printf "hello from the sandbox\n"'
magic computer list
```

Canonical is included in the local image catalog. Prepare it with `magic --local images prepare canonical --provider apple-container`, then create a sandbox with `magic --local computer new`. Use [the image commands](images.md) to register custom images and prepare them for a provider.

A successful start selects local mode for the CLI and Pi extension. Commands use the server’s saved address and private credential automatically. No MagicMtn account, subscription, or login is required. See the [computer command reference](computer.md) for listing, execution, and termination options.

Use an ID from `magic computer list` in `magic computer ssh <ID>` to open a shell, then type `exit` to return. Follow [Codex in a local sandbox](../coding-agents/codex.md) to use your ChatGPT subscription and MCP tools.

### Start options

- `--config <PATH>` reads server settings from a TOML file. The default is `./magicmtn.toml`. An explicit path must exist.
- `--auth-config <PATH>` enables a [shared workspace](#shared-workspace) using a separate authentication file. Omit this flag for a new single-user installation.
- `--bind <ADDRESS>` sets the private operator API listener. The default is `127.0.0.1:1924`.
- `--ui-bind <ADDRESS>` sets the Web UI and shared workspace API listener. The default is `127.0.0.1:1900`. Both listeners require loopback addresses.
- `--network <NAME>` overrides the Apple Container network for new sandboxes. Use `none` for isolation. Otherwise the provider chooses the default.
- `--ttl-seconds <SECONDS>` sets the lifetime of new sandboxes from 1 to 86400 seconds. The default is 86400 seconds.

## Network defaults

Self-hosted servers default to unrestricted internet access. To restrict new computers by default, add this section to `magicmtn.toml` and restart the server.

```toml
[defaults.network]
internet = "restricted"
packages = []
```

Set `packages = ["npm"]` to include the npm registry by default. Users can override the default when [creating a computer](computer.md#new). To require restricted access, set a [workspace template policy](../templates.md#network-restrictions).

### Package registries

Add a named registry to `magicmtn.toml` and restart the server. For example, to let users request a private package mirror, replace the sample domain with your mirror's hostname.

```toml
[registries.internal]
domains = ["packages.example.com"]
```

Run `magic computer new --restricted --packages internal` to grant access. Configure the package manager inside the computer to use the mirror. Anyone allowed to request this registry can reach the entire host over HTTPS.

Names start with a lowercase letter and contain up to 64 lowercase letters, digits, or hyphens. List exact DNS names without URLs, ports, IP addresses, or wildcards. The server rejects unknown registry names when saving templates or creating computers.

Built-in names are `apk`, `apt`, `cargo`, `composer`, `go`, `hex`, `maven`, `npm`, `nuget`, `pypi`, and `rubygems`. Defining a built-in name replaces its domain list. The reserved group `standard` uses the configured domains for `apt`, `npm`, `pypi`, `cargo`, and `go`.

The `composer` grant covers Packagist metadata. Projects that download archives from other hosts need separate grants for those hosts.

## Message limits

Create `magicmtn.toml` in the directory where you run `magic server start`:

```toml
[defaults.transport]
max_message_bytes = 67_108_864

[provider.aws.transport]
max_message_bytes = 134_217_728

[provider.google.transport]
max_message_bytes = 134_217_728
```

Provider overrides replace the shared message budget; other providers inherit the default. Values are positive integer byte counts, including the RPC frame newline. Message budgets are separate from model context windows, which are measured in tokens.

Select a different file with `magic server start --config /path/to/magicmtn.toml`. If the default file is absent, the server uses 64 MiB. Invalid values or unknown settings prevent startup. Restart the server to apply edits.

## Pi on your computer

Run `magic agents install pi`, then start Pi or run `/reload` in an existing Pi session. Pi keeps its own model and provider login. Use `/model` to select your model, `/magic new` to create a sandbox, and `/magic view` to manage sandboxes. MagicMtn’s sandbox tools operate through your local server; Pi’s built-in tools operate on your computer.

## Stop and restart

Press **Ctrl+C** in the server terminal to stop it. Running sandboxes remain available, and their records persist. Repeat your start command, including `--auth-config` for a shared workspace, to resume inspection and cleanup. Expired sandboxes are cleaned up while the server is running; cleanup resumes after a restart.

To delete a sandbox and its files before stopping the server:

```sh
magic computer terminate <ID> --yes
```

Stopping the server keeps local mode selected. Run `magic server stop`, then `magic login` to switch the CLI and Pi extension to Cloud.

A developer’s Cloud server and its URL-scoped login run independently of this single-user server. Selecting a local sandbox provider in Cloud changes where workloads run and keeps the Cloud server selected.

Stop the server before installing or uninstalling providers. Keep provider versions used by active sandboxes until you terminate those sandboxes.

## Local storage

By default, the server stores `magicmtn.sqlite3` and its private `connection.json` credential in `~/.config/magicmtn/local`. Local CLI commands read that credential automatically. Keep the directory to retain your records and credential; to back it up, stop the server and copy the entire directory.

- `MAGICMTN_CONFIG_DIRECTORY` changes the configuration and installed-provider directory from `~/.config/magicmtn`. Local state defaults to its `local` subdirectory.
- `MAGICMTN_LOCAL_DIRECTORY` overrides the database, credential and lock directory. Set the same value for the server and local CLI commands.

Each local directory supports one running server. Both modes keep sandbox state in SQLite.

## Shared workspace

Follow the [self-hosting guide](../open-source/self-hosting/index.md) to set up HTTPS and a dedicated PostgreSQL database for accounts and sessions. Start the server with your authentication file.

```sh
magic server start --auth-config /etc/magicmtn/auth.toml
```

Supply `--auth-config` every time you restart this installation. Forward HTTPS traffic to the `--ui-bind` listener. Keep the operator API on `--bind` private to the host.
