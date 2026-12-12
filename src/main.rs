mod catalog;
mod concise;
mod connect;
mod crossfade;
mod demo;
mod display;
mod endpoints;
mod environment;
mod health;
mod lease;
mod lifecycle;
mod lifetime;
mod logstore;
mod logtools;
mod maintenance;
mod mcp;
mod metrics;
mod port_claims;
mod recovery;
mod services;
mod shutdown;
mod store;
mod task;
mod tui;
#[cfg(windows)]
mod windows_job;

use anyhow::{Context, Result, bail};
use clap::{Parser, Subcommand};
use serde_json::{Value, json};
use std::{
    io::{self, Write},
    path::PathBuf,
};
use store::{Actor, Project};

#[derive(Parser)]
#[command(name = "runfader", version, about = "Shared local process console")]
struct Cli {
    /// Workspace directory. Defaults to the closest runfader.json or Git root.
    #[arg(long, global = true)]
    project: Option<PathBuf>,
    /// Print a machine-readable response.
    #[arg(long, global = true)]
    json: bool,
    /// Identify CLI actions as agent actions and respect human pins.
    #[arg(long, global = true)]
    agent: bool,
    /// Why this run is being launched or controlled.
    #[arg(long, global = true)]
    reason: Option<String>,
    /// Stable CLI agent session label for launch and control.
    #[arg(long, global = true)]
    session: Option<String>,
    /// Allow control of another agent session's run, retaining normal shutdown.
    #[arg(long, global = true)]
    override_lease: bool,
    #[command(subcommand)]
    action: Action,
}
#[derive(Subcommand)]
enum Action {
    /// Open the interactive process and log dashboard.
    #[command(visible_alias = "ui")]
    Tui {
        /// Explore an isolated web preview and worker. Both stop on exit.
        #[arg(long)]
        demo: bool,
        /// Render a single plain-text frame for a pipe or report.
        #[arg(long)]
        once: bool,
    },
    #[command(hide = true)]
    DemoProcess {
        role: demo::Role,
        port: std::num::NonZeroU16,
    },
    /// Configure a project-local MCP server for a trusted workspace.
    Connect { client: connect::Client },
    /// Run one command or task and show its exit code and any failure excerpt.
    Check {
        #[arg(long, conflicts_with = "argv", required_unless_present = "argv")]
        task: Option<String>,
        #[arg(last=true,num_args=1..)]
        argv: Vec<String>,
        /// How long to wait (0–120 seconds). The run continues after a timeout.
        #[arg(long, default_value_t = 30)]
        timeout: u64,
    },
    /// Show active processes and recent unresolved failures.
    Summary {
        #[arg(long, default_value_t = 20)]
        limit: usize,
    },
    /// Start a background command and return its run ID.
    Run {
        #[arg(long)]
        name: Option<String>,
        /// Reserve a local TCP port for this run. Repeat for multiple ports.
        #[arg(long = "port")]
        ports: Vec<std::num::NonZeroU16>,
        /// Stop this agent launch after this many seconds.
        #[arg(long, value_parser = clap::value_parser!(u64).range(1..))]
        ttl: Option<u64>,
        #[arg(required = true, last = true)]
        argv: Vec<String>,
    },
    /// Show runs with observed TCP ports and local log URLs.
    Ps {
        target: Option<String>,
        /// Load only live generations, without the archived history.
        #[arg(long, conflicts_with = "target")]
        active_only: bool,
    },
    /// Sample live process trees (CPU per logical core and resident memory).
    Stats { target: Option<String> },
    /// Preview removal of older completed runs. Use --apply to remove them.
    Prune {
        #[arg(long, default_value_t = 100)]
        keep: usize,
        #[arg(long)]
        apply: bool,
        /// Limit deletion to run IDs from a JSON preview array on stdin.
        #[arg(long, requires = "apply")]
        ids_stdin: bool,
    },
    /// List shared project tasks, optionally filtering by name or source.
    ListTasks {
        #[arg(long, default_value = "")]
        query: String,
    },
    /// Start a shared catalog task by its exact name.
    RunTask {
        name: String,
        /// Reserve a local TCP port for the selected task.
        #[arg(long = "port")]
        ports: Vec<std::num::NonZeroU16>,
        #[arg(long)]
        params_stdin: bool,
    },
    /// Launch a resolved VS Code task recipe supplied on stdin.
    Task {
        #[arg(long)]
        name: String,
    },
    #[command(hide = true)]
    ExecuteTask { digest: String },
    /// Read up to 64 KiB of combined stdout and stderr. Default: tail.
    Logs {
        target: String,
        #[arg(long)]
        plain: bool,
        #[arg(long)]
        cursor: Option<u64>,
    },
    /// Apply the run's shutdown policy, or force its process tree to exit.
    Stop {
        target: String,
        #[arg(long)]
        force: bool,
        /// Return the run status as soon as the request is accepted.
        #[arg(long)]
        no_wait: bool,
    },
    /// Request normal shutdown for every active, unpinned agent run in this project.
    StopAgentRuns {
        /// Restrict shutdown to the exact public agent session ID.
        #[arg(long)]
        owner: Option<String>,
    },
    /// Cancel an outstanding restart without interrupting the current drain.
    CancelRestart { target: String },
    /// Start a new generation using the original arguments and directory.
    Restart { target: String },
    /// Warm up a configured service on its alternate TCP port, then retire the old run.
    Crossfade { target: String },
    /// Reserve a run for human control.
    Pin { target: String },
    /// Take over and pin an agent process, retiring automatic shutdown.
    Adopt { target: String },
    /// Restore agent controls.
    Unpin { target: String },
    /// Wait up to the timeout for a run to finish.
    Wait {
        target: String,
        #[arg(long, default_value_t = 15)]
        timeout: u64,
    },
    /// Start a service and its dependencies from runfader.json.
    Up {
        service: String,
        /// Reserve a local TCP port for this service.
        #[arg(long = "port")]
        ports: Vec<std::num::NonZeroU16>,
    },
    /// Preview dependency order without starting processes.
    Plan { service: String },
    /// Check the current generation's configured loopback TCP or HTTP probe.
    Health { target: String },
    /// Explain ownership, dependencies and controls for a run or service.
    Explain { target: String },
    /// Check local storage, group membership, ports and supervisor state.
    Doctor,
    /// Show the workspace process map with current runs, dependencies and runtime links.
    Graph,
    /// List recorded groups that can be stopped.
    Groups,
    /// Stop runs owned by this group, retaining shared dependencies.
    Down {
        service: String,
        /// Preview the exact generations and actions without stopping anything.
        #[arg(long)]
        plan: bool,
        /// Only execute the reviewed plan if this token still matches.
        #[arg(long, conflicts_with = "plan")]
        expect: Option<String>,
    },
    /// Serve MCP over stdin and stdout.
    Mcp,
    #[command(hide = true)]
    Supervise { id: String },
    #[command(hide = true)]
    Location,
    /// Lightweight live view for the extension's liveness check.
    #[command(hide = true)]
    Activity,
}

fn main() {
    if let Err(err) = execute() {
        eprintln!("runfader: {err:#}");
        std::process::exit(1);
    }
}

fn execute() -> Result<()> {
    let cli = Cli::parse();
    if let Action::Tui { demo: true, once } = cli.action {
        anyhow::ensure!(
            !cli.agent
                && !cli.json
                && cli.reason.is_none()
                && cli.session.is_none()
                && !cli.override_lease,
            "use runfader tui --demo as a developer"
        );
        return demo::dashboard(once);
    }
    let mut project = Project::open(cli.project.as_deref())?;
    if cli.override_lease {
        anyhow::ensure!(
            cli.agent && cli.reason.is_some(),
            "--override-lease requires --agent and --reason"
        );
        anyhow::ensure!(
            matches!(
                cli.action,
                Action::Stop { .. }
                    | Action::Restart { .. }
                    | Action::Crossfade { .. }
                    | Action::Down { .. }
            ),
            "--override-lease applies to stop, restart, crossfade and down"
        );
        project.override_lease = true;
    }
    if cli.reason.is_some() || cli.session.is_some() {
        anyhow::ensure!(
            matches!(
                cli.action,
                Action::Run { .. }
                    | Action::Check { .. }
                    | Action::RunTask { .. }
                    | Action::Task { .. }
                    | Action::Up { .. }
                    | Action::Restart { .. }
                    | Action::Crossfade { .. }
                    | Action::Stop { .. }
                    | Action::Explain { .. }
                    | Action::Down { .. }
            ),
            "--reason and --session apply to launch and control actions"
        );
        project.reason = cli
            .reason
            .as_deref()
            .map(store::launch_reason)
            .transpose()?;
        if let Some(session) = cli.session {
            anyhow::ensure!(
                cli.agent
                    && !session.is_empty()
                    && session.len() <= 80
                    && session
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b)),
                "--session requires --agent and a label of 1–80 ASCII letters, digits, dots, underscores or hyphens"
            );
            project.owner = Some(format!("cli-{session}"));
        }
    }
    let actor = if cli.agent {
        Actor::Agent
    } else {
        Actor::Human
    };
    let value = match cli.action {
        Action::DemoProcess { role, port } => return demo::serve(role, port),
        Action::Connect { client } => {
            anyhow::ensure!(!cli.agent, "only developers can configure an agent");
            let result = connect::connect(&project, client)?;
            if !cli.json {
                let action = if result["changed"] == true {
                    "Configured"
                } else {
                    "Already configured"
                };
                println!(
                    "{action} Runfader in {}",
                    result["file"].as_str().unwrap_or_default()
                );
                return Ok(());
            }
            result
        }
        Action::Mcp => return mcp::serve(project),
        Action::Tui { once, .. } => {
            anyhow::ensure!(!cli.json, "use summary or ps for JSON");
            anyhow::ensure!(
                !cli.agent || once,
                "interactive controls require a developer"
            );
            return tui::show(project, once);
        }
        Action::Check {
            task,
            argv,
            timeout,
        } => {
            let result = concise::Check {
                task,
                argv: (!argv.is_empty()).then_some(argv),
                timeout: Some(timeout),
                ..Default::default()
            }
            .execute(&project, actor)?;
            if cli.json {
                println!("{result}");
            } else {
                let state = if result["timeout"] == true {
                    "timeout"
                } else if result["exit_code"] == 0 && result.get("status").is_none() {
                    "passed"
                } else {
                    result["status"].as_str().unwrap_or("failed")
                };
                println!("{}  {state}", result["id"].as_str().unwrap_or_default());
                if let Some(msg) = result["error"].as_str() {
                    println!("{msg}");
                }
            }
            let code = if result["timeout"] == true {
                124
            } else if result.get("status").is_some() {
                1
            } else {
                result["exit_code"].as_i64().unwrap_or(1) as i32
            };
            if code != 0 {
                std::process::exit(code);
            }
            return Ok(());
        }
        Action::Summary { limit } => {
            let overview = concise::summary(&project, limit)?;
            if !cli.json {
                println!(
                    "{} active  {} failed or lost",
                    overview["active"], overview["failed"]
                );
                for row in overview["runs"].as_array().into_iter().flatten() {
                    println!(
                        "{:<24} {:<10} {}",
                        row["id"].as_str().unwrap_or_default(),
                        row["status"].as_str().unwrap_or_default(),
                        row["name"]
                            .as_str()
                            .or(row["command"].as_str())
                            .unwrap_or_default()
                    );
                }
                for key in ["omitted", "unreadable"] {
                    if let Some(n) = overview.get(key) {
                        println!("{n} {key}");
                    }
                }
                return Ok(());
            }
            overview
        }
        Action::Supervise { id } => return project.supervise(&id),
        Action::Location => json!(lifecycle::display_path(&project.storage)),
        Action::Stats { target } => {
            let value = metrics::stats(&project, target.as_deref())?;
            if !cli.json {
                metrics::print(&value);
                return Ok(());
            }
            value
        }
        Action::Activity => {
            let rows = project.active_runs()?;
            json!(rows.iter().map(|r|json!({
                "id":r.id,"name":r.name,"status":r.status,"pid":r.pid,
                "actor":r.actor,"owner":r.owner,"pinned":r.pinned,
                "pending_restart":r.status=="stopping" && project.pending_restart(r).ok().flatten().is_some()
            })).collect::<Vec<_>>())
        }
        Action::Ps {
            target,
            active_only,
        } => {
            if let Some(target) = target {
                let run = project.resolve(&target)?;
                endpoints::ps(&project, &[run], true, |run| project.run_details(run)).remove(0)
            } else {
                let runs = if active_only {
                    project.active_runs()?
                } else {
                    project.list()?
                };
                json!(endpoints::ps(&project, &runs, false, |run| {
                    project.run_details(run)
                }))
            }
        }
        Action::Prune {
            keep,
            apply,
            ids_stdin,
        } => {
            let ids = if ids_stdin {
                Some(
                    serde_json::from_reader(io::stdin().lock())
                        .context("reading previewed run IDs")?,
                )
            } else {
                None
            };
            json!(project.prune(keep, apply, ids.as_ref())?)
        }
        Action::ListTasks { query } => {
            catalog::Catalog::load(&project)?.list(&project, &query, 0, usize::MAX)
        }
        Action::RunTask {
            name,
            params_stdin,
            ports,
        } => {
            project.ports = ports.into_iter().collect();
            let params = if params_stdin {
                serde_json::from_reader(io::stdin().lock())?
            } else {
                catalog::Parameters::default()
            };
            json!(catalog::Catalog::load(&project)?.run(&project, &name, &params, actor)?)
        }
        Action::Task { name } => json!(task::launch(&project, name, actor)?),
        Action::ExecuteTask { digest } => std::process::exit(task::execute(&project, &digest)?),
        Action::Run {
            name,
            ttl,
            ports,
            argv,
        } => {
            project.ports = ports.into_iter().collect();
            anyhow::ensure!(ttl.is_none() || cli.agent, "--ttl requires --agent");
            project.lifetime = lifetime::Lifetime::new(ttl, None)?;
            json!(project.launch(name, argv, project.cwd.clone(), actor)?)
        }
        Action::Stop {
            target,
            force,
            no_wait,
        } => {
            let run = project.stop(&target, actor, lease::Control::stop(force))?;
            json!(if no_wait {
                run
            } else {
                project.wait_for_stop(run)?
            })
        }
        Action::CancelRestart { target } => {
            anyhow::ensure!(!cli.agent, "only humans can cancel a pending restart");
            project.cancel_restart(&target)?;
            json!("Restart cancelled")
        }
        Action::StopAgentRuns { owner } => {
            anyhow::ensure!(!cli.agent, "only humans can stop all agent runs");
            let (requested, skipped, cancelled) = project.stop_agent_runs(owner.as_deref())?;
            if !cli.json {
                println!("Agent runs requested to stop: {requested}");
                if cancelled > 0 {
                    println!("Pending restarts cancelled: {cancelled}");
                }
                return Ok(());
            }
            let mut result = json!({ "requested": requested });
            if !skipped.is_empty() {
                result["skipped"] = json!(skipped);
            }
            if cancelled > 0 {
                result["cancelled_restarts"] = json!(cancelled);
            }
            result
        }
        Action::Restart { target } => json!(project.restart(&target, actor)?),
        Action::Crossfade { target } => json!(project.crossfade(&target, actor)?),
        Action::Pin { target } => {
            anyhow::ensure!(!cli.agent, "only humans can pin runs");
            json!(project.pin(&target, true)?)
        }
        Action::Adopt { target } => {
            anyhow::ensure!(!cli.agent, "only humans can adopt agent runs");
            json!(project.adopt(&target)?)
        }
        Action::Unpin { target } => {
            anyhow::ensure!(!cli.agent, "only humans can unpin runs");
            json!(project.pin(&target, false)?)
        }
        Action::Up { service, ports } => {
            project.ports = ports.into_iter().collect();
            json!(services::up(&project, &service, actor)?)
        }
        Action::Plan { service } => json!(services::plan(&project, &service)?),
        Action::Health { target } => health::inspect(&project, &target)?,
        Action::Graph => services::graph::snapshot(&project)?,
        Action::Groups => json!(services::groups(&project)?),
        Action::Down {
            service,
            plan,
            expect,
        } => {
            if plan {
                services::inspect::preview(&project, &service, actor)?
            } else {
                json!(services::down(
                    &project,
                    &service,
                    actor,
                    expect.as_deref()
                )?)
            }
        }
        Action::Explain { target } => services::inspect::explain(&project, &target, actor)?,
        Action::Doctor => services::inspect::doctor(&project)?,
        Action::Wait { target, timeout } => json!(project.wait(&target, timeout)?),
        Action::Logs {
            target,
            cursor,
            plain,
        } => {
            let page = if plain {
                project.plain_logs(&target, cursor, 65536)?
            } else {
                project.logs(&target, cursor)?
            };
            if !cli.json {
                io::stdout().write_all(page.text.as_bytes())?;
                return Ok(());
            }
            json!(page)
        }
    };
    if cli.json {
        println!("{}", serde_json::to_string(&value)?);
    } else {
        print_result(&value)?;
    }
    Ok(())
}
fn print_result(value: &Value) -> Result<()> {
    if display::diagnostic(value) {
        return Ok(());
    }
    if value.get("edges").is_some() {
        println!("{}", serde_json::to_string_pretty(value)?);
        return Ok(());
    }
    if let Some(tasks) = value["tasks"].as_array() {
        if let Some(warning) = value["warning"].as_str() {
            eprintln!("{warning}");
        }
        for t in tasks {
            println!(
                "{}  [{}]{}",
                t["name"].as_str().unwrap_or_default(),
                t["source"].as_str().unwrap_or_default(),
                t["unavailable"]
                    .as_str()
                    .map(|s| format!("  ({s})"))
                    .unwrap_or_default()
            );
            if let Some(argv) = t["argv"].as_array() {
                println!(
                    "  {}",
                    argv.iter()
                        .filter_map(Value::as_str)
                        .collect::<Vec<_>>()
                        .join(" ")
                );
            }
        }
        return Ok(());
    }
    if let Some(runs) = value.get("runs") {
        return print_result(runs);
    }
    if let Some(items) = value.as_array() {
        if items.is_empty() {
            println!("No runs in this project.");
        }
        for item in items {
            print_result(item)?;
        }
    } else if let Some(path) = value.as_str() {
        println!("{path}");
    } else if value.get("id").is_some() {
        let s = |key: &str| value[key].as_str().unwrap_or("-");
        println!(
            "{}  {:<11}  {}  [{}]  {}",
            s("id"),
            s("status"),
            s("name"),
            s("actor"),
            value["argv"]
                .as_array()
                .context("missing argv")?
                .iter()
                .filter_map(Value::as_str)
                .collect::<Vec<_>>()
                .join(" ")
        );
        if let Some(owner) = value["owner"].as_str() {
            println!("  Session  {owner}");
        }
        if let Some(reason) = value["reason"].as_str() {
            println!("  Reason  {reason}");
        }
        if let Some(attempts) = value["recovery"]["retries"].as_u64() {
            println!("  Retries  {attempts}/{}", value["recovery"]["max_retries"]);
        }
        if value["pending_restart"].is_object() {
            println!("  Restart pending");
        }
        if let Some(ports) = value["reserved_ports"].as_array() {
            println!(
                "  TCP reserved   {}",
                ports
                    .iter()
                    .map(Value::to_string)
                    .collect::<Vec<_>>()
                    .join(", ")
            );
        }
        if let Some(ports) = value["ports"].as_array() {
            let ports = ports.iter().map(Value::to_string).collect::<Vec<_>>();
            println!("  TCP listening  {}", ports.join(", "));
        }
        if let Some(urls) = value["urls"].as_array() {
            let urls = urls.iter().filter_map(Value::as_str).collect::<Vec<_>>();
            println!("  URLs from log  {}", urls.join(", "));
        }
        if let Some(error) = value["error"].as_str() {
            eprintln!("{error}");
        }
        if let Some(message) = value["log_warning"]["message"].as_str() {
            eprintln!(
                "  Log warning  {message} ({} bytes dropped)",
                value["log_warning"]["dropped_bytes"]
            );
        }
    } else {
        bail!("unexpected response")
    }
    Ok(())
}
