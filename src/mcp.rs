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
    let reason = json!({"type":"string","minLength":1,"maxLength":crate::store::MAX_REASON,"description":"One-line reason."});
    let override_lease = json!({"type":"boolean","description":"Override a foreign lease with reason. Pins still apply."});
    let ttl = json!({"type":"integer","minimum":1,"description":"Lifetime in seconds."});
    let ports = json!({"type":"array","items":{"type":"integer","minimum":1,"maximum":65535},"description":"Reserve TCP ports."});
    let stop_with_session = json!({"type":"boolean","description":"Stop on MCP disconnect."});
    let mut specs = Vec::new();
    let seconds = json!({"type":"integer","minimum":0,"maximum":crate::logtools::MAX_TIMEOUT});
    let argv = json!({"type":"array","items":{"type":"string"},"minItems":1});
    let inputs = json!({"type":"object","additionalProperties":{"type":"string"}});
    let mut add = |name: &str, description: &str, properties: Value, required: &[&str]| {
        specs.push(json!({"name":name,"description":description,"inputSchema":{"type":"object","properties":properties,"required":required,"additionalProperties":false}}));
    };
    add(
        "check",
        "Run argv or a task and return ID, exit code and short errors. Timeout (30s default) leaves it running.",
        json!({"argv":argv,"cwd":string,"task":string,"inputs":inputs,"file":string,"reason":reason,"timeout":seconds}),
        &[],
    );
    add(
        "summary",
        "Active runs and latest failures. Use ps for details.",
        json!({"limit":{"type":"integer","minimum":1,"maximum":100}}),
        &[],
    );
    add(
        "wait_group",
        "Watch recorded group members. First failure by default, event=exit includes successful exits and stops.",
        json!({"group":string,"event":{"type":"string","enum":["failure","exit"]},"timeout":seconds}),
        &["group"],
    );
    add(
        "list_tasks",
        "Search tasks and services by name or source. Use exact labels with run_task.",
        json!({"query":{"type":"string"},"limit":{"type":"integer","minimum":1,"maximum":100},"offset":{"type":"integer","minimum":0}}),
        &[],
    );
    add(
        "run_task",
        "Launch a catalog task or service. Returns run IDs.",
        json!({"name":string,"inputs":inputs,"file":string,"reason":reason,"ttl":ttl,"stop_with_session":stop_with_session,"ports":ports}),
        &["name"],
    );
    add(
        "run",
        "Start a background process with literal argv. Reuse an identical active name.",
        json!({"name":string,"argv":argv,"cwd":string,"reason":reason,"ttl":ttl,"stop_with_session":stop_with_session,"ports":ports}),
        &["argv"],
    );
    add(
        "stats",
        "CPU (100% per core) and RSS bytes for active run trees. Null means unavailable.",
        json!({"target":string}),
        &[],
    );
    add(
        "ps",
        "Run records, ports and URLs. Last 20 by default. detail includes argv, paths and leases.",
        json!({"target":string,"detail":{"type":"boolean"},"active_only":{"type":"boolean"},"limit":{"type":"integer","minimum":1,"maximum":100},"offset":{"type":"integer","minimum":0}}),
        &[],
    );
    add(
        "logs",
        "Plain 2 KiB tail or 30 lines with grep/level. Resume at next_cursor. Check truncated_before.",
        json!({
            "target":string,
            "cursor":{"type":"integer","minimum":0,"description":"Byte offset."},
            "max_bytes":{"type":"integer","minimum":4,"maximum":65536,"description":"Byte mode only."},
            "grep":{"type":"string","minLength":1,"maxLength":1024,"description":"Regex."},
            "level":{"type":"string","enum":["error"]},
            "since":{"type":"integer","minimum":0,"description":"Unix ms, timed lines only."},
            "lines":{"type":"integer","minimum":1,"maximum":100},
            "context":{"type":"integer","minimum":0,"maximum":20,"description":"Lines per side. Error default 6, grep 0."}
        }),
        &["target"],
    );
    add(
        "wait",
        "Wait for exit or return current status.",
        json!({"target":string,"timeout":{"type":"integer","minimum":0,"maximum":crate::logtools::MAX_TIMEOUT}}),
        &["target"],
    );
    add(
        "wait_for",
        "Wait for one of pattern, owned TCP port or exit. Use cursor 0 for startup logs.",
        json!({
            "target":string,
            "pattern":{"type":"string","minLength":1,"maxLength":1024,"description":"Regex on new lines."},
            "cursor":{"type":"integer","minimum":0,"description":"Pattern offset, default EOF."},
            "port":{"type":"integer","minimum":1,"maximum":65535,"description":"TCP port listened on by this run's process tree."},
            "exit":{"type":"boolean","const":true},
            "timeout":{"type":"integer","minimum":0,"maximum":crate::logtools::MAX_TIMEOUT,"description":"Seconds."},
            "tail_lines":{"type":"integer","minimum":1,"maximum":20,"description":"Failure tail size."}
        }),
        &["target"],
    );
    add(
        "wait_any",
        "First failure or loss among run IDs. event=exit includes success and stop.",
        json!({
            "ids":{"type":"array","items":string,"minItems":1,"maxItems":wait_any::MAX_IDS,"uniqueItems":true},
            "event":{"type":"string","enum":["failure","exit"],"default":"failure"},
            "timeout":{"type":"integer","minimum":0,"maximum":crate::logtools::MAX_TIMEOUT,"default":15}
        }),
        &["ids"],
    );
    add(
        "stop",
        "Request shutdown. Use wait to confirm. Force kills the tree immediately.",
        json!({"target":string,"force":{"type":"boolean"},"override_lease":override_lease,"reason":reason}),
        &["target"],
    );
    add(
        "crossfade",
        "Move a configured service to its alternate port after checking readiness.",
        json!({"target":string,"reason":reason,"override_lease":override_lease}),
        &["target"],
    );
    add(
        "restart",
        "Replace the run using its saved environment.",
        json!({"target":string,"reason":reason,"override_lease":override_lease}),
        &["target"],
    );
    add(
        "up",
        "Start a stack. Set wait (seconds) for one compact failure or completion result instead of run records.",
        json!({"service":string,"reason":reason,"ttl":ttl,"stop_with_session":stop_with_session,"ports":ports,"wait":seconds}),
        &["service"],
    );
    add(
        "explain",
        "Show ownership, dependencies and shutdown rules.",
        json!({"target":string}),
        &["target"],
    );
    add(
        "doctor",
        "Diagnose project state, broken records and port conflicts.",
        json!({}),
        &[],
    );
    add(
        "health",
        "Probe a service. Null readiness means no probe.",
        json!({"target":string}),
        &["target"],
    );
    add(
        "map",
        "Service dependency graph with current run IDs.",
        json!({}),
        &[],
    );
    add(
        "plan",
        "Preview launch order.",
        json!({"service":string}),
        &["service"],
    );
    add(
        "down",
        "Preview with plan=true. Use expect=token to apply the reviewed shutdown.",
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
        "check" => {
            let (project, fields) = launch_options(project, args, session)?;
            serde_json::from_value::<crate::concise::Check>(fields)?.execute(&project, agent)?
        }
        "summary" => {
            crate::concise::summary(project, usize::try_from(num("limit")?.unwrap_or(20))?)?
        }
        "wait_group" => {
            serde_json::from_value::<wait_any::GroupArgs>(args.clone())?.wait(project)?
        }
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
            let wait = num("wait")?;
            ensure!(
                wait.is_none_or(|seconds| seconds <= crate::logtools::MAX_TIMEOUT),
                "wait must be 0..120 seconds"
            );
            let (project, _) = launch_options(project, args, session)?;
            let name = param("service")?;
            if let Some(timeout) = wait {
                let runs = services::up_watched(&project, name, agent)?;
                wait_any::started(&project, runs, timeout)?
            } else {
                let runs = services::up(&project, name, agent)?;
                json!(runs.iter().map(brief).collect::<Vec<_>>())
            }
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
                                json!({"protocolVersion":version,"capabilities":{"tools":{}},"serverInfo":{"name":"runfader","version":env!("CARGO_PKG_VERSION")},"instructions":"Use check for tests, run_task for services, summary for status, wait_group for a stack. Include a short launch reason. Respect pins and session leases. Preview down before applying."}),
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
                                            | "check"
                                            | "summary"
                                            | "wait_group"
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
