---
title: Pi
---

Manage computers running Pi and their inference connections. Use full UUIDs for computer and connection IDs. Commands other than `attach` print their results as JSON.

## list

List your computers running Pi.

```sh
magic pi list
```

## create

Start Pi on a new computer using MagicMtn Canonical and a registered model.

```sh
magic pi create --model <MODEL_UUID>
```

To use a connected Pi inference profile, pass `--pi-connection` instead of `--model`.

| Flag                              | Required   | Description                                                             |
| --------------------------------- | ---------- | ----------------------------------------------------------------------- |
| `--model <MODEL>`                 | One of two | Registered model UUID. Cannot be combined with `--pi-connection`.       |
| `--pi-connection <PI_CONNECTION>` | One of two | Connected Pi inference profile UUID. Cannot be combined with `--model`. |
| `--idempotency-key <UUID>`        | No         | Identifier for this creation request. Generated when omitted.           |

If creation is interrupted, inspect `magic pi list` before creating another computer. Reuse an idempotency key only for the same creation request.

## status

Check the status of the Pi session on a computer.

```sh
magic pi status <ID>
```

## attach

Connect your terminal to Pi on a computer.

```sh
magic pi attach <ID>
```

An interactive terminal is required. Press **Ctrl+]** to disconnect while leaving the computer running.

## stop

Stop Pi and keep the computer running.

```sh
magic pi stop <ID>
```

## restart

Restart the agent using its saved conversation:

```sh
magic pi restart <ID>
```

## terminate

Terminate the computer and delete its files.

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
