# Runfader

[Try the browser demo](https://timeofanarchy.github.io/runfader/) · [Compare token counts](#runfader-vs-codex-exec_command) · [Download 0.14.0](https://github.com/TimeOfAnarchy/runfader/releases/tag/v0.14.0) · [VS Code Marketplace](https://marketplace.visualstudio.com/items?itemName=timeofanarchy.runfader) · [Connect an agent](#connect-a-coding-agent) · [Reference](docs/reference.md)

Runfader is a local process manager for your terminal, VS Code and coding agents. See who started a dev server, follow its logs, check CPU and memory, and stop the exact run you selected.

**Keep a preview after the agent disconnects.** In this example a test MCP client starts a preview and a watcher, both set to stop with the session. Choose **Take over** on the preview before disconnecting. The watcher stops. The same preview still returns HTTP 200 on the same port, with the same PID.

[![Taking over a temporary web preview in the VS Code process map. The watcher stops on disconnect and the preview stays up.](docs/media/keep-preview.gif)](https://timeofanarchy.github.io/runfader/media/keep-preview.mp4)

[Watch the 18-second recording](https://timeofanarchy.github.io/runfader/media/keep-preview.mp4) · [Try both outcomes in your browser](https://timeofanarchy.github.io/runfader/)

Runfader tracks processes started through its CLI, extension or MCP server. Existing terminals stay under their original launchers. Use a regular terminal for programs that need interactive stdin.

## Try it from a shell

The standalone archive includes the terminal dashboard, CLI and MCP server. Extract it and run the demo from the extracted folder. You only need the executable.

| Platform | Download | Try the demo |
| --- | --- | --- |
| Windows x64 | [ZIP](https://github.com/TimeOfAnarchy/runfader/releases/download/v0.14.0/runfader-windows-x86_64.zip) | `.\runfader.exe tui --demo` in PowerShell |
| Linux x64, glibc 2.31 or newer | [tar.gz](https://github.com/TimeOfAnarchy/runfader/releases/download/v0.14.0/runfader-linux-x86_64.tar.gz) | `./runfader tui --demo` |

Press **3** to view the groups, **Enter** to review stopping `dev`, then **y** to apply. The worker stops and the preview stays up for `review`. Press **1**, then **h** to check the HTTP response. **q** cleans up the temporary project.

[![Terminal demo showing a shutdown plan and the surviving preview's health check.](docs/media/terminal-demo.gif)](https://timeofanarchy.github.io/runfader/media/terminal-demo.mp4)

[Watch the 19-second recording](https://timeofanarchy.github.io/runfader/media/terminal-demo.mp4) · [See a seven-process project](docs/media/dashboard.png) · [Keyboard shortcuts](docs/reference.md#terminal-dashboard)

For everyday use, put `runfader` on your PATH and open a project folder.

```sh
runfader tui
```

Press **t** for project tasks, **:** to enter a command or **Enter** on a process to expand its log. Press **a** to take over an agent run. In a regular project, **q** detaches and leaves services running under their existing lifetime rules.

## Try it in VS Code

Search for **Runfader — Agent Task Console** by **TimeOfAnarchy** in Extensions or install the published Marketplace version from a terminal.

```sh
code --install-extension timeofanarchy.runfader
```

For the exact 0.14.0 build, choose **Extensions: Install from VSIX…** and select the package for the workspace host. Both packages include the native executable.

[Windows x64 VSIX](https://github.com/TimeOfAnarchy/runfader/releases/download/v0.14.0/runfader-win32-x64-0.14.0.vsix) · [Linux x64 VSIX](https://github.com/TimeOfAnarchy/runfader/releases/download/v0.14.0/runfader-linux-x64-0.14.0.vsix)

1. Choose **Runfader: Get Started** for an interactive walkthrough with a real preview and a worker.
2. Open a trusted folder and select **Runfader** in the Activity Bar. **Run a task…** discovers VS Code tasks, package scripts, Python entry points, Makefile targets and Docker Compose services.
3. Choose **Open All Projects Map** to compare projects in the same profile across windows on one host. Select a service to see its owner, logs, resource usage and dependencies.

[View the multi-project map](docs/all-projects.png) · [Task discovery](docs/reference.md#automatic-task-discovery) · [CPU and memory](docs/reference.md#cpu-and-memory)

## Connect a coding agent

Choose one setup method for each client in a trusted project. Runfader can run programs with your local permissions and send logs to the MCP client. The selected folder scopes process tracking. It provides no sandbox.

| VS Code command | CLI equivalent | Project file |
| --- | --- | --- |
| **Runfader: Connect Codex** | `runfader connect codex` | `.codex/config.toml` |
| **Runfader: Connect Claude Code** | `runfader connect claude` | `.mcp.json` |

Reopen the client in that folder and approve the server if prompted. Review the machine-specific paths before committing. Connect again after an upgrade to select the new executable.

For clients that support binary MCP bundles, install the [0.14.0 MCPB](https://github.com/TimeOfAnarchy/runfader/releases/download/v0.14.0/runfader-0.14.0.mcpb) and select **Trusted project folder**. For other clients, use **Runfader: Copy MCP Configuration** or [configure stdio manually](docs/reference.md#agents).

Try asking your agent *“What tasks can I run here? Start the web preview and tell me which port it opens.”* Use the same project root in all clients to share run IDs and logs.

## Keep agent responses short

Use [`check`](docs/reference.md#compact-agent-workflows) for one-off tests. It returns a run ID and exit code, plus a short excerpt on failure. Use the ID to retrieve more of the retained log. For a stack, `up` with `wait` can report the first failure in one request. Use `wait_group` for an existing group.

```sh
runfader check -- npm test
runfader summary
```

### Runfader vs Codex exec_command

Finding one failed assertion in 120 lines took **64 tokens with Runfader** and **1,585 with full shell output**. A PowerShell filter that knew the error prefix used **53**. Runfader keeps the log locally so the agent can look up more context by run ID.

| Synthetic task | `exec_command` full | `exec_command` filtered | Runfader MCP |
| --- | ---: | ---: | ---: |
| Find the failure in 120 lines | 1,585 | 53 | 64 |
| Find the failure in 8 lines | 129 | 53 | 64 |
| Check a one-line success | 25 | 36 | 44 |
| Identify the failed worker out of 9 | 1,927 | 52 | 77 |

Each cell is the median token count for one request plus its result over five runs (Runfader 0.14.0, Windows, `o200k_base`). Plain shell was cheapest for one passing test. The filter keeps only lines starting with `ERROR` and preserves the exit code. Counts exclude session setup, client wrappers and model reasoning. Loading all Runfader tool definitions and instructions separately would add 2,227 tokens.

[Interactive comparison](https://timeofanarchy.github.io/runfader/#tokens) · [Method and reproduction steps](docs/reference.md#runfader-vs-codex-exec_command) · [All five runs](docs/token-results.json)

## Working with several agents

- **Reserve a process** with a pin. Agents can inspect it, but only a developer can stop or restart it.
- **Keep an agent's preview** with **Take over** or `runfader adopt RUN_ID`. The process keeps its PID and log. Its dependencies keep their existing owners.
- **Clean up a session** with `stop_with_session` on temporary launches or `runfader stop-agent-runs --owner SESSION_ID` for an unpinned session.
- **Share a stack** by declaring dependencies in `runfader.json`. Use `runfader down dev --plan` to see which runs will stay up for other groups.

## Understand a running project

```sh
runfader ps --active-only
runfader explain api
runfader health api
runfader stats api
runfader doctor
```

[Service groups](docs/reference.md#groups-and-dependencies) · [Readiness and retries](docs/reference.md#readiness-and-automatic-retries) · [Log filters](docs/reference.md#waiting-and-diagnosing-runs) · [Shutdown rules](docs/reference.md#stopping-a-service) · [Build from source](docs/reference.md#build-from-source) · [MIT license](LICENSE)
