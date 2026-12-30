# MagicMtn sandbox runtime

The sandbox runtime connects the user's terminal to a managed coding agent and gives it access to the selected model and account integrations. MagicMtn Canonical includes the Pi adapter. Images that include OpenCode and its adapter can also run managed OpenCode sessions.

## Session supervisor

`magicmtn-sandbox-agent` reads the session configuration from standard input, selects the Pi or OpenCode adapter, and starts the agent in a pseudoterminal. The supervisor relays keystrokes, output, and terminal resizes. It keeps the process running when the terminal disconnects, so the user can reattach to the same session. A separate task uploads conversation history and saves its progress between uploads. [Supervisor](agent.py)

## Agent adapters

- **Pi.** The adapter configures the model endpoint, selects or creates the session history file, and installs the workspace extensions. The context extension adds instructions about the sandbox, files, and connected tools to Pi's prompt. [Pi adapter](harnesses/pi.py) · [Context extension](context.js) · [Prompt text](context.md)
- **OpenCode.** The adapter configures the model endpoint and launches OpenCode with a persistent session ID. Its plugin adds sandbox instructions and connected tools, and records session events for the supervisor to sync. Its terminal UI plugin displays “MagicMtn sandbox” in the footer. [OpenCode adapter](harnesses/opencode.py) · [Session plugin](opencode.js) · [Terminal UI plugin](opencode-tui.js)

## Shell and integrations

- **Session environment.** The supervisor writes the workspace, agent, and integration settings that the launchers reuse. Running `pi` from a shell picks up those settings. `magicmtn-shell` opens an interactive Bash session with the same environment. [Environment](environment.py) · [Launcher](launch.py)
- **GitHub access.** The runtime configures Git to route GitHub URLs through the MagicMtn gateway. The `magicmtn-git-credential` helper supplies a scoped credential for that gateway, and the `gh` wrapper runs GitHub CLI through the same connection. [Git credential helper](github.py) · [GitHub CLI wrapper](gh.py)
- **MCP tools.** Pi and OpenCode use `mcp_catalog` to discover connected services and inspect tool schemas. They use `mcp_call` to invoke a tool through the MagicMtn broker. [Shared broker client](broker.js) · [Pi MCP extension](mcp.js) · [OpenCode plugin](opencode.js)
- **Error reporting.** Both agents report model, tool, and conversation-compaction failures by category. Pi queues reports on a background worker. OpenCode submits them asynchronously from its session plugin. [Pi error hooks](errors.js) · [Report delivery](error-worker.js)

## Computer lifecycle

Stopping a managed session tells the supervisor to stop the agent's process group. Terminating the computer is a control-plane operation. The server records a cleanup job and calls `SandboxTerminate` on the provider that owns the VM or container. That path works even if the guest supervisor has exited. [Sandbox lifecycle worker](../core/src/sandbox_lifecycle.rs)

## Image packaging

Canonical copies the runtime to `/opt/magicmtn/runtime`. The installer creates its Python environment at `/opt/magicmtn/venv`, installs the WebSocket client used for terminal streaming, and sets up the command wrappers in `/usr/local/bin`. [Canonical image definition](../images/canonical/Containerfile) · [Runtime installer](install.sh) · [Python requirements](requirements.txt)
