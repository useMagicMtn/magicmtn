---
title: CLI Reference
---

Use `magic` with MagicMtn Cloud, a local server or a [shared workspace](open-source/self-hosting/index.md).

## Commands

- [login](cli-reference/login.md)
- [Pi](cli-reference/pi.md)
- [computer](cli-reference/computer.md)
- [server](cli-reference/server.md)
- [images](cli-reference/images.md)
- [provider](cli-reference/provider.md)
- [agents](cli-reference/agents.md)
- [mcp](cli-reference/mcp.md)
- [update](cli-reference/update.md)
- [whoami](cli-reference/whoami.md)
- [help](cli-reference/help.md)
- [completion](cli-reference/completion.md)
- [logout](cli-reference/logout.md)
- [uninstall](cli-reference/uninstall.md)

## Select a server

Starting a [local server](cli-reference/server.md) selects that installation for the CLI and Pi extension. If you have an active remote CLI session, run `magic logout` before starting the server.

| Target           | How to select it                                          |
| ---------------- | --------------------------------------------------------- |
| Local server     | Run `magic server start` on the host.                     |
| Shared workspace | Run `magic --server-url https://magic.example.org login`. |
| MagicMtn Cloud   | Run `magic --server-url https://api.magicmtn.ai login`.   |

Use your workspace’s public HTTPS origin in place of the example. After remote sign-in, commands use the saved server URL. Run [`magic whoami`](cli-reference/whoami.md) to check your selection.

While a server is running locally, [`magic login`](cli-reference/login.md) opens its dashboard and [`magic logout`](cli-reference/logout.md) revokes browser access. Stop it with `magic server stop` before remote sign-in. Stopping alone keeps local mode selected.

### Override the target

- `--local` uses the host installation and its private credential.
- `--server-url <URL>` targets one server for the command. Credentials are scoped to that URL. A successful remote login also saves the selection.

Choose one flag per command. Before you select a server, `MAGICMTN_SERVER_URL` supplies the default for commands such as `magic computer list`. A saved selection takes precedence. Developer Cloud servers and their logins run independently of this selection.

With the local server, you can create and inspect computers, run commands, open shells, transfer files, and terminate computers. Pi runs on the host with its own model credentials and uses MagicMtn tools to work on those computers. Use the local Web UI to browse the MCP Catalog and edit templates. Cloud provides managed agent workspaces, account inference, and gateway connections.
