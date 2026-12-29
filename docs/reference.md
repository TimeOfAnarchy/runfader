# Runfader reference

[Installation and quick start](../README.md) · [Interactive example](https://timeofanarchy.github.io/runfader/) · [Short videos](https://timeofanarchy.github.io/runfader/#watch)

## Terminal dashboard

Run `runfader tui` (alias `runfader ui`) from a trusted project, or choose the folder with `runfader --project PATH tui`. Runfader 0.14 includes the dashboard in the same Windows and Linux executables as the CLI. It reads the same run IDs and logs as VS Code and MCP. It tracks only processes started through Runfader. The program running inside a task has non-interactive stdin.

Use `runfader tui --demo` to try an isolated example. It starts an HTTP preview on a free loopback port and a worker, with two groups sharing the preview. Select **Groups**, review the plan for `dev` and confirm it. Only the worker stops. Quitting the demo stops its remaining processes and removes the temporary project. Its processes also expire after ten minutes.

![Seven services in Runfader with a live HTTP log for the selected API.](media/dashboard.png)

| Key | Action |
| --- | --- |
| **1** / **2** / **3** / **4** | Switch between live processes, tasks, recorded groups and history. **Tab** cycles views. |
| **↑** / **↓** or **k** / **j** | Select an item. **/** filters the current view, **Esc** clears the filter. |
| **t** then **Enter** | Run a catalog task. Supply text, choose an option with the arrow keys or enter a file path if requested. |
| **:** | Review a command for PowerShell on Windows or `/bin/sh` on Linux. It runs in the project root. Available outside the demo. |
| **Enter** on a process | Expand its log. **PgUp** pauses the tail, **PgDn** scrolls forward and **End** resumes following. |
| **s** / **f** / **r** | Request shutdown, force stop the tree or restart. Confirm with **y**, cancel with **n** or **Esc**. |
| **p** / **a** / **h** | Toggle a pin, take over an agent run or check its configured health probe. |
| **g** then **Enter** | Review a group shutdown, including shared services. Confirmation checks the original plan token. |
| **F5** / **?** / **q** | Refresh, show shortcuts or detach. In a normal project, closing the dashboard leaves the service lifetimes unchanged. |

Use a terminal at least 46 columns by 14 rows. Narrow terminals stack the panels. The dashboard samples about every 1.5 seconds and shows up to 500 log lines from the newest 32 KiB. Use `runfader logs RUN_ID` for more output. For a plain, non-interactive snapshot, use `runfader tui --once`. Use `runfader summary --json` for scripts.

The dashboard rechecks live runs on each refresh and can reuse completed records for up to 30 seconds. Press **F5** to reread the history and selected log. Control commands always check the current run record.

## VS Code sidebar

[Install the published version from the Visual Studio Marketplace](https://marketplace.visualstudio.com/items?itemName=timeofanarchy.runfader) or run `code --install-extension timeofanarchy.runfader`. For a particular version, use the Windows x64 or Linux x64 VSIX for the host running the workspace extension. For example, a WSL workspace needs the Linux binary and the project's tools inside WSL. The [quick start](../README.md#try-it-in-vs-code) covers manual installation.

**Runfader: Get Started** opens a walkthrough. Choose **Try the Live Demo** to open a private temporary project without writing to your workspace. Start Dev stack, share its web preview with Review and inspect the shutdown plan. Applying it stops the worker. Check the original preview PID and its HTTP health endpoint, then stop Review. You can cancel the plan and repeat the step. Closing the demo tab stops its runs and removes its temporary project. Both processes also expire after ten minutes in case the editor exits unexpectedly.

Open a trusted project folder and select **Runfader** in the Activity Bar. **Run a task…** lists workspace tasks, detected provider tasks, named services, discovered scripts and a shell command entry. Pick a task to run it under the native supervisor. **Process map** opens the live graph. Select a node to see who launched it, follow its output, restart it or stop it. The sidebar keeps previous generations and their logs.

**Current runs** shows live processes. **Run history** groups past runs by task, newest first. Expand a task to see when each run ended and open its own log. Failed runs show their exit code inline. For a stopped run, hover over the row to see its recorded exit code. The trash button beside **Run history** previews how many runs and logs can be deleted from that project.

The status bar shows active runs and failures across open project folders. Click it to open the run list. A newer run with the same name or an explicit restart clears the older generation from the failure count. Unnamed commands match by working directory and exact arguments. Lost supervisors stay visible until resolved. **Open log** in a failure notification opens that generation's output, even after a restart. Opening a project with old failures updates the count silently. If file notifications are unavailable, the extension polls the process store and retries the watcher.

Give MCP `run`, `run_task`, `up` or `restart` a short `reason`, such as `"e2e for login fix"` (one line, up to 240 characters). The sidebar and process map show the client, session and reason. Runfader assigns each MCP connection a public `owner` ID. Reconnecting creates a new ID. Reusing a running service preserves its original attribution. Restart records the caller and their new reason on the new generation. CLI agents can supply their own stable session label, for example `runfader --agent --session login-qa run-task check --reason "verify login fix"`. Older runs and CLI launches without a session label can have no owner ID.

An agent session owns its running generations, including persistent runs after it disconnects. Another agent can inspect, wait on or reuse a service. To stop or restart it, or take down a group containing it, send `override_lease: true` and a short `reason`. For example, MCP `stop` accepts `{"target":"RUN_ID","override_lease":true,"reason":"Release the preview port after e2e"}`; the run follows its normal shutdown rule. For immediate termination, `stop` accepts `force: true` with a reason. CLI agents can use `--agent --session NAME --override-lease --reason TEXT` with `stop`, `restart` or `down`. Pins always take precedence over agent requests. Human controls and runs without an identified agent owner retain their previous behavior.

The original run keeps its launch attribution. Its history tooltip and MCP `ps` with `detail:true` show accepted cross-session requests in `lease_history`, including the action, timestamp, caller and reason. A restarted generation belongs to the restarting session. Runfader 0.8 or later enforces leases in the client executing the control command.

**Stop Agent Runs** in the process map or the sidebar toolbar requests shutdown for every unpinned agent run in the selected project, including agents' group members. Each supervisor follows the run's configured shutdown policy. Pinned runs and runs launched by a developer keep running. The CLI equivalent is `runfader stop-agent-runs`. Choose **Stop Runs by Agent Session…** or add `--owner SESSION_ID` to target the exact public owner from `ps`. These controls also cancel pending agent restarts in scope. Review the selected session before stopping shared processes. Use a group shutdown plan when sharing services across groups.

### Keeping a preview after a session

Choose **Take Over Agent Run…** or use `runfader adopt RUN_ID` while the process is running. It keeps its ID, PID and log, becomes a pinned human run and is treated as independent by group teardown. The original owner, client, lifetime and takeover time are available under `adopted`. Unpinning later permits agent control without restoring the old expiry. Take over any prerequisites you also need. A normal pin alone still defers expiry until you unpin.

Adoption and session cleanup are developer actions. Agents cannot adopt or remove pins. For an older temporary supervisor that cannot honor adoption, keep it pinned or relaunch it with the current binary. Use the same version across clients when relying on the new controls.

### Diagnostics

- **Explain Run…**, `runfader explain NAME_OR_ID` and MCP `explain` with `target` show the owner, reason, groups, configured dependencies, transitive consumers, runtime links and effective shutdown settings. The dependency list comes from the current manifest. Recorded groups refer to actual generations. Use a group name to include its shutdown plan.
- **Diagnose Project**, `runfader doctor` and MCP `doctor` with no arguments return an inventory, record file sizes and issues such as missing members, invalid configuration, unavailable declared ports on idle services, bad task recipes, lost supervisors and slow shutdowns. Inspect `ok` and `issues` in JSON. The command performs no repair and sends no application requests. Byte totals cover regular files directly inside readable run directories.
- `runfader ps --active-only` and MCP `ps` with `active_only: true` use a local ID cache. The map also caches latest service IDs. Both reread current status, invalidate on project changes and rebuild after 30 seconds or a cache error. Control and cleanup use authoritative records. A corrupt run is reported separately in `doctor`, map warnings and CLI diagnostics. The sidebar retains the last readable view of a failing folder and checks silent supervisors periodically.

Shell and process tasks support workspace paths, environment overrides and ordinary text or choice inputs. Compound tasks run their dependencies in sequence or parallel and share one tracked run and log. Task recipes are retained locally for restart, including explicit environment values. Tasks that need an interactive terminal, custom execution or a background readiness matcher as a dependency require their original runner. Problem matchers and terminal presentation options belong to VS Code's native runner.

The VSIX contains the native executable. For standalone use, extract the CLI archive and put `runfader.exe` on your PATH. Try these commands in a project folder in PowerShell.

~~~powershell
runfader run --name heartbeat -- powershell.exe -NoProfile -Command 'while ($true) { Get-Date; Start-Sleep 2 }'
runfader ps
runfader logs heartbeat
runfader restart heartbeat
runfader stop heartbeat
~~~

`run` takes literal executable arguments after `--`. Use an explicit shell when shell syntax is needed. A repeated launch with the same active name, working directory and arguments returns the existing run. The default project is the nearest ancestor containing `runfader.json` or `.git`, otherwise the working directory. Pass `--project PATH` to select an explicit root. Use the same root in all clients.

## Automatic task discovery

Open **Run a task…**, use `runfader list-tasks` or call MCP `list_tasks`. The catalog reads these declarations in the selected project root on each request. It can do so with VS Code closed. Searching by file name also works, for example `runfader list-tasks --query pyproject.toml`.

| Declaration | Example label | How it runs |
| --- | --- | --- |
| `package.json` scripts | `npm: dev` | `npm run dev`. Runfader checks `packageManager`, then pnpm, Yarn and Bun lockfiles, with npm as the fallback. |
| `pyproject.toml` under `[project.scripts]` | `python: serve` | Calls a `module:function` entry point from the project or `src`. Prefers `.venv`, then `venv`, then `python` on Windows or `python3` on Linux. |
| Python tool declarations | `poetry: lint`, `poe: check` | Runs the declared Poetry, PDM, Poe, Taskipy or default Hatch environment task with its own tool. |
| `GNUmakefile`, `makefile` or `Makefile` | `make: test` | Runs `make -f Makefile test` with the detected file. Static targets and `.PHONY` names are supported. Expansion, includes and pattern rules are skipped. |
| `compose.yaml`, `compose.yml`, `docker-compose.yaml` or `docker-compose.yml` | `compose: web` | Runs foreground `docker compose -f compose.yaml up web` with the detected file and a matching override when present. |

Discovery reads regular files up to 2 MiB each. It never evaluates Make expressions, imports Python modules or runs package managers to enumerate these declarations. A malformed source adds a warning while other sources remain available. Explicit Runfader services, task aliases and `.vscode/tasks.json` entries take priority over a discovered label. Only literal task names are included. Define a VS Code task or service for unusual names and dynamic commands.

Review the command and project before starting a task. For example, `runfader run-task "npm: dev"` runs project code and requires the package manager on the host. A Compose task can start dependent services. Its tracked process is the Compose client. Containers belong to the Docker daemon and may outlive that client. Check their state with Docker before removing a stack.

## Agents

The VS Code extension registers a local MCP server per trusted workspace folder on editors with the MCP provider API. For external clients, run **Runfader: Connect Codex** or **Runfader: Connect Claude Code**. The CLI equivalents are `runfader connect codex` and `runfader connect claude` in the project root. Supply `--project PATH` if you need to choose a different root. This is a developer action.

- **Codex** reads `[mcp_servers.runfader]` in the trusted project's `.codex/config.toml`. Reopen Codex in that project. [Codex project configuration](https://developers.openai.com/codex/config-basic/)
- **Claude Code** reads `mcpServers.runfader` in the project's `.mcp.json`. Restart Claude Code and approve the project server when asked. [Claude Code project scope](https://code.claude.com/docs/en/mcp#project-scope)

Both commands preserve unrelated settings. Save any pending edits first. On a conflict, review the existing `runfader` entry or use manual setup. The connector refuses malformed configuration and symbolic links to the config file. It leaves global client settings and trust decisions alone. Review the absolute paths before sharing project configuration through Git.

Runfader verifies and stores a copy of the executable under `mcp-bin/<sha256>` in the local state directory. This keeps the server available when the editor replaces its extension folder. Connect again to select the new binary after upgrading. Repeating setup with the same version and configuration leaves the file unchanged. Use the same state directory in all clients when overriding `RUNFADER_STATE_DIR`.

**Runfader: Copy MCP Configuration** copies a stdio definition with the installed extension binary and workspace paths. For other clients, use the same command and arguments.

~~~text
command = /absolute/path/to/runfader
args = ["--project", "/absolute/path/to/workspace", "mcp"]
~~~

**Run a task…**, the CLI and MCP use one native project catalog. Ask an agent to find and run a task by name. It calls `list_tasks` (optional `query`, `limit`, `offset`), then `run_task` with the exact `name`. Each returned run ID works with `ps`, `logs`, `wait`, `stop` and `restart`. The CLI equivalents are `runfader list-tasks` and `runfader run-task "task label"`. Named groups also support `plan`, `up` and `down`, and `run` launches ad hoc commands.

The executable reads services, task aliases and `.vscode/tasks.json` directly, including comments, trailing commas and OS overrides. This works with the editor closed. When a trusted VS Code workspace is open, its extension supplies detected provider tasks and workspace settings over an authenticated local connection. Custom terminal tasks show their availability reason. Tasks with declared text or choice inputs accept an `inputs` object keyed by input ID. A task that refers to the active file can receive an explicit `file` from an agent. The catalog rereads project definitions on each request.

Any local stdio MCP client can use the same launch command. In Claude Code, for example, register the executable from your project with `claude mcp add --transport stdio runfader -- "/path/to/runfader" --project "/path/to/project" mcp`. For Codex, use the same executable as `command` and the project arguments as `args` in the project's `[mcp_servers.runfader]` configuration. The optional skill provides CLI examples. [Claude Code MCP setup](https://code.claude.com/docs/en/mcp)

MCP returns short run records. `ps` lists the newest 20 runs by default. Use `target` for a known name or ID, `detail: true` for the original argv and paths, or `limit` and `offset` to browse history. `active_only` filters before paging. Logs default to the last 2 KiB. Use the run ID and `next_cursor` for new output, cursor zero for the beginning, and `max_bytes` (4 through 65536) to change the byte budget. Wait returns the current state after a bounded timeout. The CLI and editor retain full run metadata and their 64 KiB log pages.

The optional CLI fallback skill ships in `skills/runfader/SKILL.md` in the source tree and VSIX. Install that folder in a client's skills directory if it uses the CLI. MCP works independently of the skill.

### MCP bundle

If your desktop client supports binary MCP bundles, install `runfader-0.14.0.mcpb` from the [GitHub release](https://github.com/TimeOfAnarchy/runfader/releases/tag/v0.14.0). The [MCP Registry listing](https://registry.modelcontextprotocol.io/?q=runfader) is `io.github.TimeOfAnarchy/runfader`. Registries and stores can lag the GitHub release. Compare the download with the matching release's `SHA256SUMS` or `packages[0].fileSha256` in that tag's [server.json](../server.json).

Select **Trusted project folder** when prompted. Use the same root as in VS Code to see the same runs. Ask the client to list project tasks to verify the connection. The bundle starts a local stdio server on Windows x64 or Linux x64 with glibc 2.31 or newer. It includes both executables and needs no separate runtime.

Only enable Runfader in a trusted client. Tools can run programs as your user and send log excerpts to the client. The folder selects the project and its run history. It provides no sandbox. If you already connected this client through the VS Code commands, keep that connection or remove it before installing another copy.

### Compact agent workflows

The following tools require Runfader 0.14 or newer. After upgrading, reconnect the client to the new executable and start a fresh MCP session.

| Goal | MCP request | Result |
| --- | --- | --- |
| Run a test | `check` with `{"argv":["node","test.js"]}` | Run ID and exit code, plus a short failure excerpt on error. |
| Run a catalog task | `check` with `{"task":"npm: test","timeout":60}` | Same response. Task inputs and a file path are optional. Use `up` for services and groups. |
| Inspect the project | `summary` with `{}` | Active runs first, then lost supervisors and the latest failures. Returns at most 20 rows by default. Check `omitted` and `unreadable` when present. |
| Watch a running group | `wait_group` with `{"group":"dev","timeout":30}` | Watches the recorded run IDs at entry. Later replacements stay outside that watch. Set `event` to `exit` to match successful exits and stops too. |
| Start and watch | `up` with `{"service":"checks","wait":30}` | Starts the group, then watches those exact runs. Without `wait`, `up` still returns the individual run records. |

`check` accepts exactly one of `argv` or `task`. It waits up to 30 seconds by default. A timeout returns `timeout: true`, the ID and current status. The process continues running. Follow it with `wait`, `logs` or `stop`. The CLI forms are `runfader check -- PROGRAM ARG...` and `runfader check --task LABEL`. The CLI exits with the child code on completion, 124 on timeout or 1 for an interrupted or lost run. Inspect `--json` to distinguish a timeout from a child that exited with 124.

Group watches return `matched`, `timeout` or `all_finished`. The default event is a failure or lost supervisor. As with `wait_any`, all the wait budgets above are in seconds, up to 120. Group startup has its own readiness checks before the wait begins. Neither timeout nor a matched failure stops the other processes.

Short failures prefer up to three error lines from the newest 1 MiB and fall back to a supervisor error or the log tail. The excerpt is capped at 512 bytes plus a possible ellipsis. Use the ID for further diagnosis. Line-mode `logs` omits false `more` and `scan_limited` flags, zero `omitted_long_lines` and unused timestamp metadata. Missing flags mean false.

### Runfader vs Codex exec_command

[Interactive chart](https://timeofanarchy.github.io/runfader/#tokens) · [All five samples and medians](token-results.json) · [Benchmark script](../scripts/token-benchmark.py)

The question is how much text an agent needs to send and receive to learn whether a test passed, or which assertion failed. Each option gets the same synthetic Node.js workload and starts in the project directory. For each task we count one request and its result.

| Task | Codex `exec_command` | Runfader MCP |
| --- | --- | --- |
| Check the exit code after a one-line success | `node check.cjs short` | `check` with the same argument vector |
| Find the failed assertion on line 4 of 8 | `node check.cjs test 8` | `check` |
| Find the failed assertion on line 60 of 120 | `node check.cjs test 120` | `check` |
| Identify a failed worker and its assertion | `node group.cjs` | `up` with `{"wait":10,"service":"checks","reason":"Check cart tests"}` |

The filtered shell run appends ` | Select-String '^ERROR' -Raw; exit $LASTEXITCODE` to each command. This assumes the error format is known in advance. It discards the passing lines and preserves the exit code. The success case needs only that code. Every failing run must return code 1 and the message `cart.test.js:42 expected 3 items, got 2`.

Both group launchers are already configured. They use the same nine commands from `runfader.json`. Each worker prints 15 progress lines and only `job6` fails. The shell launcher waits for all nine. Runfader reports the first failure while other workers can keep running. The benchmark checks the worker name and error, and cleans up its own processes. The counts cover the first answer only. Timing and follow-up log reads are outside the comparison.

#### Counting tokens

For example, the 120-line test sends one of these requests.

```json
{"name":"exec_command","arguments":{"cmd":"node check.cjs test 120"}}
```

```json
{"name":"check","arguments":{"argv":["node","check.cjs","test","120"],"reason":"Check cart tests"}}
```

We tokenize the compact request JSON and the response separately with `tiktoken` and `o200k_base`, then add the counts. For the shell we use `exit_code=N`, a newline and the command output with LF line endings. For MCP we use the exact text of the tool result, including the run ID. Run IDs can change the count slightly. The separate `watch` sample in the JSON checks that `wait_group` can recover the same failure. It is outside the `up` measurement.

These are per-call token counts with the tools available. They exclude tool definitions on both sides, client wrappers, routing prefixes, prompts, model reasoning, caching and billing. Loading the entire Runfader tool list would add 2,190 tokens plus 37 for its instructions in this encoding. For example, saving 1,521 tokens per 120-line check would offset 2,227 extra tokens on the second such check. Against the exact filter there is no saving in these samples. Clients can load tools differently.

#### Reproduce the comparison

Use Node.js, Python 3 and PowerShell 7 (`pwsh`). Run the following from the repository root with the path to an unpacked Runfader executable and a new filename for the report.

```sh
python -m pip install tiktoken==0.14.0
python scripts/token-benchmark.py PATH_TO_RUNFADER --powershell --repeats 5 --report local-results.json
```

The script uses fresh temporary projects and a real stdio MCP server. It replays the shell commands locally, so it needs no Codex account. For the published results we also ran all eight command variants five times through Codex’s native `exec_command`. The 40 normalized token counts matched the local replay. The JSON includes the executable checksum and runtime versions. Omit `--powershell` to measure only unfiltered Node output and MCP. The script fails on unexpected results or if median MCP counts exceed its regression budgets.

### Waiting and diagnosing runs

For startup, call `wait_for` with a run ID and exactly one condition. For example, `{"target":"RUN_ID","pattern":"^ready","cursor":0,"timeout":20}` includes retained output from startup. Omit `cursor` to watch new lines. `{"target":"RUN_ID","port":8000}` waits for a listening socket owned by the run, and `{"target":"RUN_ID","exit":true}` waits for completion. The timeout is in seconds (default 15, maximum 120). The result reports the outcome, current status and matching line or port. On a timeout or early exit it can include a short log tail. Set `tail_lines` to choose its size.

To monitor several tasks, call MCP `wait_any` with `{"ids":["RUN_ID_A","RUN_ID_B"],"timeout":30}`. It watches 1–32 distinct run IDs and returns a single `matched` run on failure or supervisor loss, with a short log tail when available. Set `"event":"exit"` to also match success or a requested stop. Existing terminal states count immediately. If multiple matches are observed in one pass, the first ID in the supplied order wins. A timeout returns `timeout`; if all runs finish cleanly while waiting for failure, the result is `all_finished`. The timeout defaults to 15 seconds, up to 120.

For a Python traceback, try `logs` with `{"target":"RUN_ID","level":"error","lines":24}`. For a specific error, use `grep` with a regular expression and `context` to include neighboring lines. Line mode returns up to 30 lines by default (maximum 100). `since` is an inclusive Unix timestamp in milliseconds, measured when Runfader received the first byte of a line. Older untimed output is skipped for time filtering and flagged with `timestamps_missing`. Tail searches cover the newest 1 MiB. To search older retained output, page forward from `cursor:0`. Lines over 16 KiB are skipped with a count. The original byte cursor and `max_bytes` mode remain available.

`ps` can return `ports`, the TCP listeners observed for the managed process tree on Windows or Linux, and `urls`, loopback HTTP(S) origins found in the most recent 8 KiB of output. A URL can refer to a dependency or an earlier listener. Use `wait_for` with `port` to check current ownership. On Windows, runs launched by older supervisors can report ports for their verified main PID. Launching with 0.6 enables descendant lookup. Query a known process directly with MCP `ps` and `target` or CLI `runfader ps RUN_ID`.

Developers can pin a run from its context menu or with `runfader pin NAME`. MCP and agent-mode CLI operations respect pins. Pins coordinate cooperating local clients. During restart the child inherits its original arguments, directory and complete launch environment, including unset variables. Windows encrypts the private snapshot with user-scoped DPAPI. On Unix the snapshot is a mode-0600 file inside private run storage and may contain credentials. Runs created before 0.4 use the restarting caller’s environment once to establish their first snapshot.

### Temporary agent processes

On MCP `run`, `run_task` or `up`, set `ttl` to a positive number of whole seconds or set `stop_with_session: true`. For example, `{"name":"preview","argv":["node","preview.js"],"ttl":600,"stop_with_session":true}` starts a preview for up to ten minutes and requests shutdown sooner if its MCP connection closes. Both conditions use the run's configured shutdown rule. A worker configured to drain can continue past the deadline while it finishes. The CLI also supports `runfader --agent run --ttl 600 -- node preview.js`.

Session lifetime follows this specific stdio connection, including an unexpected server exit. Two connections using the same client name are independent. The launch response and `ps` show an effective `lifetime` field when a policy is active. Reusing an active run keeps its existing policy. A completed explicit restart creates a persistent successor. Closing the requesting MCP connection during the old generation's drain cancels the pending replacement. Developers can use **Cancel Pending Restart…** or `runfader cancel-restart RUN_ID` during that wait. Cancellation leaves the existing shutdown request in effect. A human pin or a claim by another group defers automatic shutdown. An expired run becomes eligible again when the pin or other claim is released.

## Groups and dependencies

An optional `runfader.json` defines named commands and groups. Choose **Runfader: Edit Services and Dependencies** to open it. The editor and agent edit the same file. For example, in a Node project with an API and worker:

~~~json
{
  "services": {
    "api": { "argv": ["node", "api.js"], "ports": [3000], "ready_tcp": 3000 },
    "worker": { "argv": ["node", "worker.js"], "depends_on": ["api"] },
    "dev": { "depends_on": ["worker"] }
  }
}
~~~

`runfader plan dev` prints dependency order without starting services. `up dev` starts missing commands and reuses matching active runs. A service can set `cwd` relative to the project. The optional `ready_tcp` check waits up to ten seconds for a listener on IPv4 loopback. When the service reserves that port, Windows and Linux also verify that its process tree owns the listener. Without a probe, dependents proceed when the executable has started.

You can inspect or stop individual runs while a group waits for readiness. Before launching dependents, Runfader checks that the same prerequisites are still available. Reopening an active service from the task picker or MCP catalog checks its command, working directory and requested ports.

`down dev` stops exclusively owned runs in reverse order. It keeps independently launched runs and services shared with another active group. An explicit restart transfers group ownership to the new generation. If startup fails partway, inspect the recorded runs and use `down` to stop the part that started.

### Review a group shutdown

`runfader down dev --plan` previews exact run IDs in shutdown order and the reason for each action. `stop` applies the normal policy, `recover` retires a lost run whose process is gone, `finished` releases an old membership, and `shared` or `independent` leaves a process running. A `blocked` step prevents the initial teardown. Human controls can stop pinned runs. An agent's preview respects its lease and pin restrictions.

The map and the command palette show a confirmation dialog using this plan. In the CLI, run `runfader down dev --expect TOKEN` with the preview token. In MCP, call `down` with `{"service":"dev","plan":true}`, review `steps` and `can_apply`, then send `{"service":"dev","expect":"TOKEN"}`. Use the same lease options in both calls. The token checks for changes and grants no additional privileges.

If the initial plan has changed, no stop requests are issued. If a previously shared service becomes exclusive during a long drain, the guarded operation stops before touching that additional generation. Already completed stops stay in effect. Preview the remaining group again. Plain `down` remains available for scripts and checks the last owner as each dependency is reached.

### Readiness and automatic retries

This example expects an API listening on IPv4 loopback port 3000 and serving an HTTP health check. The worker starts once the probe succeeds.

```json
{
  "services": {
    "api": {
      "argv": ["node", "api.js"],
      "ready_tcp": 3000,
      "ready_http": { "path": "/health", "status": 200 },
      "restart_on_failure": { "max_retries": 3, "delay_ms": 1000 }
    },
    "worker": { "argv": ["node", "worker.js"], "depends_on": ["api"] }
  }
}
```

`ready_http` requires `ready_tcp` and automatically reserves that port. On Windows and Linux Runfader checks for an exclusively owned listener, then sends a plain HTTP GET to the configured path on `127.0.0.1`. Use a read-only endpoint. Probes carry no credentials and never follow redirects. They check the first HTTP/1.x status line, up to 1 KiB with a 500 ms response budget. The default expected status is 200. A path must begin with a single slash. The ten-second startup budget also applies to crossfade candidates on their alternate port.

**Check Service Health…**, `runfader health RUN_ID` and MCP `health` with `target` repeat the launch-time check on demand. The result separates process `status` from `ready`. Without a configured probe, `ready` is null. A failed check is an observation and does not trigger a restart. **Open in browser** rechecks the verified loopback HTTP origin. Reusing an existing generation keeps its launch-time settings. Stop and launch again after changing the probe or retry configuration.

`restart_on_failure` applies only to explicitly configured persistent processes. Omit it for migrations and other one-shot commands. An empty object enables three retries with delays of 1, 2 and 4 seconds. Set `max_retries` from 1 through 10 and `delay_ms` from 100 through 60000. Each delay doubles up to one minute. The budget covers the whole run, including failures separated by a successful start.

Only an unexpected unsuccessful child exit starts a retry. The supervisor retires the previous process tree before trying again and keeps the same run ID, log, session, group claims and port reservations. The PID changes. During the delay the status is `starting`, the PID is empty and `recovery.next_retry_ms` shows the next attempt. `recovery.retries` and `last_exit_code` describe previous attempts. Use a fresh byte cursor for log matches after a retry. A terminal failure is visible to `wait_any` once the budget is exhausted. An explicit restart starts a new generation with a fresh budget.

Manual stop and a human pin suppress pending retries. Temporary runs with a TTL or a session lifetime skip retries. Crossfade services cannot enable this setting. Successful exits, initial spawn failures, uncertain tree cleanup and supervisor loss never trigger recovery. Automatic retries do not restart dependent services.

### Crossfade restart

For a service that can safely run two copies, give it two different TCP ports in `runfader.json`. Its command must listen on the port supplied in the `PORT` environment variable.

```json
{
  "services": {
    "api": { "argv": ["node", "api.js"], "ready_tcp": 3100, "crossfade_port": 3101 }
  }
}
```

Launch with `runfader up api`. Select **Crossfade** on the running service, call MCP `crossfade` with `{"target":"api"}`, or run `runfader crossfade api`. On Windows and Linux, Runfader gives the successor up to ten seconds to open its own IPv4 loopback listener. On success the name and group memberships switch to the new run and the old run follows its shutdown rule. A failed attempt leaves the old run serving. Agent leases and human pins apply.

The active port alternates on each crossfade. Read `crossfade.port` from the result or `ps api`. Clients that require a fixed public port need a separate router. Existing connections can finish according to the old service's shutdown behavior.

### Reserving TCP ports

Declare the port numbers a process will bind in its service's `ports` array. For a one-off preview, use `runfader run --name preview --port 3000 -- npm run dev` or pass `"ports": [3000]` to MCP `run`, `run_task` or `up`. A group declares ports on its individual processes. Configure the underlying application to listen on the same ports.

Runfader checks for existing IPv4 and IPv6 listeners before launch. Concurrent runs sharing a Runfader state directory compete for the same reservation, including runs in different workspaces. The supervisor holds the reservation through shutdown, even while the application has yet to bind. Restarts use the original port declaration. External programs can still take a free port after the check.

In `ps`, `reserved_ports` shows the run's declaration and `ports` shows its observed listeners. Use `wait_for` with `port` to verify that a process has started listening. To change the ports of an existing service, edit its declaration, stop it, then launch it again with `up`.

## Process map

Open **Process map** in VS Code, call MCP `map` with `{}`, or run `runfader graph --json` to read the same native snapshot. Each dependency edge points from a service or group to its prerequisite. Follow a node's `run.id` when requesting logs or controlling that generation. A map works without an open editor or a manifest.

Choose **All projects** on a project map or run **Runfader: Open All Projects Map**. The combined view groups folders into separate rows, including trusted folders open in other windows with Runfader on the same host, VS Code profile and local state directory. Use the project selector to focus on one folder. Duplicate names include paths. Node actions use the selected folder and run ID. **Stop agent runs** always targets one project. Use the project's own window to connect an agent or pick a new task.

Open folders are announced in the extension's local profile storage and checked over loopback. A closed window drops out of the combined map. Its persistent services continue running. Reopen that folder to manage them again. CLI and MCP maps stay scoped to their project.

### CPU and memory

The sidebar and map sample active processes about every 2.4 seconds while visible. Select a process on the map for the latest 24 samples. The charts stay in memory. A new run or PID starts a fresh chart.

VS Code reuses a local `runfader observe` process per project for logs, activity checks and metrics. It exits after five seconds without requests or when the extension disconnects. Closing the color log stops its subscription. Activity checks can continue while managed processes are running, even with the sidebar hidden.

Use `runfader stats` for all active runs in one project or `runfader --json stats api` to inspect one name or run ID. MCP `stats` accepts `{}` or `{"target":"RUN_ID"}`. One request takes two readings about 250 ms apart.

- `cpu_percent` sums user and kernel CPU time across the managed process tree. 100% means one logical CPU. A multi-threaded service can exceed 100%.
- `rss_bytes` sums resident memory on Linux or working sets on Windows. Shared pages can be counted more than once. `processes` is the number of observed members. The Runfader supervisor is excluded.
- `partial: true` or **≈** marks an incomplete sample, for example when a child exits between readings. Missing counters appear as `null` or a dash. Docker container memory is outside the Compose client's process tree.

The diagram uses the dependency graph from `runfader.json` and current supervisor records. Solid connections lead from a group or service on the left to its dependencies on the right. Group counts include its distinct running processes. Running indicates process liveness. Standalone active runs appear alongside the manifest. History is available in the sidebar.

![Two project folders in the same process map with resource readings.](all-projects.png)

[Watch a preview survive a session disconnect.](https://timeofanarchy.github.io/runfader/media/keep-preview.mp4)

An agent or developer can add an optional `runfader.map.json` beside the manifest. Each node key is a service or group ID. A task alias routes the exact picker label through the same named service. Dashed links describe a runtime relationship such as a worker calling an API. They have no effect on launch order. The editor reloads both files on save.

~~~json
{
  "nodes": {
    "api": { "label": "API", "task": "dev:api" },
    "worker": { "description": "Processes background jobs" }
  },
  "links": [
    { "from": "worker", "to": "api", "label": "Fetches job details" }
  ]
}
~~~

## Local runtime

### Stopping a service

To stop one process in VS Code, choose **Runfader: Stop Run** from the Command Palette and select its run. The stop button on a sidebar row targets that exact run. Starting the parent group again also starts missing dependencies.

**Stop** asks a service to shut down. The panel shows **Stopping…**, elapsed time and live logs. MCP `stop` returns the run ID and current status immediately. Use `wait` on that ID for completion. **Force stop** terminates the process tree, including a pending shutdown command. In MCP use `stop` with `{"target":"RUN_ID","force":true}`. Both actions respect human pins. The CLI waits for completion by default. Use `runfader stop RUN_ID --no-wait` to return immediately, or add `--force` to terminate the tree.

A file watcher can use the default rule. Its supervisor sends Ctrl+C in its private Windows console or SIGTERM to the Unix process group, gives the tree up to three seconds to exit, then terminates any remaining processes. A worker can use the same signal and finish its current job with unlimited time.

~~~json
{
  "services": {
    "watcher": { "argv": ["node", "watch.js"] },
    "worker": {
      "argv": ["node", "worker.js"],
      "shutdown": { "force_after_ms": "never" }
    }
  }
}
~~~

Set `shutdown.force_after_ms` to a nonnegative integer for a service-specific deadline. Zero requests an immediate force stop. The default comes from `RUNFADER_STOP_GRACE_MS` (0–30000 ms, normally 3000). With `"never"`, elapsed time is informational and force remains available.

If a service has its own shutdown command, set `shutdown.argv`, for example `["node", "scripts/request-drain.js"]`. Runfader invokes the executable once with literal arguments, the service directory and its saved launch environment. The command receives `RUNFADER_RUN_ID` and `RUNFADER_PID` for targeting the instance. Its output joins the run log. A launch failure or nonzero exit is visible in run details. The policy still controls escalation. Write the command to request shutdown and exit. Completion requires the managed tree, including the command, to exit.

Each generation keeps its launch-time rule. Restart waits for the old tree to finish, then snapshots the matching manifest service's current rule for the next generation. Group shutdown waits for dependents before stopping their dependencies. Other runs and force controls stay available during the wait. Older live supervisors retain their original behavior and gain force control on their next launch. Run details record `stop_method` as `graceful`, `forced` or `recovered`. A normal foreground exit also ends its managed children. Programs run with non-interactive stdin.

After a supervisor crash, `stop`, `restart` and a new named launch check the recorded child before releasing ownership. Windows checks PID and process creation time. Linux also checks the process group. A legacy record with a live, unverifiable PID remains protected. Pins continue to apply.

Per-workspace records and raw stdout/stderr live under the user's local application data. `RUNFADER_STATE_DIR` overrides the parent folder. Logs retain the current segment and its predecessor. Each defaults to 4 MiB. Set `RUNFADER_LOG_SEGMENT_BYTES` before launch to choose a segment size from 4 KiB to 64 MiB. `runfader logs` preserves ANSI, `--plain` strips terminal commands, and MCP returns plain text. Cursors count raw bytes across rotation. When requested bytes have expired, the response supplies `truncated_before` and resumes at the oldest available byte. In VS Code choose **Open Color Log** on a run for a read-only color viewer.

On launch, at most once per minute, Runfader keeps the newest 100 eligible completed runs per project, including older records without an environment snapshot. Set `RUNFADER_HISTORY_LIMIT` to change the count. For a cleanup preview, run `runfader prune --keep 100`. Add `--apply` to clean up. The editor deletes only IDs from its confirmed preview and checks eligibility again. Active, lost, pinned and group-owned records are protected. Named lookup uses a per-workspace index and can discover records from earlier versions.

If a reader temporarily blocks rotation, Runfader defers retiring the old archive. If storage remains unavailable the supervisor continues draining the child's pipes and bounds disk usage. Output can be lost. The `log_warning` field includes the number of dropped bytes when diagnostics can be written. After writing resumes the log includes a gap marker. Cursors count stored bytes including that marker. Missing optional indexes do not stop the child. Keep external audit logs separately when lossless capture is required.

An unresponsive state file does not override the shutdown deadline or skip the shutdown hook. A final receipt can preserve the outcome if the main file is still busy. A damaged history entry stays protected while healthy runs remain accessible. Bulk stop reports skipped records. Pruning a task's last retained run also retires its unreferenced recipe when all run records can be read. Old recipes that were already unreferenced are left untouched.

## Build from source

### Linux x64

Install stable Rust and a C linker. Building just the CLI and MCP server requires `cargo build --release --locked` in the repository root. The executable is `target/release/runfader`. For the extension and tests use Node.js 22 or newer, npm, Python 3 and GNU Make.

~~~sh
cargo build --release --locked
cargo fmt --check
cargo clippy --all-targets --locked -- -D warnings
cargo test --locked
node --test tests/*.test.cjs
bash scripts/package-linux.sh dist/linux
~~~

The script writes a `linux-x64` VSIX and a standalone tar archive. Choose a fresh output directory for each build. The required glibc version depends on the build toolchain. Build against the oldest glibc you intend to support and verify the resulting executable on that runtime.

For an extension host check, unpack the VSIX with executable permissions preserved. Run `node scripts/test-platform.cjs /path/to/VSCode-linux-x64/code /path/to/unpacked/extension` in a graphical session or under Xvfb. The test uses an isolated profile, temporary workspace folders and private process storage. On Windows, pass the path to `Code.exe` and the unpacked Windows extension.

### Windows x64

Install stable Rust (MSVC target), Visual Studio C++ build tools, Node.js 22 or newer, npm, Python and VS Code with the `code` command on PATH.

~~~powershell
cargo build --release --locked
cargo fmt --check
cargo clippy --all-targets --locked -- -D warnings
cargo test --locked
node --test "tests/*.test.cjs"
./scripts/package.ps1
./scripts/test-extension.ps1
~~~

The packaging script writes the executable, CLI archive and VSIX to `dist/`. It uses npm to obtain the pinned packaging tool and does not publish or install the extension.

### Additional checks

For keyboard and resize tests, make `node-pty` and `@xterm/headless` available to Node through `NODE_PATH` or a local installation. Run `node scripts/test-tui.cjs`. Set `RUNFADER_TEST_BINARY` to test an unpacked release. The test creates a private workspace and stops its own processes. The [token benchmark](#runfader-vs-codex-exec_command) uses a separate temporary project.

The [project website](https://timeofanarchy.github.io/runfader/) is static. Preview `docs/index.html` directly or serve `docs` on localhost. The example runs entirely in the browser. The videos use the real terminal dashboard and the extension's process map with a test MCP client.

### Packaging a release for the MCP Registry

1. Match the version in `mcpb/manifest.json` to the VS Code extension and CLI. Put the two published CLI archives and their verified `SHA256SUMS` together in a fresh directory.
2. Run `python scripts/package-mcpb.py dist/0.14.0` with that directory. The script verifies both archives and prints the bundle's SHA-256. It refuses to overwrite an existing bundle.
3. Check both platforms with a compatible MCP client. Update the version, release URL, icon URL and digest in `server.json`. Upload the tested bundle to the corresponding GitHub release.
4. After the manifest is on `main`, manually run **Publish Runfader to the MCP Registry** in GitHub Actions. It verifies the public download and authenticates through GitHub OIDC. Each new registry publication needs a new version.
