use super::{Manifest, claims, config, dependencies, validate_ports};
use crate::store::{Project, Run};
use anyhow::{Context, Result, ensure};
use serde::Deserialize;
use serde_json::{Map, Value, json};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Default, Deserialize)]
struct Decoration {
    #[serde(default)]
    nodes: Map<String, Value>,
    #[serde(default)]
    links: Vec<Map<String, Value>>,
}

// Task discovery and the process map must route a given alias to the same service.
pub(crate) fn aliases(
    nodes: Option<&Map<String, Value>>,
    has_service: impl Fn(&str) -> bool,
) -> Result<BTreeMap<&str, &str>> {
    let mut aliases = BTreeMap::new();
    for (id, meta) in nodes.into_iter().flatten() {
        ensure!(has_service(id), "unknown map service {id}");
        if let Some(task) = meta.get("task") {
            let label = task.as_str().context("task alias must be a string")?;
            ensure!(
                !label.is_empty() && aliases.insert(label, id.as_str()).is_none(),
                "invalid or duplicate task alias: {label}"
            );
        }
    }
    Ok(aliases)
}

fn details(run: &Run) -> Value {
    let mut row = json!({
        "id": run.id, "status": run.status, "pid": run.pid.filter(|_| run.active()),
        "owner": run.client.as_ref().map_or_else(|| json!(run.actor), |s| json!(s)),
        "session": run.owner, "reason": run.reason, "exit": run.exit_code,
        "pinned": run.pinned, "started": run.created_ms, "stoppingSince": run.stop_requested_ms,
        "shutdown": run.shutdown, "error": run.error, "crossfade": run.crossfade,
        "actor":run.actor,"lifetime":run.lifetime,"adopted":run.adopted,
        "probe":run.probe,"recovery":run.recovery,"log_warning":run.log_warning,
        "reserved_ports":run.reserved_ports,
    });
    row.as_object_mut()
        .unwrap()
        .retain(|_, value| !value.is_null());
    row
}

fn standalone(run: &Run) -> Value {
    if let Some(slot) = &run.crossfade {
        return json!({"id":format!("@{}",run.id), "label":format!("{} · :{}",slot.service,slot.port), "kind":"run","status":run.status,"run":details(run)});
    }
    let label = if run.argv.first().is_some_and(|s| s == crate::task::MARKER) {
        run.argv.get(2).cloned()
    } else {
        run.name.clone()
    }
    .unwrap_or_else(|| run.argv.join(" "));
    json!({"id":format!("@{}",run.id),"label":label,"kind":"run","status":run.status,"run":details(run)})
}

pub fn snapshot(project: &Project) -> Result<Value> {
    let manifest: Manifest = config(project, "runfader.json")?.unwrap_or_default();
    let map: Decoration = config(project, "runfader.map.json")?.unwrap_or_default();
    aliases(Some(&map.nodes), |id| manifest.services.contains_key(id))?;
    let order = dependencies(&manifest, manifest.services.keys().map(String::as_str))?;
    let mut inventory = project.visible_runs(manifest.services.keys().cloned().collect())?;
    let runs = inventory.runs;
    let receipts = claims(project).unwrap_or_else(|e| {
        inventory.issues.push(crate::store::RecordIssue {
            id: "groups.json".into(),
            error: format!("{e:#}"),
        });
        Default::default()
    });
    let mut latest = BTreeMap::new();
    for run in &runs {
        // The inventory is ordered newest first.
        if let Some(name) = run.name.as_deref() {
            latest.entry(name).or_insert(run);
        }
    }

    let mut members: BTreeMap<&str, BTreeSet<&str>> = BTreeMap::new();
    let mut consumers = BTreeMap::<&str, usize>::new();
    for service in manifest.services.values() {
        for dep in &service.depends_on {
            *consumers.entry(dep).or_default() += 1;
        }
    }
    let mut attached = BTreeSet::new();
    let mut nodes = BTreeMap::new();
    let mut edges = Vec::new();
    for id in order {
        let service = &manifest.services[id];
        let group = service.argv.is_empty();
        let mut leaves = BTreeSet::new();
        for dep in &service.depends_on {
            let remaining = consumers.get_mut(dep.as_str()).unwrap();
            *remaining -= 1;
            if *remaining == 0 {
                // Move the closure on its last use instead of retaining every
                // ancestor's copy in a long chain.
                leaves.append(&mut members.remove(dep.as_str()).unwrap());
            } else {
                leaves.extend(&members[dep.as_str()]);
            }
            edges.push(json!({"from":id,"to":dep,"type":"dependency"}));
        }
        if !group {
            leaves.insert(id);
        }
        let mut active = 0;
        let mut draining = false;
        for run in leaves.iter().filter_map(|key| latest.get(key)) {
            active += usize::from(run.active());
            draining |= run.status == "stopping";
        }
        let run = latest.get(id).copied().filter(|_| !group);
        let status = if !group {
            run.map_or("idle", |r| r.status.as_str())
        } else if draining {
            "stopping"
        } else if active == 0 {
            "idle"
        } else if active == leaves.len() {
            "running"
        } else {
            "partial"
        };
        let mut node = json!({"id":id,"label":id,"kind":if group {"group"} else {"service"},
            "status":status,"active":active,"total":leaves.len(),"claimed":receipts.contains_key(id)});
        if let Some(run) = run {
            node["run"] = details(run);
            attached.insert(&run.id);
        }
        if let Some(meta) = map.nodes.get(id) {
            let meta = meta
                .as_object()
                .with_context(|| format!("invalid map node {id}"))?;
            for key in ["label", "description", "task"] {
                if let Some(value) = meta.get(key) {
                    let text = value
                        .as_str()
                        .with_context(|| format!("invalid {key} for {id}"))?;
                    if !text.is_empty() {
                        node[key] = json!(text);
                    }
                }
            }
        }
        nodes.insert(id, node);
        if consumers.contains_key(id) {
            members.insert(id, leaves);
        } else {
            // A port collision anywhere in a launch closure also occurs at its root.
            validate_ports(&manifest, leaves.iter().copied())?;
        }
    }
    for link in map.links {
        let field = |key| link.get(key).and_then(Value::as_str);
        let (Some(from), Some(to), Some(label)) = (field("from"), field("to"), field("label"))
        else {
            anyhow::bail!("each runtime link needs from, to and label strings");
        };
        ensure!(
            nodes.contains_key(from) && nodes.contains_key(to) && !label.trim().is_empty(),
            "invalid runtime link {from} -> {to}: {label}"
        );
        edges.push(json!({"from":from,"to":to,"type":"runtime","label":label}));
    }
    let mut nodes: Vec<_> = nodes.into_values().collect();
    nodes.extend(
        runs.iter()
            .filter(|r| r.active() && !attached.contains(&r.id))
            .map(standalone),
    );
    let mut memberships = BTreeMap::<&str, Vec<&str>>::new();
    for (group, claims) in &receipts {
        for claim in claims {
            memberships.entry(&claim.id).or_default().push(group);
        }
    }
    for node in &mut nodes {
        if let Some(id) = node["run"]["id"].as_str() {
            let groups = memberships.get(id);
            let pending = if node["status"] == "stopping" {
                runs.iter()
                    .find(|r| r.id == id)
                    .and_then(|r| project.pending_restart(r).ok().flatten())
            } else {
                None
            };
            if let Some(groups) = groups {
                node["run"]["groups"] = json!(groups);
            }
            if let Some(pending) = pending {
                node["run"]["pending_restart"] = json!(pending);
            }
        }
    }
    let mut result = json!({"nodes":nodes,"edges":edges});
    if !inventory.issues.is_empty() {
        result["warnings"] = json!(inventory.issues);
    }
    Ok(result)
}
