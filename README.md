<h1 align="center">MagicMtn—Distributed compute for agents</h1>

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset=".github/assets/logo-dark.svg">
    <img src=".github/assets/logo-light.svg" alt="MagicMtn logo" width="180" height="180">
  </picture>
</p>

<p align="center">
  <a href="https://github.com/useMagicMtn/magicmtn/releases/latest"><img src="https://img.shields.io/github/v/release/useMagicMtn/magicmtn" alt="Latest release"></a>
  <a href="LICENSE"><img src="https://img.shields.io/github/license/useMagicMtn/magicmtn" alt="Apache 2.0 license"></a>
  <a href="https://app.codecov.io/gh/useMagicMtn/magicmtn"><img src="https://codecov.io/gh/useMagicMtn/magicmtn/branch/main/graph/badge.svg" alt="Code coverage"></a>
</p>

<p align="center"><a href="https://magicmtn.ai/docs/">MagicMtn Docs</a> &nbsp;•&nbsp; <a href="https://magicmtn.ai/registry">Provider Registry</a> &nbsp;•&nbsp; <a href="CONTRIBUTING.md">Contributing</a> &nbsp;•&nbsp; <a href="https://magicmtn.ai/">Cloud service</a></p>

Distributed inference and sandboxed compute platform for agents. The open-source edition of MagicMtn Cloud that runs on your own infrastructure.

- **Inference** — Run agent workloads with models from providers such as Amazon Bedrock, SageMaker, and Ollama.
- **Sandboxed compute** — Run agent commands in isolated environments, from Apple Container on a Mac to microVMs on Linux or AWS.
- **CLI** — Use `magic` to manage sandboxes, execute commands, and install providers.
- **Provider SDK** — Build and package your own inference or compute providers in Rust.
- **Agent integrations** — Connect [Pi](https://pi.dev/) and OpenCode to MagicMtn workspaces, or expose sandbox tools to other MCP clients.

## Demo

https://github.com/user-attachments/assets/e42832f4-cd24-4d25-9cae-eacd053c44f1

_Launch a cloud agent from Pi, disconnect while it keeps running, then SSH into the machine MagicMtn provisioned._

## Getting Started

### Install the MagicMtn CLI

Run the installer on macOS or Linux.

```sh
curl -fsSL https://magicmtn.ai/install.sh | sh
```

The shell installer counts completed installs. To [opt out](documentation/docs/security.md#installation-count), run `curl -fsSL https://magicmtn.ai/install.sh | MAGIC_NO_INSTALL_ANALYTICS=1 sh`. CLI [error reporting](docs/error-reporting.md) is opt-in.

On macOS, you can also use Homebrew.

```sh
brew install useMagicMtn/tap/magic
```

See the [CLI installation guide](https://magicmtn.ai/docs/cli-basics/#install) for more options, or [install from source](#install-from-source).

### Run your first local sandbox

On Linux, follow the [Modal inference + Firecracker microVMs](documentation/docs/open-source/guides/modal-firecracker.md) guide.

On a Mac, install [Apple Container](https://github.com/apple/container#get-started), then start it and install the MagicMtn provider:

```sh
container system start
magic provider install apple-container
```

If you previously signed in to MagicMtn Cloud, run `magic logout`. Start the local server in its own terminal and keep it open:

```sh
magic server start
```

In another terminal, prepare the bundled Canonical image, create a sandbox, run a command, and delete the sandbox:

```sh
magic images prepare canonical --provider apple-container
sandbox_id=$(magic computer new --image canonical --provider apple-container)
magic computer exec "$sandbox_id" -- /bin/echo "hello from the sandbox"
magic computer terminate "$sandbox_id" --yes
```

The command result includes `hello from the sandbox`.

While the server is running, open <http://localhost:1900> to view your computers and images, configure templates, and browse the MCP Catalog. Sign in as `magic` with the dashboard password printed in the terminal. See the [Web UI guide](https://magicmtn.ai/docs/web-ui/) for a tour.

Run `magic server stop` when finished. See the [local server guide](docs/local-server.md) for custom images, configuration, and cleanup.

To add inference, follow a guide:

- [Modal inference + Apple Container VMs](documentation/docs/open-source/guides/modal-apple-container.md)
- [Modal inference + Firecracker microVMs](documentation/docs/open-source/guides/modal-firecracker.md)
- [Ollama inference + Apple Container VMs](documentation/docs/open-source/guides/ollama-apple-container.md)

### Use MagicMtn Cloud

[MagicMtn Cloud](https://magicmtn.ai/), our managed platform for inference and cloud computers for agents, requires an account. Use [Pi](https://pi.dev/) to run a coding agent in a managed cloud workspace with MagicMtn inference, so it keeps working after you disconnect and you can rejoin later. After you sign up, sign in, install the MagicMtn Pi extension, and open Pi:

```sh
magic login
magic agents install pi
pi
```

In Pi, run `/magic new` to start a managed workspace. Press **Ctrl+]** to disconnect while Pi keeps running, then use `/magic view` and choose **Resume** to rejoin. [Pi setup guide](https://magicmtn.ai/docs/coding-agents/pi/)

For OpenCode 2.3.2 or later, sign in with `magic login`, then run `magic agents install opencode`. Hosted and local modes have separate credentials.

## Install from source

Install Rust 1.100.0 or later and a C/C++ build toolchain (Xcode Command Line Tools on macOS, or GCC and Make on Linux). Download and extract the [source archive](https://github.com/useMagicMtn/magicmtn/archive/refs/heads/main.tar.gz), then run these commands from the extracted repository root:

```sh
cargo install --path cli --locked --bin magic
magic --version
```

Cargo installs `magic` in `~/.cargo/bin`; add that directory to your PATH.

## Contribute

See [CONTRIBUTING.md](CONTRIBUTING.md) to build and test the engine and SDK. To build a provider in a separate project, start with the [provider SDK example](sdk/examples/minimal-provider/README.md). Read the [security model](documentation/docs/security.md) for sandbox boundaries and provider trust. Send vulnerability reports through the private channel in [SECURITY.md](SECURITY.md).

MagicMtn is licensed under the [Apache License 2.0](LICENSE).
