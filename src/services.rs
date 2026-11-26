use crate::port_claims::{self, Ports};
use crate::shutdown::Shutdown;
use crate::store::{Actor, Project, Run, check_name, lock_file, write_json};
use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    io::ErrorKind,
    net::{SocketAddr, TcpStream},
    path::PathBuf,
    thread,
    time::{Duration, Instant},
};

pub mod graph;

#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct Manifest {
    #[serde(default)]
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
    crossfade_port: Option<std::num::NonZeroU16>,
    #[serde(default)]
    ports: Ports,
    shutdown: Option<Shutdown>,
}
#[derive(Clone, Serialize, Deserialize)]
struct Claim {
    id: String,
    owned: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    family: Option<String>,
}
type Claims = BTreeMap<String, Vec<Claim>>;
pub(crate) fn protected(project: &Project) -> Result<BTreeSet<String>> {
    Ok(claims(project)?
        .into_values()
        .flatten()
        .flat_map(|claim| std::iter::once(claim.id).chain(claim.family))
        .collect())
}

pub fn groups(project: &Project) -> Result<Vec<String>> {
    Ok(claims(project)?.into_keys().collect())
}

// Called while holding the project lock. A restart transfers the original
// group's ownership to the new generation, including shared memberships.
pub fn transfer(project: &Project, old: &str, new: &Run) -> Result<()> {
    let mut receipts = claims(project)?;
    let mut changed = false;
    for claim in receipts.values_mut().flatten().filter(|c| c.id == old) {
        claim.id.clone_from(&new.id);
        claim.family = new.crossfade.as_ref().map(|s| s.family.clone());
        changed = true;
    }
    if changed {
        write_json(&project.storage.join("groups.json"), &receipts)?;
    }
    Ok(())
}

fn config<T: DeserializeOwned>(project: &Project, name: &str) -> Result<Option<T>> {
    let bytes = match fs::read(project.root.join(name)) {
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(None),
        result => result.with_context(|| format!("reading {name}"))?,
    };
    let bytes = bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(&bytes);
    ensure!(
        bytes.iter().find(|b| !b.is_ascii_whitespace()) == Some(&b'{'),
        "{name} must be a JSON object"
    );
    serde_json::from_slice(bytes)
        .map(Some)
        .with_context(|| format!("parsing {name}"))
}

fn read_manifest(project: &Project) -> Result<Manifest> {
    config(project, "runfader.json")?.context("missing runfader.json")
}
fn claims(project: &Project) -> Result<Claims> {
    match fs::read(project.storage.join("groups.json")) {
        Ok(bytes) => {
            let mut groups: Claims = serde_json::from_slice(&bytes)?;
            for claim in groups.values_mut().flatten() {
                if let Some(family) = &claim.family
                    && let Some(route) = crate::crossfade::route(project, family)?
                {
                    claim.id = route.current;
                }
            }
            Ok(groups)
        }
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

fn group_guard(project: &Project, name: &str, starting: bool) -> Result<fs::File> {
    use sha2::{Digest, Sha256};
    let key = format!("{:x}", Sha256::digest(name));
    let file = lock_file(&project.storage.join(format!("group-{key}.lock")))?;
    // Concurrent starts converge under the project lock. Teardown needs exclusive ownership.
    if starting {
        file.try_lock_shared()
    } else {
        file.try_lock()
    }
    .with_context(|| format!("group {name} is changing"))?;
    Ok(file)
}
fn validate_service(name: &str, task: &Service) -> Result<()> {
    check_name(name)?;
    if let Some(other) = task.crossfade_port {
        let primary = task
            .ready_tcp
            .and_then(std::num::NonZeroU16::new)
            .with_context(|| format!("{name}: crossfade_port needs a nonzero ready_tcp"))?;
        ensure!(
            primary != other && task.ports.iter().all(|p| *p == primary),
            "{name}: crossfade needs two distinct ports and permits only ready_tcp in ports"
        );
    }
    ensure!(
        !task.argv.is_empty() || !task.depends_on.is_empty(),
        "{name} needs argv or depends_on"
    );
    ensure!(
        !task.argv.is_empty() || task.ready_tcp.is_none(),
        "a group cannot have ready_tcp"
    );
    ensure!(
        !task.argv.is_empty() || task.ports.is_empty(),
        "declare TCP ports on a process, not group {name}"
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
    Ok(())
}

// Postorder preserves declared launch order. An explicit stack also handles
// long chains when the dashboard requests every service in the workspace.
fn dependencies<'a>(
    m: &'a Manifest,
    roots: impl IntoIterator<Item = &'a str>,
) -> Result<Vec<&'a str>> {
    let mut order = Vec::new();
    let mut done = BTreeSet::new();
    let mut visiting = BTreeSet::new();
    let mut stack = Vec::new();
    for root in roots {
        stack.push((root, false));
        while let Some((id, leaving)) = stack.pop() {
            if leaving {
                visiting.remove(id);
                done.insert(id);
                order.push(id);
            } else if !done.contains(id) {
                ensure!(visiting.insert(id), "dependency cycle through {id}");
                let service = m
                    .services
                    .get(id)
                    .with_context(|| format!("unknown service {id}"))?;
                validate_service(id, service)?;
                stack.push((id, true));
                stack.extend(
                    service
                        .depends_on
                        .iter()
                        .rev()
                        .map(|dep| (dep.as_str(), false)),
                );
            }
        }
    }
    Ok(order)
}
pub fn plan(project: &Project, name: &str) -> Result<Vec<String>> {
    let m = read_manifest(project)?;
    order(&m, name)
}
fn order(m: &Manifest, name: &str) -> Result<Vec<String>> {
    let order = dependencies(m, [name])?;
    validate_ports(m, order.iter().copied())?;
    Ok(order.into_iter().map(str::to_owned).collect())
}

fn validate_ports<'a>(m: &Manifest, members: impl IntoIterator<Item = &'a str>) -> Result<()> {
    let mut owners = BTreeMap::new();
    for key in members {
        let service = &m.services[key];
        let mut ports = service.ports.clone();
        if let Some(other) = service.crossfade_port {
            ports.insert(other);
            ports.extend(service.ready_tcp.and_then(std::num::NonZeroU16::new));
        }
        for port in ports {
            if let Some(other) = owners.insert(port, key) {
                bail!("TCP port {port} is declared by both {other} and {key}");
            }
        }
    }
    Ok(())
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
    let mut guard = project.exclusive()?;
    let _group_guard = group_guard(project, name, true)?;
    let leaf_task = reuse_leaf && order.len() == 1;
    // Catch conflicts visible now before starting any dependency. Each new
    // supervisor checks again when it takes ownership of its ports.
    if order.len() > 1 {
        let mut pending = Ports::new();
        for key in &order {
            let service = &manifest.services[key];
            if !service.ports.is_empty() || service.crossfade_port.is_some() {
                let existing = project.named(key)?.filter(Run::active);
                let (_, ports) = slot_ports(key, service, existing.as_ref())?;
                if let Some(run) = existing {
                    port_claims::check_reuse(&run, &ports)?;
                } else {
                    pending.extend(ports);
                }
            }
        }
        port_claims::acquire(project, &pending, false)?;
    }
    let mut groups = claims(project)?;
    let mut result: Vec<Run> = Vec::new();
    let mut launch = project.clone();
    launch.lifetime.set_group(name);
    for key in order {
        let service = &manifest.services[&key];
        if service.argv.is_empty() {
            continue;
        }
        let dir = project.root.join(&service.cwd).canonicalize()?;
        let before = project.named(&key)?.filter(Run::active);
        (launch.crossfade_slot, launch.ports) = slot_ports(&key, service, before.as_ref())?;
        let mut run = launch.start_locked(
            Some(key),
            service.argv.clone(),
            dir,
            actor,
            None,
            Some(service.shutdown.clone().unwrap_or_default()),
        )?;
        let created = before.as_ref().is_none_or(|r| r.id != run.id);
        // Opening an existing leaf from the catalog must not acquire a group claim.
        if (created || !leaf_task)
            && !groups
                .get(name)
                .is_some_and(|g| g.iter().any(|c| c.id == run.id))
        {
            let owned = created || groups.values().flatten().any(|c| c.id == run.id && c.owned);
            let group = groups.entry(name.to_owned()).or_default();
            group.push(Claim {
                id: run.id.clone(),
                owned,
                family: run.crossfade.as_ref().map(|s| s.family.clone()),
            });
            write_json(&project.storage.join("groups.json"), &groups)?;
        }
        if let Some(port) = run
            .crossfade
            .as_ref()
            .map(|s| s.port.get())
            .or(service.ready_tcp)
        {
            let address = SocketAddr::from(([127, 0, 0, 1], port));
            let verify_owner = cfg!(any(windows, target_os = "linux"))
                && run.reserved_ports.iter().any(|p| p.get() == port);
            drop(guard);
            let deadline = Instant::now() + Duration::from_secs(10);
            while !tcp_ready(project, &run, address, verify_owner) {
                ensure!(
                    project.resolve(&run.id)?.status == "running",
                    "{} exited before readiness",
                    run.id
                );
                ensure!(
                    Instant::now() < deadline,
                    "{} did not open port {port}; inspect logs or use down {name}",
                    run.id
                );
                thread::sleep(Duration::from_millis(100));
            }
            guard = project.exclusive()?;
            // Another client could stop, replace or claim a dependency during the probe.
            for member in result.iter_mut().chain([&mut run]) {
                let service_name = member.name.as_deref().context("missing service name")?;
                let current = project.resolve(service_name)?;
                let completed_task = current.status == "exited"
                    && manifest.services[service_name].ready_tcp.is_none();
                ensure!(
                    current.id == member.id && (current.status == "running" || completed_task),
                    "{service_name} stopped or changed during readiness"
                );
                project.check_available(&current)?;
                *member = current;
            }
            groups = claims(project)?;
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

fn slot_ports(
    name: &str,
    service: &Service,
    existing: Option<&Run>,
) -> Result<(Option<crate::crossfade::Instance>, Ports)> {
    let Some(other) = service.crossfade_port else {
        return Ok((None, service.ports.clone()));
    };
    let primary = service
        .ready_tcp
        .and_then(std::num::NonZeroU16::new)
        .context("missing crossfade ready_tcp")?;
    let slot = if let Some(run) = existing {
        let slot = run
            .crossfade
            .as_ref()
            .context("stop and relaunch this service to enable crossfade")?;
        ensure!(
            (slot.port == primary && slot.next_port == other)
                || (slot.port == other && slot.next_port == primary),
            "crossfade ports changed; stop and relaunch the service"
        );
        slot.clone()
    } else {
        crate::crossfade::Instance {
            service: name.to_owned(),
            port: primary,
            next_port: other,
            family: String::new(),
        }
    };
    let ports = [slot.port].into_iter().collect();
    Ok((Some(slot), ports))
}

pub(crate) fn tcp_ready(
    project: &Project,
    run: &Run,
    address: SocketAddr,
    verify_owner: bool,
) -> bool {
    TcpStream::connect_timeout(&address, Duration::from_millis(150)).is_ok()
        && (!verify_owner
            || crate::endpoints::owns_port(project, run, address.port(), run.crossfade.is_some()))
}
pub fn down(project: &Project, name: &str, actor: Actor) -> Result<Vec<Run>> {
    let guard = project.exclusive()?;
    let _group_guard = group_guard(project, name, false)?;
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
