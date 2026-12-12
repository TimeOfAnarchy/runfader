# Runfader

[Install in VS Code](https://marketplace.visualstudio.com/items?itemName=timeofanarchy.runfader) · [Download the CLI](https://github.com/TimeOfAnarchy/runfader/releases/latest) · [Terminal dashboard](#try-it-from-a-shell) · [Connect an agent](#connect-a-coding-agent) · [Reference](docs/reference.md)

Runfader is a local process manager for the terminal, VS Code and coding agents. When Codex or Claude Code starts a dev server through Runfader, you can see which session started it, why it's running, and what it's printing. You can stop it or take it over to keep it running after the agent disconnects. The standalone executable works without an editor.

## Try it in VS Code

Open **Extensions** (`Ctrl+Shift+X`), search for `Runfader`, and install **Runfader — Agent Task Console** by **TimeOfAnarchy**. You can also install the published version from a terminal.

```sh
code --install-extension timeofanarchy.runfader
```

For manual installation, use **Extensions: Install from VSIX…** with the matching `linux-x64` or `win32-x64` package from [Releases](https://github.com/TimeOfAnarchy/runfader/releases) or [build it locally](docs/reference.md#build-from-source). Each VSIX includes the native executable.

1. Run **Runfader: Get Started** from the Command Palette. **Try the Live Demo** starts a web preview and a worker in a temporary project. Stop one group, then check that the other group still has the same server. Close the demo to clean up.
2. Open a trusted project folder and select **Runfader** in the Activity Bar. **Run a task…** lists VS Code tasks, package scripts, Python entry points, Makefile targets and Docker Compose services. [See how discovery works](docs/reference.md#automatic-task-discovery).
3. Select a run to read its log. Open **Process map** to see its dependencies, CPU usage and memory. Choose **All projects** to see services in your other VS Code windows too.

Want to keep the preview after the agent disconnects? [Watch how **Take over** works (18-second GIF)](docs/runfader-take-over.gif).

![Two example projects in the Runfader process map. The selected checkout API shows live CPU and memory charts, its agent session and the reason it started.](docs/all-projects.png)

## Try it from a shell

Standalone CLI archives are available for Windows x64 and Linux x86-64 with glibc. Check the release notes for the minimum glibc version. Extract the archive and put `runfader` on your PATH. The CLI and MCP server both work with VS Code closed.

With Runfader 0.14 or newer, try an isolated web preview and worker first.

```sh
runfader tui --demo
```

Press **3** to view the groups, **Enter** to review stopping `dev`, then **y** to apply. The preview stays up for `review`. Press **1**, then **h** to check it. **q** cleans up the demo.

In your own project use `runfader tui`. Press **t** to pick a task or **:** to enter a command. Select a process with the arrow keys and press **Enter** for its log. **q** leaves ordinary services running. [Keyboard shortcuts](docs/reference.md#terminal-dashboard)

![Runfader in a terminal showing seven services in an example project, a selected checkout API, CPU and memory history, and live HTTP requests.](docs/terminal.png)

For a single command, `runfader check -- npm test` returns the exit code and a short failure excerpt. Use `runfader summary` for current runs and failures. Both commands support `--json`.

You can also start a service directly. This example serves the current directory on loopback with Python on your PATH and port 8000 free.

```sh
runfader run --name preview -- python -m http.server 8000 --bind 127.0.0.1
runfader ps preview
runfader stats preview
runfader stop preview
```

## Connect a coding agent

The terminal dashboard, VS Code extension and Model Context Protocol (MCP) server share one task catalog per project. You can start a task from your shell and ask Codex or Claude Code to check why it failed. Both see the same run ID and output.

For one-off tests, ask the agent to use `check`. For a group of workers, `up` with `wait` can report the first failure in a single call. Full logs remain available by run ID. [Compact responses and token measurements](docs/reference.md#compact-agent-workflows)

In a trusted project, choose the command for your client. If you have several folders open, select the one the agent will use.

| VS Code command | CLI equivalent | Project file |
| --- | --- | --- |
| **Runfader: Connect Codex** | `runfader connect codex` | `.codex/config.toml` |
| **Runfader: Connect Claude Code** | `runfader connect claude` | `.mcp.json` |

Reopen the client in that project and approve the server if prompted. Both files contain absolute paths for this machine. Review them before committing. Connecting again after an upgrade updates the Runfader executable used by the client. [Setup details and conflict handling](docs/reference.md#agents)

**For clients that install MCP bundles**, open the [Runfader MCPB file](https://github.com/TimeOfAnarchy/runfader/releases/download/v0.13.0/runfader-0.13.0.mcpb) in the client and select a trusted project folder. It includes the Windows x64 and Linux x64 executables. Skip this step if that client is already connected to the project. The server runs commands with your local permissions. [Bundle setup](docs/reference.md#mcp-bundle)

Try asking your agent *“What tasks can I run here? Start the web preview and tell me which port it opens.”* The agent can look up the task, record why it's starting it, and wait for a port or a log line. If the process exits early, it can read just the last few lines.

### Manual setup

For other stdio clients, **Runfader: Copy MCP Configuration** copies the JSON definition. You can also launch the executable with `--project <workspace> mcp`.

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

## Working with several agents

- **Find a busy process.** Choose **Runfader: Open All Projects Map** to compare projects in the same VS Code profile on one host. Select a service to see its [live CPU and RAM charts](docs/reference.md#cpu-and-memory).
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
