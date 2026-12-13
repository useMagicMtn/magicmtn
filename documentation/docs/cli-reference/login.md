---
title: login
---

Use `magic login` to open the dashboard of a running server on this computer or to sign the CLI in to a remote server.

## Local dashboard

With `magic server start` running, use another terminal on the same host.

```sh
magic login
```

For a single-user server, the command prints a one-use link valid for 60 seconds and opens it in your browser when possible. If you connect over SSH, follow the [port forwarding instructions](../open-source/index.md#run-on-an-internal-host). The local CLI already has API access.

On a shared workspace host, the command opens workspace sign-in or issues the [first administrator setup link](../open-source/self-hosting/authentication.md#create-the-first-administrator).

## Shared workspace

On your workstation, replace the example URL with the public workspace origin.

```sh
magic --server-url https://magic.example.org login
```

Sign in and approve the CLI request in your browser. The CLI saves the session for this URL and selects the workspace for subsequent commands. Run [`magic whoami`](whoami.md) to verify your account.

## MagicMtn Cloud

Stop any local server with `magic server stop` before signing in remotely. With the default Cloud server selected, run `magic login`. To switch from a shared workspace to Cloud, specify the Cloud API explicitly.

```sh
magic --server-url https://api.magicmtn.ai login
```

Approve access in your browser, then return to the terminal. If your browser does not open, follow the printed URL.

## Options

| Flag                | Purpose                                                                       |
| ------------------- | ----------------------------------------------------------------------------- |
| `--client <CLIENT>` | Identify the application requesting access. Choose `cli` (default) or `pi`.   |
| `--recover <EMAIL>` | Issue a one-use password reset link on a workspace host using local accounts. |

For recovery, run `magic --local login --recover admin@example.org` as the service user on the host. See [Recover a local account](../open-source/self-hosting/authentication.md#recover-a-local-account).
