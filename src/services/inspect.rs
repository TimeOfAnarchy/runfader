//! Read-only diagnostics use the same receipt and authorization rules as control.
use super::{Claims, Manifest, claims, config, graph, shared};
use crate::{
    lease::Control,
    store::{Actor, Project, Run, now},
};
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};

fn others(groups: &Claims, id: &str, except: &str) -> Vec<String> {
    groups
        .iter()
        .filter(|(name, cs)| name.as_str() != except && cs.iter().any(|c| c.id == id))
        .map(|(name, _)| name.clone())
        .collect()
}

pub fn preview(project: &Project, name: &str, actor: Actor) -> Result<Value> {
    let _guard = project.exclusive()?;
    plan(project, name, actor, &claims(project)?)
}

pub(super) fn plan(project: &Project, name: &str, actor: Actor, groups: &Claims) -> Result<Value> {
    let group = groups
        .get(name)
        .with_context(|| format!("no recorded up for {name}"))?;
    let mut steps = Vec::new();
    let mut can_apply = true;
    for claim in group.iter().rev() {
        let run = project.resolve(&claim.id)?;
        let mut blocked = None;
        let action = if !claim.owned {
            "independent"
        } else if shared(groups, name, &run.id) {
            "shared"
        } else if !run.active() && run.status != "lost" {
            "finished"
        } else if project.transitioning(&run)? {
            blocked = Some("generation is changing".to_string());
            "blocked"
        } else if let Err(e) = project.authorize(&run, actor, Control::Down) {
            blocked = Some(format!("{e:#}"));
            "blocked"
        } else if run.status == "lost" {
            "recover"
        } else {
            "stop"
        };
        can_apply &= blocked.is_none();
        steps.push(json!({
            "id":run.id, "name":run.name, "status":run.status, "action":action,
            "shared_with":others(groups, &run.id, name), "blocked":blocked,
            "pinned":run.pinned, "owner":run.owner, "actor":run.actor,
            "force_after_ms":run.shutdown.as_ref().map(|s|&s.force_after_ms),
        }));
    }
    let mut result = json!({"service":name,"steps":steps,"can_apply":can_apply});
    result["token"] = json!(format!(
        "{:x}",
        Sha256::digest(serde_json::to_vec(&result)?)
    ));
    Ok(result)
}

pub fn explain(project: &Project, target: &str, actor: Actor) -> Result<Value> {
    let groups = claims(project)?;
    let manifest: Manifest = config(project, "runfader.json")?.unwrap_or_default();
    let exact = target.starts_with("r-");
    let run = if exact {
        Some(project.resolve(target)?)
    } else {
        project.named(target)?
    };
    let name = run
        .as_ref()
        .and_then(|r| r.name.as_deref())
        .unwrap_or(target);
    ensure!(
        run.is_some() || groups.contains_key(name) || manifest.services.contains_key(name),
        "unknown service or run {target}"
    );
    let mut response = json!({"target":target, "service":name});
    let mut downstream = BTreeMap::<&str, Vec<&str>>::new();
    for (id, service) in &manifest.services {
        for dep in &service.depends_on {
            downstream.entry(dep).or_default().push(id);
        }
    }
    let mut dependents = BTreeSet::new();
    let mut todo = vec![name];
    while let Some(node) = todo.pop() {
        for &other in downstream.get(node).into_iter().flatten() {
            if other != name && dependents.insert(other) {
                todo.push(other);
            }
        }
    }
    response["dependents"] = json!(dependents);
    response["dependencies"] = json!(
        manifest
            .services
            .get(name)
            .map(|s| s.depends_on.as_slice())
            .unwrap_or_default()
    );
    if let Some(map) = config::<Value>(project, "runfader.map.json")? {
        let links: Vec<_> = map["links"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|link| link["from"] == name || link["to"] == name)
            .map(|link| json!({"from":link["from"],"to":link["to"],"label":link["label"]}))
            .collect();
        response["runtime_links"] = json!(links);
    }
    if !exact && groups.contains_key(name) {
        response["down"] = plan(project, name, actor, &groups)?;
    }
    if let Some(r) = run {
        let mut row=crate::endpoints::ps(project,std::slice::from_ref(&r),true,|r|json!({
            "id":r.id,"name":r.name,"status":r.status,"pid":r.pid.filter(|_|r.active()),"actor":r.actor,
            "client":r.client,"owner":r.owner,"reason":r.reason,"pinned":r.pinned,
            "reserved_ports":r.reserved_ports,"lifetime":r.lifetime,"previous":r.previous,
            "error":r.error,"log_warning":r.log_warning,"exit_code":r.exit_code,
            "force_after_ms":r.shutdown.as_ref().map(|s|&s.force_after_ms),
            "has_shutdown_command":r.shutdown.as_ref().is_some_and(|s|s.argv.is_some()),
        })).remove(0);
        row["groups"] = json!(others(&groups, &r.id, ""));
        row["adopted"] = json!(r.adopted);
        row["recovery"] = json!(r.recovery);
        row["pending_restart"] = json!(project.pending_restart(&r)?);
        if r.active() || r.status == "lost" {
            row["stop_blocked"] = json!(
                project
                    .authorize(&r, actor, Control::Stop)
                    .err()
                    .map(|e| format!("{e:#}"))
            );
        }
        if let Some(probe) = &r.probe {
            row["probe"] = json!({"port":probe.port(&r),"http":probe.http});
        }
        response["run"] = row;
    }
    Ok(response)
}

fn issue(issues: &mut Vec<Value>, code: &str, id: &str, message: impl ToString) {
    issues.push(json!({"code":code,"target":id,"message":message.to_string()}));
}

pub fn doctor(project: &Project) -> Result<Value> {
    let inventory = project.inventory()?;
    let mut issues = Vec::new();
    let mut active = 0;
    let mut bytes = 0u64;
    let mut protected = BTreeSet::new();
    let mut names = BTreeSet::new();
    for entry in &inventory.issues {
        issue(&mut issues, "unreadable_record", &entry.id, &entry.error);
    }
    let runs: BTreeMap<&str, &Run> = inventory.runs.iter().map(|r| (r.id.as_str(), r)).collect();
    match claims(project) {
        Err(e) => issue(
            &mut issues,
            "invalid_groups",
            "groups.json",
            format!("{e:#}"),
        ),
        Ok(groups) => {
            for (name, members) in groups {
                for member in members {
                    if !runs.contains_key(member.id.as_str()) {
                        issue(
                            &mut issues,
                            "missing_member",
                            &name,
                            format!("Missing or unreadable member {}", member.id),
                        );
                    }
                    protected.insert(member.id);
                    protected.extend(member.family);
                }
            }
        }
    }
    for run in &inventory.runs {
        let id = &run.id;
        active += usize::from(run.active());
        if let Some(name) = &run.name
            && run.active()
        {
            names.insert(name.as_str());
        }
        if run.active() || run.pinned || run.status == "lost" {
            protected.insert(id.clone());
        }
        if run.status == "lost" {
            issue(
                &mut issues,
                "lost_supervisor",
                id,
                "Check the original process before recovery",
            );
        }
        if let Some(warning) = &run.log_warning {
            issue(
                &mut issues,
                "log_warning",
                id,
                format!(
                    "{} ({} bytes dropped)",
                    warning.message, warning.dropped_bytes
                ),
            );
        }
        if let Some(since) = run.stop_requested_ms
            && run.status == "stopping"
            && now().saturating_sub(since) > 30_000
        {
            issue(
                &mut issues,
                "slow_shutdown",
                id,
                "Still draining after 30 seconds. Inspect logs before forcing a stop",
            );
        }
        if project.pending_restart(run).ok().flatten().is_some() {
            issue(
                &mut issues,
                "pending_restart",
                id,
                "A replacement is waiting for shutdown",
            );
        }
        if run.argv.first().is_some_and(|s| s == crate::task::MARKER)
            && let Err(e) = crate::task::validate_restart(project, run)
        {
            issue(&mut issues, "unavailable_recipe", id, format!("{e:#}"));
        }
        if let Ok(files) = std::fs::read_dir(project.dir(id)?) {
            bytes = bytes.saturating_add(
                files
                    .flatten()
                    .filter(|f| f.file_type().is_ok_and(|t| t.is_file()))
                    .filter_map(|f| f.metadata().ok())
                    .map(|m| m.len())
                    .sum::<u64>(),
            );
        }
    }
    if let Err(e) = graph::snapshot(project) {
        issue(&mut issues, "invalid_map", "graph", format!("{e:#}"));
    }
    if let Ok(Some(manifest)) = config::<Manifest>(project, "runfader.json") {
        for (name, service) in manifest.services {
            if service.argv.is_empty() || names.contains(name.as_str()) {
                continue;
            }
            if !project.root.join(&service.cwd).is_dir() {
                issue(
                    &mut issues,
                    "missing_cwd",
                    &name,
                    "Working directory is unavailable",
                );
            }
            let mut ports = service.reservations();
            if service.crossfade_port.is_some() {
                ports.extend(service.ready_tcp.and_then(std::num::NonZeroU16::new));
            }
            if !ports.is_empty()
                && let Err(e) = crate::port_claims::inspect(project, &ports)
            {
                issue(&mut issues, "port_unavailable", &name, format!("{e:#}"));
            }
        }
    }
    Ok(
        json!({"ok":issues.is_empty(),"issues":issues,"active":active,"records":runs.len(),
        "protected":protected.into_iter().filter(|id| runs.contains_key(id.as_str())).count(),"record_bytes":bytes}),
    )
}
