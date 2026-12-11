---
title: Pi
---

Manage Pi workspaces and inference connections. Workspace IDs accept a full UUID or a unique prefix; connection IDs use full UUIDs. In an interactive terminal, `list` and `status` print tables. Other commands except `attach`, and all piped output, print JSON.

## list

List your Pi workspaces:

```sh
magic pi list
magic pi list --all
```

In an interactive terminal, the table shows each workspace's short ID, status, provider, and model name, and hides workspaces that have ended. Piped output is JSON with every workspace.

| Flag | Required | Description |
| --- | --- | --- |
| `--all` | No | Include workspaces that have ended in the table. |

## create

Create a workspace using MagicMtn Canonical and a registered model:

```sh
magic pi create --model <MODEL_UUID>
```

To use a connected Pi inference profile, pass `--pi-connection` instead of `--model`.

| Flag | Required | Description |
| --- | --- | --- |
| `--model <MODEL>` | One of two | Registered model UUID. Cannot be combined with `--pi-connection`. |
| `--pi-connection <PI_CONNECTION>` | One of two | Connected Pi inference profile UUID. Cannot be combined with `--model`. |
| `--idempotency-key <UUID>` | No | Identifier for this creation request. Generated when omitted. |

If creation is interrupted, inspect `magic pi list` before creating another workspace. Reuse an idempotency key only for the same creation request.

## status

Show the durable agent-session status for a workspace:

```sh
magic pi status <ID>
```

In an interactive terminal, the command shows Pi's status, model name, and provider, plus the exit code once Pi has exited and any error. Piped output is JSON with every field.

## attach

Connect your terminal to Pi in a workspace:

```sh
magic pi attach <ID>
magic pi attach
```

Omit the ID to attach to your only active workspace, or choose from a list. If Pi has exited or stopped, the command asks to restart it with its saved conversation, waits for it to start, and then attaches.

An interactive terminal is required. Press **Ctrl+]** to disconnect while leaving the workspace running.

## stop

Stop the agent without deleting its sandbox:

```sh
magic pi stop <ID>
```

## restart

Restart the agent using its saved conversation:

```sh
magic pi restart <ID>
```

## terminate

Terminate a workspace and delete its sandbox:

```sh
magic pi terminate <ID>
```

This command submits the termination request immediately, without a confirmation prompt.

## connections

List connected inference profiles without displaying credentials:

```sh
magic pi connections
```

## disconnect

Revoke access to a connected inference credential:

```sh
magic pi disconnect <ID>
```

Use the connection UUID from `magic pi connections`.
