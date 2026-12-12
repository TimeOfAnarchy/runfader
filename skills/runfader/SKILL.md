---
name: runfader
description: Manage workspace servers, workers, and long-running checks through the shared Runfader console. Use the agent-mode CLI as a fallback when Runfader MCP is unavailable.
---

Use the Runfader MCP server for the intended workspace when connected. For a named service, check its current run before starting another. A human pin reserves control. If a process is external to Runfader, coordinate with its owner before switching launchers.

On Runfader 0.14+, start with `summary` to see live runs and failures. For one-off tests use `check` with `argv` or `task` and a short `reason`. Read the exit code and failure excerpt before requesting logs. On timeout the run continues. Follow the returned ID. CLI equivalents are `runfader --agent --json summary` and `runfader --agent --json check -- PROGRAM ARG...`.

For a recorded stack, use `wait_group` with its `group` name. To launch and watch in one call, use `up` with `service` and `wait` in seconds. Use `wait_any` for an explicit subset of run IDs.

Read the workspace process map with MCP `map` or `runfader graph --json`. Use dependency edges to inspect a group and each node's `run.id` for its current generation.

Use MCP `stats` or `runfader --agent --json stats` to sample CPU and resident memory for active runs in this project. Pass a run ID as `target` for one process tree. 100% CPU equals one logical core. Treat partial readings as estimates and null values as unavailable.

Use `explain` with a target to understand ownership, dependencies and pending restarts. Call `health` for the configured TCP or HTTP check. A null readiness value means that the process has no probe. Use `doctor` for broken records, unavailable ports or lost supervisors. CLI equivalents include `runfader --agent --json explain NAME`, `runfader --json health RUN_ID` and `runfader --json doctor`.

Before group teardown, call `down` with `plan: true`, review the actions and pass the returned token as `expect` on the actual call. For CLI use `runfader --agent --json down GROUP --plan` and `runfader --agent down GROUP --expect TOKEN`. Use the same session and lease options. If the plan changed, review the remaining members again.

For a requested crossfade, check the service's `crossfade` field, call MCP `crossfade` with its run ID and read the successor's `crossfade.port`. It returns once the new listener is ready and the predecessor has been asked to drain.

Find a project task with `list_tasks` and a short `query`. Search by name or source, including `package.json`, `pyproject.toml`, Makefiles and Compose files. Check the source and `argv` of discovered tasks before launch. Use the exact name in `run_task` and supply any declared `inputs` or required `file`. Use the returned run IDs for logs and waits. The CLI fallback is `runfader --agent --json list-tasks --query TEXT` followed by `runfader --agent --json run-task NAME`.

During group startup, `ps` shows services that are already running. To cancel a service that is waiting for its TCP port, call `stop` with its run ID. If startup ends early, use `down` with the group name to release its remaining services.

For CLI-only clients, start in the project root. Use `runfader --agent --json ps` to find runs and `runfader --agent --json restart NAME` for a requested restart. Use `plan GROUP` to inspect configured dependencies and `up GROUP` to launch them. For an ad hoc background command, use `run --name NAME -- PROGRAM ARG...`.

Use the returned run ID when waiting or reading logs. With MCP, request more bytes only when the short tail misses a relevant event. Continue from `next_cursor` on the same run. Report its name and exit status so the developer can find it in the panel.

For readiness, use MCP `wait_for` with the run ID and one of `pattern`, `port`, or `exit: true`. Set `cursor: 0` to include an early startup message. For a traceback use `logs` with `level: "error"`; for a known message use `grep`. A run's `ps` result can include owned listening ports and loopback URLs found in its recent output.

When launching an agent-only preview or watcher, choose `ttl` in seconds or `stop_with_session: true` if its lifetime should follow the MCP connection. Shared project services default to persistent. Reusing a run preserves its existing lifetime.

For a workspace process map, put launch dependencies in `runfader.json` under `services.<id>.depends_on`. In the optional sibling `runfader.map.json`, use `nodes.<id>` for label, description and an exact VS Code task label in `task`. Add confirmed runtime relationships as `links` entries with `from`, `to` and a short `label`. Choose stable service IDs and leave coordinates to the viewer.
