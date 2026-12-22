---
title: CLI basics
---

import Tabs from '@theme/Tabs';
import TabItem from '@theme/TabItem';

The MagicMtn CLI is called `magic`. Use it with [MagicMtn Cloud](./cloud/index.md) or your own [open source installation](./open-source/index.md).

## Install

<Tabs defaultValue="macos">
<TabItem value="macos" label="macOS">

```sh
curl -fsSL https://magicmtn.ai/install.sh | sh
```

The installer sets up `magic` in `~/.local/bin` and offers to configure your shell. Restart your terminal when it finishes.

Authenticate Git with a GitHub account that has access to the MagicMtn tap before installing with Homebrew.

```sh
brew install UseMagicMtn/tap/magic
```

</TabItem>
<TabItem value="linux" label="Linux">

```sh
curl -fsSL https://magicmtn.ai/install.sh | sh
```

The installer sets up `magic` in `~/.local/bin` and offers to configure your shell. Restart your terminal when it finishes.

</TabItem>
<TabItem value="nix" label="Nix">

With Nix installed and [flakes enabled](https://nix.dev/concepts/flakes.html#running-commands), install `magic` into your Nix profile and check that it’s available.

```sh
nix profile install github:useMagicMtn/magicmtn
magic --version
```

To try the CLI without installing it into your profile, run:

```sh
nix run github:useMagicMtn/magicmtn -- --version
```

To manage the CLI in a NixOS or Home Manager configuration, add `github:useMagicMtn/magicmtn` to your flake inputs. Install `inputs.magicmtn.packages.${pkgs.stdenv.hostPlatform.system}.default`, or apply `inputs.magicmtn.overlays.default` and install `pkgs.magicmtn`.

</TabItem>
<TabItem value="source" label="From source">

Use Rust 1.100.0 or a later stable release. From the MagicMtn repository root, install the CLI and check its version.

```sh
cargo install --path cli --locked --bin magic
magic --version
```

Cargo installs `magic` into `~/.cargo/bin`. Add that directory to your PATH if your shell cannot find it.

</TabItem>
<TabItem value="powershell" label="Powershell">

A native Windows binary is not available yet. In WSL with a supported Linux distribution, use the instructions in the Linux tab.

</TabItem>
</Tabs>

## Run locally

Follow the [local server setup](cli-reference/server.md) to run computers through providers installed on your host. Starting the server selects your local installation for subsequent commands. In another terminal, list its computers:

```sh
magic computer list
```

Run `magic login` in another terminal to open the [Web UI](./web-ui.md). If you are connected over SSH, [forward the dashboard port](open-source/index.md#run-on-an-internal-host) first.

## Join a shared workspace

Replace the example URL with your team’s HTTPS address. Stop any local server on your workstation with `magic server stop` before signing in.

```sh
magic --server-url https://magic.example.org login
```

Approve access in your browser. Run `magic whoami` to verify the account. Subsequent commands use this [selected server](cli-reference.md#select-a-server).

## Cloud login {#login}

Stop any running local server first. If a shared workspace is selected, use `magic --server-url https://api.magicmtn.ai login` to switch to Cloud. For the default Cloud server, run the following command.

```sh
magic login
```

The command opens your browser. Sign in to MagicMtn and approve CLI access, then return to your terminal. If the browser does not open automatically, open the URL printed in the terminal.

If you belong to an organization, the CLI uses it automatically. Otherwise, it uses your personal account.

## Cloud logout {#logout}

```sh
magic logout
```

With Cloud selected, this revokes your CLI session and removes its saved credentials from the host. See [logout](cli-reference/logout.md) for the effect on a server host.

## MCP

Connect an MCP client to your selected deployment's computer tools with `magic mcp serve`. Start your local server or sign in to Cloud before connecting the client. See the [MCP command reference](cli-reference/mcp.md) for client setup.

## Cloud computers {#sandbox}

### Create a computer {#create-a-sandbox}

Create a managed computer with your current settings.

```sh
magic computer new
```

### Copy a file

Set `ID` to the computer ID returned by `magic computer new` and `LOCAL_FILE` to the file you want to upload.

```sh
magic computer cp "$ID" \
  "$LOCAL_FILE"
```

The file keeps its name in the computer’s working directory and replaces any file with the same name.

To download a file, set `REMOTE_FILE` to its location on the computer.

```sh
magic computer cp \
  "$ID:$REMOTE_FILE"
```

The file keeps its name in your current directory. Add a local destination to choose another filename or directory.

### Open a shell

List your computers, then set `ID` to a full ID or unique prefix to connect.

```sh
magic computer list
magic computer ssh "$ID"
```

Press **Ctrl+]** to disconnect and leave the shell running. Run the same command to reconnect. Type `exit` to close the shell without stopping the computer.

### Terminate a computer {#terminate-a-sandbox}

Terminating a computer ends its attached sessions.

```sh
magic computer terminate "$ID"
```

Enter `y` to confirm or press Enter to cancel. Save any files you need before terminating the computer.

See the [computer command reference](cli-reference/computer.md) for custom images, computer requirements, and scripting options.

## Completion

Install tab completion for your shell:

| Shell | Command                 |
| ----- | ----------------------- |
| Bash  | `magic completion bash` |
| Zsh   | `magic completion zsh`  |
| Fish  | `magic completion fish` |

The command asks before changing your shell configuration. Restart your shell when it finishes.

For Zsh, ensure `autoload -Uz compinit` followed by `compinit` runs after the `fpath` line added to `~/.zshrc`.

See the [completion reference](cli-reference/completion.md) for manual setup and PATH configuration.

## Providers

Providers connect your installation to local runtimes or services in your own infrastructure accounts. Follow [provider setup](providers.md) to prepare the provider you want to use.

List installed providers:

```sh
magic provider list
```

Install the Apple Container provider on macOS:

```sh
magic provider install apple-container
```

On Linux, install Firecracker:

```sh
magic provider install firecracker
```

To remove a provider, terminate its local computers and stop its runner first:

```sh
magic provider uninstall apple-container
```

See the [provider command reference](cli-reference/provider.md) for package installation and other options.
