# Runfader

[Install in VS Code (Windows x64)](https://marketplace.visualstudio.com/items?itemName=timeofanarchy.runfader) · [Download the CLI](https://github.com/TimeOfAnarchy/runfader/releases/latest) · [Connect an agent](#connect-a-coding-agent) · [Reference](docs/reference.md)

Runfader is a local process manager for VS Code and coding agents. When Codex or Claude Code starts a dev server through Runfader, you can see which session started it, why it's running, and what it's printing. You can stop it from the sidebar or take it over to keep it running after the agent disconnects.

## Try it in VS Code

On Windows x64, open **Extensions** (`Ctrl+Shift+X`), search for `Runfader`, and install **Runfader — Agent Task Console** by **TimeOfAnarchy**. You can also install it from a terminal.

```sh
code --install-extension timeofanarchy.runfader
```

The extension includes the executable. Open a trusted project folder and select **Runfader** in the Activity Bar.

1. Choose **Run a task…** and pick an existing task from `.vscode/tasks.json` or select **Enter a shell command…**.
2. Select the run to read its log, or open **Process map** to see what's running.

Want to keep the preview after the agent disconnects? [Watch how **Take over** works (18-second GIF)](docs/runfader-take-over.gif).

![Runfader process map for a checkout project. The dev stack contains a web preview, an API, and a queue worker. The selected worker shows which agent session started it and why.](docs/process-map.png)

For manual installation, download the Windows x64 `.vsix` from the [latest GitHub release](https://github.com/TimeOfAnarchy/runfader/releases/latest) and run **Extensions: Install from VSIX…** in the Command Palette.

## Try it from a shell

The release includes standalone CLI archives for Windows x64 and Linux x86-64 (glibc 2.39 or newer). Extract the archive and put `runfader` on your PATH. The CLI and MCP server both work with VS Code closed.

For a quick test, open a project folder with Python on your PATH and port 8000 free. This serves the current directory on loopback until you stop it.

```sh
runfader run --name preview -- python -m http.server 8000 --bind 127.0.0.1
runfader ps preview
runfader stop preview
```

## Connect a coding agent

The VS Code extension, Rust CLI, and Model Context Protocol (MCP) server share one task catalog per project. You can start a task in the editor and ask Codex or Claude Code to check why it failed. Both see the same run ID and output.

In VS Code, run **Runfader: Copy MCP Configuration** to get the paths for the current workspace. For a client that accepts stdio MCP servers, launch the Runfader executable with `--project <workspace> mcp`.

For **Codex**, put the following in the trusted project's `.codex/config.toml` and replace both paths. On Windows, forward slashes work and the executable name ends in `.exe`.

```toml
[mcp_servers.runfader]
command = "/absolute/path/to/runfader"
args = ["--project", "/absolute/path/to/project", "mcp"]
```

For **Claude Code**, run this once from the project folder, using the same two paths.

```sh
claude mcp add --transport stdio runfader -- "/absolute/path/to/runfader" --project "/absolute/path/to/project" mcp
```

Try asking your agent *“What tasks can I run here? Start the web preview and tell me which port it opens.”* The agent can look up the task, record why it's starting it, and wait for a port or a log line. If the process exits early, it can read just the last few lines.

## Working with several agents

- **Keep a server running.** Pin it in the sidebar. Agents can still inspect it and read its logs. A pin protects it from agent stops and restarts.
- **Clean up after a session.** Ask an agent to use `stop_with_session` for a temporary preview, or use **Stop Agent Runs** to stop unpinned agent processes in the project.
- **Bring up a stack.** Define services and dependencies in `runfader.json`. The process map shows their launch order and which services are running. [Services and dependencies](docs/reference.md#groups-and-dependencies)

## Understand a running project

Select a run on the process map to see its groups, dependencies, owner and retry count. **Check health** tests the configured local endpoint. **Review shutdown…** shows which processes will stop and which other groups still need them.

```sh
runfader ps --active-only
runfader explain api
runfader health api
runfader down dev --plan
runfader doctor
```

To keep a preview after the agent disconnects, choose **Take Over Agent Run…** or run `runfader adopt RUN_ID`. This preserves the running process, pins it and retires its session and time limits. You can then stop the other runs from that session with `runfader stop-agent-runs --owner SESSION_ID`.

Services can opt into [HTTP readiness and bounded retries](docs/reference.md#readiness-and-automatic-retries). Both are disabled by default.

Runfader tracks processes launched through its sidebar, CLI, or MCP server. Existing terminals stay with the program that launched them. Interactive tasks that need keyboard input still belong in a terminal.

[Log filters and readiness checks](docs/reference.md#waiting-and-diagnosing-runs) · [Shutdown rules](docs/reference.md#stopping-a-service) · [Build from source](docs/reference.md#build-from-source) · [MIT license](LICENSE)
