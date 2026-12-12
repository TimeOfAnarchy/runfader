use crate::{
    catalog::{Catalog, Parameters},
    lifetime::{Lifetime, Session},
    logtools::{LogArgs, WaitArgs},
    services,
    store::{Actor, Project, Run},
};
use anyhow::{Context, Result, bail, ensure};
use serde::Deserialize;
use serde_json::{Value, json};
use std::io::{self, BufRead, Write};
use std::path::PathBuf;
mod wait_any;

fn tools() -> Vec<Value> {
    let string = json!({"type":"string","minLength":1});
    let reason = json!({"type":"string","minLength":1,"maxLength":crate::store::MAX_REASON,"description":"One short line explaining this launch or control action, shown to the developer."});
    let override_lease = json!({"type":"boolean","description":"Explicitly override another agent session's lease. Requires reason; human pins still apply."});
    let ttl = json!({"type":"integer","minimum":1,"description":"Stop a newly launched run after this many seconds."});
    let ports = json!({"type":"array","items":{"type":"integer","minimum":1,"maximum":65535},"description":"Local TCP ports this process will listen on. Runfader checks for conflicts before launch and reserves them until exit."});
    let stop_with_session = json!({"type":"boolean","description":"Stop a newly launched run when this MCP connection ends."});
    let mut specs = Vec::new();
    let mut add = |name: &str, description: &str, properties: Value, required: &[&str]| {
        specs.push(json!({"name":name,"description":description,"inputSchema":{"type":"object","properties":properties,"required":required,"additionalProperties":false}}));
    };
    add(
        "list_tasks",
        "Discover project services and tasks from VS Code, package.json, pyproject.toml, Makefiles and Docker Compose. Filter by name or source. Inspect argv for discovered tasks before run_task.",
        json!({"query":{"type":"string"},"limit":{"type":"integer","minimum":1,"maximum":100},"offset":{"type":"integer","minimum":0}}),
        &[],
    );
    add(
        "run_task",
        "Launch a task from list_tasks by its exact name. Reuses matching active services. Returns run IDs for logs and wait.",
        json!({"name":string,"inputs":{"type":"object","additionalProperties":{"type":"string"}},"file":string,"reason":reason,"ttl":ttl,"stop_with_session":stop_with_session,"ports":ports}),
        &["name"],
    );
    add(
        "run",
        "Launch a background executable with literal arguments. An active matching name is reused.",
        json!({"name":string,"argv":{"type":"array","items":{"type":"string"},"minItems":1},"cwd":string,"reason":reason,"ttl":ttl,"stop_with_session":stop_with_session,"ports":ports}),
        &["argv"],
    );
    add(
        "stats",
        "Sample managed service trees for 250 ms. CPU percent uses 100 per logical core, RSS is in bytes. Use target for one run or service. Null metrics indicate unavailable counters.",
        json!({"target":string}),
        &[],
    );
    add(
        "ps",
        "Find a run by name or ID, or list recent runs newest first (20 per page by default). ports are observed TCP listeners; reserved_ports are declared by the run. urls are local HTTP(S) origins from logs. Set detail for full command and paths.",
        json!({"target":string,"detail":{"type":"boolean"},"active_only":{"type":"boolean"},"limit":{"type":"integer","minimum":1,"maximum":100},"offset":{"type":"integer","minimum":0}}),
        &[],
    );
    add(
        "logs",
        "Read plain output, tailing 2048 raw bytes by default. In line mode, return up to lines entries (default 30). Use grep or level with context for tracebacks. Continue with next_cursor even on an empty page. truncated_before marks expired bytes after rotation.",
        json!({
            "target":string,
            "cursor":{"type":"integer","minimum":0,"description":"Absolute raw byte position. Omit to tail."},
            "max_bytes":{"type":"integer","minimum":4,"maximum":65536,"description":"Byte mode only."},
            "grep":{"type":"string","minLength":1,"maxLength":1024,"description":"Regex over plain lines."},
            "level":{"type":"string","enum":["error"],"description":"Recognize error markers and tracebacks in text."},
            "since":{"type":"integer","minimum":0,"description":"Include lines whose first byte was recorded at or after this Unix epoch time in milliseconds. Older runs without ingestion timestamps are excluded."},
            "lines":{"type":"integer","minimum":1,"maximum":100},
            "context":{"type":"integer","minimum":0,"maximum":20,"description":"Lines of context per side for grep or level. Defaults to 6 for level and 0 for grep."}
        }),
        &["target"],
    );
    add(
        "wait",
        "Wait for completion, or return current status after timeout (seconds).",
        json!({"target":string,"timeout":{"type":"integer","minimum":0,"maximum":crate::logtools::MAX_TIMEOUT}}),
        &["target"],
    );
    add(
        "wait_for",
        "Choose exactly one condition: pattern, port, or exit:true. Returns a matching line, a run-owned listening port, or exit status. On timeout or early exit, returns a short log tail.",
        json!({
            "target":string,
            "pattern":{"type":"string","minLength":1,"maxLength":1024,"description":"Regex checked against complete new plain lines, including the final line when the run exits."},
            "cursor":{"type":"integer","minimum":0,"description":"Only with pattern. By default start at the current end. Use 0 to include retained startup output."},
            "port":{"type":"integer","minimum":1,"maximum":65535,"description":"TCP port listened on by this run's process tree."},
            "exit":{"type":"boolean","const":true},
            "timeout":{"type":"integer","minimum":0,"maximum":crate::logtools::MAX_TIMEOUT,"description":"Seconds. Defaults to 15."},
            "tail_lines":{"type":"integer","minimum":1,"maximum":20,"description":"Maximum log lines to return on failure. Defaults to 8."}
        }),
        &["target"],
    );
    add(
        "wait_any",
        "Watch specific run IDs. By default return the first observed failure or lost supervisor with a short log tail. Use event:exit for any completion. Returns all_finished if every run finishes without the requested event.",
        json!({
            "ids":{"type":"array","items":string,"minItems":1,"maxItems":wait_any::MAX_IDS,"uniqueItems":true,"description":"Immutable run IDs from run, run_task, up or ps."},
            "event":{"type":"string","enum":["failure","exit"],"default":"failure"},
            "timeout":{"type":"integer","minimum":0,"maximum":crate::logtools::MAX_TIMEOUT,"default":15}
        }),
        &["ids"],
    );
    add(
        "stop",
        "Apply the run's shutdown rule and return immediately. While stopping, use logs or wait. Set force:true for immediate tree termination. Human pins apply. Configure a service in runfader.json with shutdown.force_after_ms (milliseconds or \"never\") and optional shutdown.argv (instance-specific command).",
        json!({"target":string,"force":{"type":"boolean"},"override_lease":override_lease,"reason":reason}),
        &["target"],
    );
    add(
        "crossfade",
        "Warm the named service on its configured alternate PORT. After its own TCP listener passes readiness, switch the run name and group ownership and request graceful shutdown of the predecessor. The returned run reports the new port. Only for services launched with ready_tcp and crossfade_port. Pins and session leases apply.",
        json!({"target":string,"reason":reason,"override_lease":override_lease}),
        &["target"],
    );
    add(
        "restart",
        "Stop this run and launch a new generation. Human pins apply.",
        json!({"target":string,"reason":reason,"override_lease":override_lease}),
        &["target"],
    );
    add(
        "up",
        "Start a configured service or group and its dependencies.",
        json!({"service":string,"reason":reason,"ttl":ttl,"stop_with_session":stop_with_session,"ports":ports}),
        &["service"],
    );
    add(
        "explain",
        "Explain the run owner, reason, pending restart, dependency impact, group claims and shutdown policy. Inspect only.",
        json!({"target":string}),
        &["target"],
    );
    add(
        "doctor",
        "Diagnose unreadable history, lost supervisors, broken groups, unavailable ports and slow drains without changing processes.",
        json!({}),
        &[],
    );
    add(
        "health",
        "Check one running generation with its configured loopback TCP or HTTP probe. ready is null for a process without a probe.",
        json!({"target":string}),
        &["target"],
    );
    add(
        "map",
        "Read the same workspace process map as VS Code. Returns nodes with current status and run IDs, plus directed dependency and labeled runtime edges. Group active/total counts distinct processes, including transitive dependencies.",
        json!({}),
        &[],
    );
    add(
        "plan",
        "Show the dependency order without starting anything.",
        json!({"service":string}),
        &["service"],
    );
    add(
        "down",
        "Preview with plan:true. Pass the returned token as expect to stop only reviewed generations. Foreign leases require override_lease and a reason.",
        json!({"service":string,"reason":reason,"override_lease":override_lease,"plan":{"type":"boolean"},"expect":string}),
        &["service"],
    );
    specs
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Launch {
    name: Option<String>,
    argv: Vec<String>,
    cwd: Option<PathBuf>,
}
fn brief(run: &Run) -> Value {
    let mut row = json!({"id":run.id,"status":run.status,"actor":run.actor});
    if let Some(name) = &run.name {
        row["name"] = json!(name);
    } else {
        row["command"] = json!(run.argv.first());
    }
    if run.pinned {
        row["pinned"] = json!(true);
    }
    if run.status == "stopping" {
        row["stop_requested_ms"] = json!(run.stop_requested_ms);
    }
    if let Some(method) = &run.stop_method {
        row["stop_method"] = json!(method);
    }
    if let Some(code) = run.exit_code {
        row["exit_code"] = json!(code);
    }
    if let Some(client) = &run.client {
        row["client"] = json!(client);
    }
    if let Some(owner) = &run.owner {
        row["owner"] = json!(owner);
    }
    if !run.reserved_ports.is_empty() {
        row["reserved_ports"] = json!(run.reserved_ports);
    }
    if let Some(slot) = &run.crossfade {
        row["crossfade"] = json!(slot);
    }
    if let Some(reason) = &run.reason {
        row["reason"] = json!(reason);
    }
    if let Some(lifetime) = &run.lifetime {
        row["lifetime"] = json!(lifetime);
    }
    if let Some(err) = &run.error {
        row["error"] = json!(err.chars().take(240).collect::<String>());
    }
    if let Some(warning) = &run.log_warning {
        row["log_warning"] = json!(warning);
    }
    if let Some(recovery) = &run.recovery {
        row["recovery"] = json!(recovery);
    }
    row
}

fn reason(args: &Value) -> Result<Option<String>> {
    args.get("reason")
        .map(|v| crate::store::launch_reason(v.as_str().context("reason must be a string")?))
        .transpose()
}

fn control_options(project: &Project, args: &Value) -> Result<Project> {
    let mut project = project.clone();
    project.reason = reason(args)?;
    project.override_lease = args
        .get("override_lease")
        .map(|v| v.as_bool().context("override_lease must be a boolean"))
        .transpose()?
        .unwrap_or(false);
    ensure!(
        !project.override_lease || project.reason.is_some(),
        "override_lease requires a reason"
    );
    Ok(project)
}

fn launch_options(
    project: &Project,
    args: &Value,
    session: Option<&str>,
) -> Result<(Project, Value)> {
    let mut project = project.clone();
    project.reason = reason(args)?;
    let mut args = args.clone();
    let fields = args.as_object_mut().context("expected launch arguments")?;
    if let Some(ports) = fields.remove("ports") {
        project.ports = serde_json::from_value(ports).context("invalid TCP ports")?;
    }
    fields.remove("reason");
    let ttl = fields
        .remove("ttl")
        .map(|v| {
            v.as_u64()
                .context("ttl must be a positive integer in seconds")
        })
        .transpose()?;
    let stop_with_session = fields
        .remove("stop_with_session")
        .map(|v| v.as_bool().context("stop_with_session must be a boolean"))
        .transpose()?
        .unwrap_or(false);
    let session = if stop_with_session {
        Some(session.context("missing agent session")?.to_owned())
    } else {
        None
    };
    project.lifetime = Lifetime::new(ttl, session)?;
    Ok((project, args))
}

fn call(project: &Project, name: &str, args: &Value, session: Option<&str>) -> Result<Value> {
    let param = |k: &str| {
        args[k]
            .as_str()
            .with_context(|| format!("expected string: {k}"))
    };
    let num = |k: &str| {
        args.get(k)
            .map(|v| {
                v.as_u64()
                    .with_context(|| format!("expected unsigned integer: {k}"))
            })
            .transpose()
    };
    let agent = Actor::Agent;
    Ok(match name {
        "list_tasks" => {
            let limit = num("limit")?.unwrap_or(30);
            ensure!(
                (1..=100).contains(&limit),
                "limit must be between 1 and 100"
            );
            let offset = usize::try_from(num("offset")?.unwrap_or(0))?;
            let query = args
                .get("query")
                .map(|v| v.as_str().context("query must be a string"))
                .transpose()?
                .unwrap_or("");
            Catalog::load(project)?.list(project, query, offset, limit as usize)
        }
        "run_task" => {
            let name = param("name")?;
            let (project, mut fields) = launch_options(project, args, session)?;
            fields
                .as_object_mut()
                .context("expected task arguments")?
                .remove("name");
            let params: Parameters = serde_json::from_value(fields)?;
            let launch = Catalog::load(&project)?.run(&project, name, &params, agent)?;
            json!({"task":launch.task,"runs":launch.runs.iter().map(brief).collect::<Vec<_>>()})
        }
        "run" => {
            let (project, args) = launch_options(project, args, session)?;
            let p: Launch = serde_json::from_value(args)?;
            let cwd = project
                .root
                .join(p.cwd.unwrap_or_default())
                .canonicalize()?;
            ensure!(
                cwd.starts_with(&project.root) && cwd.is_dir(),
                "cwd must be in this workspace"
            );
            brief(&project.launch(p.name, p.argv, cwd, agent)?)
        }
        "stats" => crate::metrics::stats(
            project,
            args.get("target").map(|_| param("target")).transpose()?,
        )?,
        "ps" => {
            let flag = |k: &str| {
                args.get(k)
                    .map(|v| {
                        v.as_bool()
                            .with_context(|| format!("expected boolean: {k}"))
                    })
                    .transpose()
            };
            let detail = flag("detail")?.unwrap_or(false);
            let present = |r: &Run| {
                let mut row = if detail {
                    project.run_details(r)
                } else {
                    brief(r)
                };
                if r.status == "stopping"
                    && let Ok(Some(request)) = project.pending_restart(r)
                {
                    row["pending_restart"] = json!(request);
                }
                row
            };
            if args.get("target").is_some() {
                let run = project.resolve(param("target")?)?;
                crate::endpoints::ps(project, &[run], true, present).remove(0)
            } else {
                let limit = num("limit")?.unwrap_or(20);
                ensure!(
                    (1..=100).contains(&limit),
                    "limit must be between 1 and 100"
                );
                let offset = usize::try_from(num("offset")?.unwrap_or(0))?;
                let active = flag("active_only")?.unwrap_or(false);
                let runs = if active {
                    project.active_runs()?
                } else {
                    project.list()?
                };
                let rows: Vec<_> = runs.into_iter().skip(offset).take(limit as usize).collect();
                json!(crate::endpoints::ps(project, &rows, false, present))
            }
        }
        "logs" => serde_json::from_value::<LogArgs>(args.clone())?.read(project)?,
        "wait" => brief(&project.wait(param("target")?, num("timeout")?.unwrap_or(15))?),
        "wait_any" => serde_json::from_value::<wait_any::Args>(args.clone())?.wait(project)?,
        "wait_for" => {
            json!(serde_json::from_value::<WaitArgs>(args.clone())?.wait(project)?)
        }
        "stop" => {
            let force = args
                .get("force")
                .map(|v| v.as_bool().context("force must be a boolean"))
                .transpose()?
                .unwrap_or(false);
            brief(&control_options(project, args)?.stop(
                param("target")?,
                agent,
                crate::lease::Control::stop(force),
            )?)
        }
        "restart" | "crossfade" => {
            let project = control_options(project, args)?;
            let target = param("target")?;
            let run = if name == "crossfade" {
                project.crossfade(target, agent)?
            } else {
                project.restart(target, agent)?
            };
            brief(&run)
        }
        "map" => services::graph::snapshot(project)?,
        "explain" => services::inspect::explain(project, param("target")?, agent)?,
        "doctor" => services::inspect::doctor(project)?,
        "health" => crate::health::inspect(project, param("target")?)?,
        "plan" => json!(services::plan(project, param("service")?)?),
        "up" => {
            let (project, _) = launch_options(project, args, session)?;
            json!(
                services::up(&project, param("service")?, agent)?
                    .iter()
                    .map(brief)
                    .collect::<Vec<_>>()
            )
        }
        "down" => {
            let project = control_options(project, args)?;
            let service = param("service")?;
            let plan = args
                .get("plan")
                .map(|v| v.as_bool().context("plan must be a boolean"))
                .transpose()?
                .unwrap_or(false);
            let expect = args.get("expect").map(|_| param("expect")).transpose()?;
            ensure!(!plan || expect.is_none(), "choose either plan or expect");
            if plan {
                return services::inspect::preview(&project, service, agent);
            }
            json!(
                services::down(&project, service, agent, expect)?
                    .iter()
                    .map(brief)
                    .collect::<Vec<_>>()
            )
        }
        _ => bail!("unknown tool {name}"),
    })
}
fn error(id: &Value, code: i32, msg: &str) -> Value {
    json!({"jsonrpc":"2.0","id":id,"error":{"code":code,"message":msg}})
}
fn validate_fields(tool: &Value, args: &Value) -> Result<()> {
    let fields = args
        .as_object()
        .context("tool arguments must be an object")?;
    let allowed = &tool["inputSchema"]["properties"];
    if let Some(key) = fields.keys().find(|key| allowed.get(key).is_none()) {
        let name = tool["name"].as_str().unwrap_or_default();
        if allowed.as_object().is_some_and(|p| p.is_empty()) {
            bail!("{name} takes no arguments");
        }
        bail!("unknown {name} argument: {key}");
    }
    Ok(())
}
fn launch_session(
    session: &mut Option<Session>,
    project: &Project,
    tool: &str,
    args: &Value,
) -> Result<Option<String>> {
    if !matches!(tool, "run" | "run_task" | "up")
        || args["stop_with_session"].as_bool() != Some(true)
    {
        return Ok(None);
    }
    if session.is_none() {
        *session = Some(Session::create(project)?);
    }
    Ok(session.as_ref().map(|s| s.id().to_owned()))
}

pub fn serve(mut project: Project) -> Result<()> {
    // Public attribution is independent of the private stop_with_session marker.
    let mut nonce = [0; 16];
    getrandom::fill(&mut nonce).map_err(|e| anyhow::anyhow!("creating MCP session ID: {e}"))?;
    project.owner = Some(format!("mcp-{:032x}", u128::from_be_bytes(nonce)));
    let mut workers: Vec<(bool, std::thread::JoinHandle<Result<()>>)> = Vec::new();
    let specs = tools();
    let mut initialized = false;
    let mut session = None;
    for line in io::stdin().lock().lines() {
        let line = line?;
        if line.trim().is_empty() {
            continue;
        }
        let request = serde_json::from_str::<Value>(&line);
        let response = match request {
            Err(_) => error(&Value::Null, -32700, "Invalid JSON"),
            Ok(req) => {
                let id = &req["id"];
                if req["jsonrpc"] != "2.0" || !req["method"].is_string() {
                    error(id, -32600, "Invalid request")
                } else if req.get("id").is_none() {
                    continue;
                } else {
                    let result = match req["method"].as_str() {
                        Some("initialize") => {
                            initialized = true;
                            project.client = req["params"]["clientInfo"]["name"]
                                .as_str()
                                .map(|s| s.chars().filter(|c| !c.is_control()).take(80).collect());
                            const VERSIONS: &[&str] =
                                &["2025-11-25", "2025-06-18", "2025-03-26", "2024-11-05"];
                            let version = req["params"]["protocolVersion"]
                                .as_str()
                                .filter(|v| VERSIONS.contains(v))
                                .unwrap_or(VERSIONS[0]);
                            Ok(
                                json!({"protocolVersion":version,"capabilities":{"tools":{}},"serverInfo":{"name":"runfader","version":env!("CARGO_PKG_VERSION")},"instructions":"Use Runfader for project processes so the developer can see them. Discover tasks with list_tasks and launch by exact name with run_task. Include a short reason when launching or restarting. Use wait_any with run IDs to watch several tasks for failure. Use ps to find an existing run and its ports, and stats to sample CPU and resident memory. Use wait_for with the run ID for readiness (pattern and cursor:0 for startup, or port), or exit:true for completion. Use logs with grep or level:error for diagnostics and next_cursor for more output. Add ttl in seconds or stop_with_session to agent-only watchers. Respect pins and session owners. Override a foreign lease only for a required control action and explain why. Use health to check readiness, explain for owners and dependencies, and doctor for diagnostics. Preview down with plan:true and pass its token as expect. Use restart for a new generation. Use map for the shared process graph, plan for launch order and up to start a group. Put launch dependencies in runfader.json and labeled runtime links in runfader.map.json."}),
                            )
                        }
                        Some("ping") => Ok(json!({})),
                        _ if !initialized => Err((-32002, "Initialize first")),
                        Some("tools/list") => Ok(json!({"tools":specs})),
                        Some("tools/call") => {
                            if let Some(name) = req["params"]["name"].as_str() {
                                let args =
                                    req["params"].get("arguments").cloned().unwrap_or(json!({}));
                                if let Some(spec) = specs.iter().find(|t| t["name"] == name) {
                                    workers.retain(|(_, job)| !job.is_finished());
                                    let waiting = matches!(
                                        name,
                                        "wait"
                                            | "wait_for"
                                            | "wait_any"
                                            | "restart"
                                            | "crossfade"
                                            | "down"
                                            | "up"
                                            | "run"
                                            | "run_task"
                                            | "list_tasks"
                                            | "doctor"
                                            | "stats"
                                            | "explain"
                                            | "health"
                                    );
                                    if workers.len() >= 32
                                        || (waiting
                                            && workers.iter().filter(|(w, _)| *w).count() >= 16)
                                    {
                                        Ok(
                                            json!({"isError":true,"content":[{"type":"text","text":"Too many concurrent requests; retry shortly"}]}),
                                        )
                                    } else {
                                        let launch_session =
                                            validate_fields(spec, &args).and_then(|()| {
                                                launch_session(&mut session, &project, name, &args)
                                            });
                                        let project = project.clone();
                                        let name = name.to_owned();
                                        let id = id.clone();
                                        let worker = std::thread::spawn(move || {
                                            let value = launch_session.and_then(|session| {
                                                call(&project, &name, &args, session.as_deref())
                                            });
                                            let failed = value.is_err();
                                            let text = match value {
                                                Ok(v) => v.to_string(),
                                                Err(e) => format!("{e:#}"),
                                            };
                                            respond(
                                                &json!({"jsonrpc":"2.0","id":id,"result":{"isError":failed,"content":[{"type":"text","text":text}]}}),
                                            )
                                        });
                                        workers.push((waiting, worker));
                                        continue;
                                    }
                                } else {
                                    Err((-32602, "Unknown tool"))
                                }
                            } else {
                                Err((-32602, "Expected tool name"))
                            }
                        }
                        _ => Err((-32601, "Method not found")),
                    };
                    match result {
                        Ok(v) => json!({"jsonrpc":"2.0","id":id,"result":v}),
                        Err((code, msg)) => error(id, code, msg),
                    }
                }
            }
        };
        respond(&response)?;
    }
    project
        .disconnected
        .store(true, std::sync::atomic::Ordering::Release);
    drop(session);
    for (_, worker) in workers {
        worker
            .join()
            .map_err(|_| anyhow::anyhow!("MCP worker stopped unexpectedly"))??;
    }
    Ok(())
}
fn respond(response: &Value) -> Result<()> {
    let mut out = io::stdout().lock();
    writeln!(out, "{response}")?;
    out.flush()?;
    Ok(())
}
