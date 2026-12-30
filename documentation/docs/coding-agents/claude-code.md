---
title: Claude Code
---

# Run Claude Code on a private computer

Use your Claude subscription on a local or self-hosted MagicMtn computer. You sign in directly to Claude Code, which runs commands and edits files on that computer.

## Connect to MagicMtn

For a team workspace, [sign in from your workstation](../cli-reference/login.md#magicmtn-enterprise) with a member or administrator account. Ask the operator to prepare [MagicMtn Canonical + Claude](../cli-reference/images.md#list-local-images) and allow outbound access to Anthropic.

For a local Mac, [start the server](../cli-reference/server.md#start) with Apple Container. Leave it running and prepare the image in another terminal.

```sh
magic images prepare \
  canonical-claude \
  --provider apple-container
```

## Create a sandbox and sign in

Create a [private computer](../cli-reference/computer.md#private-computers) and start Claude Code.

```sh
id=$(magic computer new --private \
  --image canonical-claude)
magic computer ssh "$id" --agent claude
```

Choose your Claude account in Claude Code. Open the sign-in URL in your browser. If the browser displays a code, paste it into the Claude Code prompt.

## Reconnect or open a shell

Press **Ctrl+]** to disconnect while Claude Code keeps running. Repeat `magic computer ssh "$id" --agent claude` to reconnect. If you open another terminal, find the ID with `magic computer list` and set `id` again.

Open a shell on the same computer to clone a project, set up tools or sign out.

```sh
magic computer ssh "$id"
```

To resume the most recent conversation in a project, open the computer’s shell, change to the project directory and run `claude --continue`.

## Connect MCP tools

Run `claude mcp add` inside the sandbox to connect a tool server that Claude Code can reach from there. See [Claude Code’s MCP guide](https://code.claude.com/docs/en/mcp) for the command syntax and sign-in options.

If you run Claude Code on your Mac, connect it to the local MagicMtn server so it can create sandboxes, run commands, and read or write sandbox files through MCP.

```sh
claude mcp add --transport stdio \
  magicmtn -- magic --local mcp serve
claude mcp list
```

To connect to MagicMtn Cloud instead, sign in and register the Cloud server.

```sh
magic login
claude mcp add --transport stdio \
  magicmtn -- magic mcp serve
```

See the [MagicMtn MCP reference](../cli-reference/mcp.md) for details.

## Finish

Run `claude auth logout` in the computer’s shell and type `exit` to return to your workstation. [Copy out any files](../cli-reference/computer.md#cp) you want to keep before deleting the computer.

```sh
magic computer terminate "$id" --yes
```

Computers expire after 24 hours by default. The operator can set a shorter [lifetime](../cli-reference/server.md#start-options).
