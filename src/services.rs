use crate::port_claims::{self, Ports};
use crate::shutdown::Shutdown;
use crate::store::{Actor, Project, Run, check_name, lock_file, write_json};
use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    io::ErrorKind,
    net::{SocketAddr, TcpStream},
    path::PathBuf,
    thread,
    time::{Duration, Instant},
};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Manifest {
    services: BTreeMap<String, Service>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Service {
    #[serde(default)]
    argv: Vec<String>,
    #[serde(default)]
    depends_on: Vec<String>,
    #[serde(default)]
    cwd: PathBuf,
    ready_tcp: Option<u16>,
    #[serde(default)]
    ports: Ports,
    shutdown: Option<Shutdown>,
}
#[derive(Clone, Serialize, Deserialize)]
struct Claim {
    id: String,
    owned: bool,
}
type Claims = BTreeMap<String, Vec<Claim>>;
pub(crate) fn protected(project: &Project) -> Result<BTreeSet<String>> {
    Ok(claims(project)?
        .into_values()
        .flatten()
        .map(|claim| claim.id)
        .collect())
}

pub fn groups(project: &Project) -> Result<Vec<String>> {
    Ok(claims(project)?.into_keys().collect())
}

// Called while holding the project lock. A restart transfers the original
// group's ownership to the new generation, including shared memberships.
pub fn transfer(project: &Project, old: &str, new: &str) -> Result<()> {
    let mut receipts = claims(project)?;
    let mut changed = false;
    for claim in receipts.values_mut().flatten().filter(|c| c.id == old) {
        claim.id = new.to_owned();
        changed = true;
    }
    if changed {
        write_json(&project.storage.join("groups.json"), &receipts)?;
    }
    Ok(())
}

fn read_manifest(project: &Project) -> Result<Manifest> {
    let path = project.root.join("runfader.json");
    Ok(serde_json::from_slice(
        &fs::read(&path).with_context(|| format!("reading {}", path.display()))?,
    )?)
}
fn claims(project: &Project) -> Result<Claims> {
    match fs::read(project.storage.join("groups.json")) {
        Ok(bytes) => Ok(serde_json::from_slice(&bytes)?),
        Err(err) if err.kind() == ErrorKind::NotFound => Ok(Claims::new()),
        Err(err) => Err(err.into()),
    }
}
pub(crate) fn claimed_by_other_group(
    project: &Project,
    id: &str,
    owner: Option<&str>,
) -> Result<bool> {
    Ok(claims(project)?.iter().any(|(name, claims)| {
        Some(name.as_str()) != owner && claims.iter().any(|claim| claim.id == id)
    }))
}
pub(crate) fn retire_claim(project: &Project, group: &str, id: &str) -> Result<()> {
    let mut groups = claims(project)?;
    if let Some(claims) = groups.get_mut(group) {
        let before = claims.len();
        claims.retain(|claim| claim.id != id || !claim.owned);
        if before != claims.len() {
            if claims.is_empty() {
                groups.remove(group);
            }
            write_json(&project.storage.join("groups.json"), &groups)?;
        }
    }
    Ok(())
}
pub fn restart_policy(project: &Project, run: &Run) -> Result<Option<Shutdown>> {
    if !run.manifest_service && run.shutdown.is_some() {
        return Ok(None);
    }
    let saved = run.shutdown.clone();
    let Some(name) = &run.name else {
        return Ok(saved);
    };
    if !project.root.join("runfader.json").exists() {
        return Ok(saved);
    }
    let manifest = read_manifest(project)?;
    if let Some(service) = manifest.services.get(name)
        && service.argv == run.argv
        && project
            .root
            .join(&service.cwd)
            .canonicalize()
            .ok()
            .as_deref()
            .map(crate::lifecycle::display_path)
            .as_ref()
            == Some(&run.cwd)
    {
        let policy = service.shutdown.clone().unwrap_or_default();
        policy.validate()?;
        return Ok(Some(policy));
    }
    Ok(saved)
}

fn group_guard(project: &Project, name: &str) -> Result<fs::File> {
    use sha2::{Digest, Sha256};
    let key = format!("{:x}", Sha256::digest(name));
    let file = lock_file(&project.storage.join(format!("group-{key}.lock")))?;
    file.try_lock()
        .with_context(|| format!("group {name} is changing"))?;
    Ok(file)
}
fn visit(
    name: &str,
    manifest: &Manifest,
    visiting: &mut BTreeSet<String>,
    order: &mut Vec<String>,
) -> Result<()> {
    check_name(name)?;
    if order.iter().any(|s| s == name) {
        return Ok(());
    }
    ensure!(
        visiting.insert(name.into()),
        "dependency cycle through {name}"
    );
    let task = manifest
        .services
        .get(name)
        .with_context(|| format!("unknown service {name}"))?;
    ensure!(
        !task.argv.is_empty() || !task.depends_on.is_empty(),
        "{name} needs argv or depends_on"
    );
    ensure!(
        !task.argv.is_empty() || task.ready_tcp.is_none(),
        "a group cannot have ready_tcp"
    );
    if let Some(policy) = &task.shutdown {
        ensure!(
            !task.argv.is_empty(),
            "shutdown belongs on a service with argv"
        );
        policy
            .validate()
            .with_context(|| format!("invalid shutdown for {name}"))?;
    }
    for dep in &task.depends_on {
        visit(dep, manifest, visiting, order)?;
    }
    visiting.remove(name);
    order.push(name.into());
    Ok(())
}
pub fn plan(project: &Project, name: &str) -> Result<Vec<String>> {
    let m = read_manifest(project)?;
    order(&m, name)
}
fn order(m: &Manifest, name: &str) -> Result<Vec<String>> {
    let mut order = Vec::new();
    visit(name, m, &mut BTreeSet::new(), &mut order)?;
    let mut owners = BTreeMap::new();
    for key in &order {
        let service = &m.services[key];
        for port in &service.ports {
            ensure!(
                !service.argv.is_empty(),
                "declare TCP port {port} on a process, not group {key}"
            );
            if let Some(other) = owners.insert(port, key) {
                bail!("TCP port {port} is declared by both {other} and {key}");
            }
        }
    }
    Ok(order)
}
pub fn up(project: &Project, name: &str, actor: Actor) -> Result<Vec<Run>> {
    start(project, name, actor, false)
}

pub fn start_task(project: &Project, name: &str, actor: Actor) -> Result<Vec<Run>> {
    start(project, name, actor, true)
}

fn start(project: &Project, name: &str, actor: Actor, reuse_leaf: bool) -> Result<Vec<Run>> {
    let mut manifest = read_manifest(project)?;
    if let Some(service) = manifest.services.get_mut(name) {
        service.ports.extend(&project.ports);
    }
    let order = order(&manifest, name)?;
    let _guard = project.exclusive()?;
    let _group_guard = group_guard(project, name)?;
    if reuse_leaf
        && order.len() == 1
        && let Some(run) = project.named(name)?.filter(Run::active)
    {
        project.check_available(&run)?;
        port_claims::check_reuse(&run, &manifest.services[name].ports)?;
        return Ok(vec![run]);
    }
    // Catch conflicts visible now before starting any dependency. Each new
    // supervisor checks again when it takes ownership of its ports.
    if order.len() > 1 {
        let mut pending = Ports::new();
        for key in &order {
            let ports = &manifest.services[key].ports;
            if !ports.is_empty() {
                if let Some(run) = project.named(key)?.filter(Run::active) {
                    port_claims::check_reuse(&run, ports)?;
                } else {
                    pending.extend(ports);
                }
            }
        }
        port_claims::acquire(project, &pending, false)?;
    }
    let mut groups = claims(project)?;
    let mut result = Vec::new();
    let mut launch = project.clone();
    launch.lifetime.set_group(name);
    for key in order {
        let service = &manifest.services[&key];
        if service.argv.is_empty() {
            continue;
        }
        let dir = project.root.join(&service.cwd).canonicalize()?;
        launch.ports.clone_from(&service.ports);
        let before = project.named(&key)?.filter(Run::active);
        let run = launch.start_locked(
            Some(key),
            service.argv.clone(),
            dir,
            actor,
            None,
            Some(service.shutdown.clone().unwrap_or_default()),
        )?;
        let owned = before.as_ref().is_none_or(|r| r.id != run.id)
            || groups.values().flatten().any(|c| c.id == run.id && c.owned);
        let group = groups.entry(name.to_owned()).or_default();
        if !group.iter().any(|c| c.id == run.id) {
            group.push(Claim {
                id: run.id.clone(),
                owned,
            });
            write_json(&project.storage.join("groups.json"), &groups)?;
        }
        if let Some(port) = service.ready_tcp {
            let address = SocketAddr::from(([127, 0, 0, 1], port));
            let verify_owner = cfg!(any(windows, target_os = "linux"))
                && run.reserved_ports.iter().any(|p| p.get() == port);
            let deadline = Instant::now() + Duration::from_secs(10);
            loop {
                ensure!(
                    project.resolve(&run.id)?.active(),
                    "{} exited before readiness",
                    run.id
                );
                if TcpStream::connect_timeout(&address, Duration::from_millis(150)).is_ok()
                    && (!verify_owner || crate::endpoints::listening(project, &run, port))
                {
                    break;
                }
                if Instant::now() >= deadline {
                    bail!(
                        "{} did not open port {port}; inspect logs or use down {name}",
                        run.id
                    );
                }
                thread::sleep(Duration::from_millis(100));
            }
        } else {
            ensure!(
                run.status != "failed",
                "{} failed; inspect its logs",
                run.id
            );
        }
        result.push(run);
    }
    Ok(result)
}
pub fn down(project: &Project, name: &str, actor: Actor) -> Result<Vec<Run>> {
    let guard = project.exclusive()?;
    let _group_guard = group_guard(project, name)?;
    let mut groups = claims(project)?;
    let group = groups
        .get(name)
        .cloned()
        .with_context(|| format!("no recorded up for {name}"))?;
    let mut targets = Vec::new();
    for claim in group.iter().rev() {
        let shared = groups
            .iter()
            .any(|(other, cs)| other != name && cs.iter().any(|c| c.id == claim.id));
        if claim.owned && !shared {
            let run = project.resolve(&claim.id)?;
            let transition = project.transition_guard(&run)?;
            if run.active() || run.status == "lost" {
                project.authorize(&run, actor, crate::lease::Control::Down)?;
                targets.push((run, transition));
            }
        }
    }
    // Relinquish shared claims before unlocking, so concurrent group shutdowns
    // can correctly determine who still owns a dependency.
    groups
        .get_mut(name)
        .unwrap()
        .retain(|c| targets.iter().any(|(r, _)| r.id == c.id));
    write_json(&project.storage.join("groups.json"), &groups)?;
    drop(guard);
    let mut stopped = Vec::new();
    for (run, _) in &targets {
        let pending = project.stop(&run.id, actor, crate::lease::Control::Down)?;
        stopped.push(project.wait_for_stop(pending)?);
    }
    let _guard = project.exclusive()?;
    let mut groups = claims(project)?;
    groups.remove(name);
    write_json(&project.storage.join("groups.json"), &groups)?;
    Ok(stopped)
}
