---
title: computer
---

Create, inspect, and connect to MagicMtn computers. Use a full computer ID or a unique prefix.

Commands use your selected server. [Start a local server](server.md#start) or [sign in to a workspace](login.md) to choose where to run them.

## new

Create a Linux computer with 1 vCPU, 1 GiB of RAM, and at least 10 GiB of disk:

```sh
magic computer new
```

New MagicMtn Cloud computers start with [restricted internet access](../egress.md). Managed sessions can reach their configured services. Package registries require an explicit grant. Existing computers keep their original network settings.

To allow Alpine and npm downloads, run `magic computer new --restricted --packages apk,npm`. The server accepts [built-in and operator-defined registry names](server.md#package-registries). Use `standard` for the original group of `apt`, `npm`, `pypi`, `cargo`, and `go`.

Registry grants allow HTTPS to specific hosts. Use HTTPS package sources for APT. If a download redirects to a separate host, that host also needs permission.

Use `magic computer new --unrestricted` for general internet access when the [workspace template](../templates.md) permits it. Self-hosted servers use their [configured default](server.md#network-defaults).

The command prints the new computer ID to standard output. In Fish, use `read -x` to export it as `devbox`.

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
| `--private`                       | No       | Reserve a local or self-hosted computer for your own workspace account.                                                        |
| `--image <IMAGE>`                 | No       | Custom image available to the selected provider. Omit to use Canonical locally or managed creation in Cloud.                   |
| `--model <MODEL>`                 | No       | Model UUID for managed creation. Defaults to your saved Pi preference. Cannot be combined with `--image` or `--pi-connection`. |
| `--pi-connection <PI_CONNECTION>` | No       | Connected Pi inference profile UUID for managed creation. Cannot be combined with `--image` or `--model`.                      |
| `--provider <PROVIDER>`           | No       | Restrict selection to this provider. Cloud selections require `--image`.                                                       |
| `--connection <CONNECTION>`       | No       | Connection for an explicit image. Requires `--image`.                                                                          |
| `--notes <NOTES>`                 | No       | Notes to save with the computer. Cloud selections require `--image`.                                                           |

For managed creation, see [computer configuration](../coding-agents/config.md).

Local creation uses MagicMtn Canonical by default:

```sh
magic --local computer new
```

Canonical includes Python, Node.js, Pi, Git, Jujutsu, and GitHub CLI. Its exact digest is saved with the computer and retained across restarts. To use a custom image, add `--image alpine:3.24.1`.

In Canonical, npm waits seven days after publication before selecting a new package version by default. Run `npm config get min-release-age` inside the computer to check the cooldown. To change it for a project, set `min-release-age=14` in the project's `.npmrc` for a two-week cooldown.

### Private computers

On a local or self-hosted server, use `--private` for personal credentials. Other workspace accounts cannot list, inspect, connect to or terminate the computer. The host operator and the compute provider retain control of the underlying machine. Programs on the computer can read credentials you save there.

```sh
id=$(magic computer new --private)
magic computer ssh "$id"
```

Look for `(private)` in the interactive `magic computer list` output. The computer uses the server’s network policy and lifetime settings.

To use [Claude Code](../coding-agents/claude-code.md), prepare `canonical-claude` and select it with `--image`. For [Codex](../coding-agents/codex.md) and Claude Code together, select `canonical-codex-claude`. Each agent connects directly to its service using the account you choose in the agent.

## exec

Run a command on a computer and wait for its result.

```sh
magic computer exec <ID> --timeout-ms 10000 -- echo hello
```

For a local computer, use `magic --local computer exec` with the same arguments. The selected provider must support bounded execution. Use `--` before the command to separate its arguments from CLI options; invoke a shell explicitly when you need shell syntax such as pipes or redirection.

| Flag | Default | Description |
| --- | --- | --- |
| `--timeout-ms <TIMEOUT_MS>` | `30000` | Execution timeout, from 1 to 30000 milliseconds. |

The command prints JSON with `exit_code`, `stdout`, `stderr`, `elapsed_ms`, `timed_out`, and `truncated`. Output is limited to 16 KiB. The CLI exits unsuccessfully if the command fails or times out. Inspect the computer before retrying a command that changes state after a timeout or connection failure.

## list

List running computers, including those created by agent sessions.

```sh
magic computer list
magic computer list --format json
```

In a terminal, the default table shows a short ID, state, notes, image name, and age. Use the short ID in other computer commands. Piping or redirecting the table gives you full IDs and creation timestamps.

For scripts, use `--format json` to get an array of computer records with full IDs and timestamps.

| Flag                | Description                         |
| ------------------- | ----------------------------------- |
| `--all`             | Include computers in every state.   |
| `--format <FORMAT>` | Choose `human` (default) or `json`. |

## show

Inspect a computer using its full ID or a unique prefix from `magic computer list`.

```sh
magic computer show <ID>
magic computer show <ID> --format json
```

In a terminal, the command shows the full ID, status, notes, image name, and age. If the computer failed or shut down, the details include the error or shutdown reason when available.

| Flag                | Description                         |
| ------------------- | ----------------------------------- |
| `--format <FORMAT>` | Choose `human` (default) or `json`. |

## ssh

Open an interactive shell on a running computer.

```sh
magic computer ssh <ID>
```

On a local or self-hosted server, start Codex on a [private computer](#private-computers).

```sh
magic computer ssh <ID> --agent codex
```

For Claude Code, run the following command.

```sh
magic computer ssh <ID> --agent claude
```

Agent terminals and remote self-hosted shells use Python 3 and a provider that supports bounded execution and background processes. A self-hosted shell requires a private computer. Local shells use the provider’s interactive shell support.

Cloud shells use the MagicMtn terminal relay and require Python 3, a POSIX shell and outbound access to MagicMtn.

In an agent terminal or remote shell, press **Ctrl+]** to disconnect. Run the same command to reconnect. Type `exit` in a shell to close it and keep the computer.

## cp

Set `ID` to a full computer ID or unique prefix and `LOCAL_FILE` to a regular file on your host. Upload the file to the computer.

```sh
magic computer cp "$ID" \
  "$LOCAL_FILE"
```

The file keeps its name in the computer’s working directory.

Set `REMOTE_FILE` to the location of the file on the computer, then download it to your current directory.

```sh
magic computer cp \
  "$ID:$REMOTE_FILE"
```

A relative `REMOTE_FILE` starts from the directory that uploads use, so you can download a file by the name you uploaded. If the file isn’t there, the path starts from the directory where commands run.

To choose a different local filename or an existing directory, set `DESTINATION` to that name or directory.

```sh
magic computer cp \
  "$ID:$REMOTE_FILE" \
  "$DESTINATION"
```

Transfers preserve Unix file permissions and replace an existing destination only after size and checksum checks. The computer requires Python 3.

## terminate

Terminate a computer and end its attached sessions.

```sh
magic computer terminate <ID>
```

Enter `y` or `yes` to confirm. Press Enter to cancel. For noninteractive use, pass `--yes`.

| Flag | Required | Description |
| --- | --- | --- |
| `-y`, `--yes` | No | Skip the confirmation prompt. |
