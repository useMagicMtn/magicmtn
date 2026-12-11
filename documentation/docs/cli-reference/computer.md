---
title: computer
---

Create, inspect, and connect to sandboxes. Sandbox IDs accept a full UUID or a unique prefix.

Commands use Cloud by default. For a [local server](server.md), add `--local`; local mode supports `new`, `exec`, `list`, `show`, and `terminate`.

## Choosing a computer

`show` and `ssh` accept an omitted ID. With one running computer, they use it. Otherwise, an interactive terminal shows the running computers with the same columns as [`list`](#list) and asks you to choose one. Enter anything other than a listed number to cancel.

`terminate` without an ID always asks you to choose, and `terminate --yes` requires an ID.

## new

Create a Linux computer with 1 vCPU, 1 GiB of RAM, and at least 10 GiB of disk:

```sh
magic computer new
```

The command prints the new sandbox ID to standard output. In an interactive terminal, it also waits for the computer to start and prints commands to use it. In Fish, use `read -x` to export it as `devbox`.

```fish
magic computer new | read -x devbox
```

To request between 4 and 8 GiB of RAM with any vCPU count, run:

```sh
magic computer new --os linux --ram 4..8 --vcpu any --disk 10
```

Choose `linux`, `windows`, or `macos` for the guest OS. RAM and vCPU counts match exactly. A single disk size sets a minimum. Each numeric flag also accepts `any` or an inclusive range such as `10..20`. Disk allocations are between 5 and 100 GiB. The default election chooses the smallest disk that fits, then breaks ties by provider, offering ID, and connection ID. If no available offering matches, the command exits before creating a computer.

To select an image explicitly, pass `--image`:

```sh
magic computer new --image <IMAGE> \
  --provider firecracker
```

| Flag                              | Required | Description                                                                                                                    |
| --------------------------------- | -------- | ------------------------------------------------------------------------------------------------------------------------------ |
| `--image <IMAGE>`                 | No       | Custom image available to the selected provider. Omit to use Canonical locally or managed creation in Cloud.                   |
| `--model <MODEL>`                 | No       | Model UUID for managed creation. Defaults to your saved Pi preference. Cannot be combined with `--image` or `--pi-connection`. |
| `--pi-connection <PI_CONNECTION>` | No       | Connected Pi inference profile UUID for managed creation. Cannot be combined with `--image` or `--model`.                      |
| `--provider <PROVIDER>`           | No       | Restrict selection to this provider. Cloud selections require `--image`.                                                       |
| `--connection <CONNECTION>`       | No       | Connection for an explicit image. Requires `--image`.                                                                          |
| `--notes <NOTES>`                 | No       | Notes to save with the sandbox. Cloud selections require `--image`.                                                            |

For managed creation, see [sandbox backend configuration](../coding-agents/config.md).

Local creation uses MagicMtn Canonical by default:

```sh
magic --local computer new
```

Canonical includes Python, Node.js, Pi, Codex, Git, Jujutsu, and GitHub CLI. Its exact digest is saved with the sandbox and retained across restarts. To use a custom image, add `--image alpine:3.24.1`.

## exec

Run a command in a sandbox and wait for its result:

```sh
magic computer exec <ID> --timeout-ms 10000 -- /bin/sh -lc 'printf "hello\n"'
```

For a local sandbox, use `magic --local computer exec` with the same arguments. The selected provider must support bounded execution. Use `--` before the command to separate its arguments from CLI options; invoke a shell explicitly when you need shell syntax such as pipes or redirection.

| Flag | Default | Description |
| --- | --- | --- |
| `--timeout-ms <TIMEOUT_MS>` | `30000` | Execution timeout, from 1 to 30000 milliseconds. |

The command prints JSON with `exit_code`, `stdout`, `stderr`, `elapsed_ms`, `timed_out`, and `truncated`. Output is limited to 16 KiB. The CLI exits unsuccessfully if the command fails or times out. Inspect the sandbox before retrying a command that changes state after a timeout or connection failure.

## list

List active sandboxes, including sandboxes created by agent sessions:

```sh
magic computer list
magic computer list --format json
```

In an interactive terminal, the list shows short IDs, state, notes, image, provider, and age. Piped output keeps full IDs and creation times. Use `--format json` for scripts.

| Flag | Required | Description |
| --- | --- | --- |
| `--all` | No | Include sandboxes in every status. |
| `--format <FORMAT>` | No | Output format: `human` or `json`. Defaults to `human`. |

## show

Show details for a sandbox:

```sh
magic computer show <ID>
magic computer show <ID> --format json
```

In an interactive terminal, `show` prints the ID, status, notes, image, provider, and age, plus any error. Use `--format json` for every field. Omit the ID to [choose a computer](#choosing-a-computer).

| Flag | Required | Description |
| --- | --- | --- |
| `--format <FORMAT>` | No | Output format: `human` or `json`. Defaults to `human`. |

## ssh

Open an interactive shell in a live Cloud sandbox:

```sh
magic computer ssh <ID>
```

Omit the ID to [choose a computer](#choosing-a-computer).

For a local server, use [`exec`](#exec) to run commands.

The connection uses MagicMtn's terminal relay. No SSH keys or inbound ports are required. The sandbox needs Python 3, a POSIX shell, and outbound access to MagicMtn.

Press **Ctrl+]** to disconnect and leave the shell running. Run the command again to reconnect. Type `exit` to close the shell without terminating the sandbox.

## scp

Copy a regular file from this computer into a Cloud sandbox:

```sh
magic computer scp <ID> ./report.csv
```

This command is unavailable with the local server.

The file keeps its name and permissions. The destination is the sandbox's working directory, `/computer` for current MagicMtn Canonical images. An existing file with the same name is replaced after size and checksum checks. The sandbox requires Python 3.

## terminate

Terminate a sandbox and end its attached sessions:

```sh
magic computer terminate <ID>
```

The prompt names the sandbox with its notes, image, and status. Enter `y` or `yes` to confirm. Press Enter to cancel. Omit the ID to choose from a list. For noninteractive use, pass `--yes` with an ID.

| Flag | Required | Description |
| --- | --- | --- |
| `-y`, `--yes` | No | Skip the confirmation prompt. |
