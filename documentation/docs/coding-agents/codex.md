---
title: Codex
---

# Run Codex on a private computer

Use your ChatGPT subscription on a local or self-hosted MagicMtn computer. You sign in directly to Codex, which runs commands and edits files on that computer.

## Connect to MagicMtn

For a team workspace, [sign in from your workstation](../cli-reference/login.md#magicmtn-enterprise) with a member or administrator account. Ask the operator to prepare [MagicMtn Canonical + Codex + Claude](../cli-reference/images.md#list-local-images) and allow outbound access to OpenAI.

For a local Mac, [start the server](../cli-reference/server.md#start) with Apple Container. Leave it running and prepare the image in another terminal.

```sh
magic images prepare \
  canonical-codex-claude \
  --provider apple-container
```

## Create a sandbox and sign in

Create a [private computer](../cli-reference/computer.md#private-computers) and start Codex.

```sh
id=$(magic computer new --private \
  --image canonical-codex-claude)
magic computer ssh "$id" --agent codex
```

Choose **Sign in with Device Code** in Codex. Open the displayed URL in your browser, sign in to ChatGPT and enter the code. Enable device code login in your ChatGPT security settings or ask your workspace administrator to enable it.

## Reconnect or open a shell

Press **Ctrl+]** to disconnect while Codex keeps running. Repeat `magic computer ssh "$id" --agent codex` to reconnect. If you open another terminal, find the ID with `magic computer list` and set `id` again.

Open a shell on the same computer to clone a project, set up tools or sign out.

```sh
magic computer ssh "$id"
```

To sign in before starting Codex, run `codex login --device-auth` in the computer’s shell. Use `codex --no-daemon` to start Codex from that shell.

## Add MCP tools

In the computer’s shell, add an MCP server to Codex. For example, connect OpenAI's documentation server:

```sh
codex mcp add openai-docs --url https://developers.openai.com/mcp
codex mcp list
codex --no-daemon
```

Use your chosen MCP server's URL to connect other tools.

## Finish

Run `codex logout` in the computer’s shell and type `exit` to return to your workstation. [Copy out any files](../cli-reference/computer.md#cp) you want to keep before deleting the computer.

```sh
magic computer terminate "$id" --yes
```

Computers expire after 24 hours by default. The operator can set a shorter [lifetime](../cli-reference/server.md#start-options).
