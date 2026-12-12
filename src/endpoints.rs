use crate::store::{Project, Run};
use serde_json::{Value, json};
use std::{
    collections::{BTreeSet, HashMap},
    net::{Ipv4Addr, Ipv6Addr},
};

#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "linux")]
use linux::ports;
#[cfg(target_os = "linux")]
pub(crate) use linux::sample;
#[cfg(windows)]
mod windows;
#[cfg(windows)]
use windows::ports;
#[cfg(windows)]
pub(crate) use windows::sample;

#[cfg(not(any(windows, target_os = "linux")))]
pub(crate) fn sample(_: &Project, runs: &[Run]) -> Vec<crate::metrics::Tree> {
    runs.iter()
        .map(|_| crate::metrics::Tree::default())
        .collect()
}

type Ports = HashMap<usize, BTreeSet<u16>>;

pub fn check_free(requested: &crate::port_claims::Ports) -> anyhow::Result<()> {
    #[cfg(any(windows, target_os = "linux"))]
    {
        #[cfg(target_os = "linux")]
        use linux::listeners;
        #[cfg(windows)]
        use windows::listeners;
        let mut busy = None;
        listeners(|_, port| {
            if let Some(p) = std::num::NonZeroU16::new(port)
                && requested.contains(&p)
            {
                busy = Some(p);
            }
        })?;
        if let Some(port) = busy {
            anyhow::bail!("TCP port {port} already has a listener");
        }
    }
    #[cfg(not(any(windows, target_os = "linux")))]
    for port in requested {
        use anyhow::Context;
        use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, TcpListener};
        for addr in [
            IpAddr::V4(Ipv4Addr::UNSPECIFIED),
            IpAddr::V6(Ipv6Addr::UNSPECIFIED),
        ] {
            match TcpListener::bind((addr, port.get())) {
                Err(e)
                    if addr.is_ipv6()
                        && matches!(
                            e.raw_os_error(),
                            Some(libc::EAFNOSUPPORT | libc::EADDRNOTAVAIL)
                        ) => {}
                result => {
                    result.with_context(|| format!("TCP port {port} is unavailable"))?;
                }
            }
        }
    }
    Ok(())
}

#[cfg(any(windows, target_os = "linux"))]
const SCOPE_FILE: &str = "socket-scope.json";

#[cfg(any(windows, target_os = "linux"))]
#[derive(serde::Deserialize, serde::Serialize)]
struct Scope {
    pid: u32,
    start: u64,
}

#[cfg(target_os = "linux")]
pub fn session_id(run: &Run) -> anyhow::Result<u32> {
    use anyhow::Context;
    let path = run
        .log_path
        .parent()
        .context("missing recovery scope")?
        .join(SCOPE_FILE);
    let scope: Scope =
        crate::store::json_read(&path).context("cannot verify Linux recovery session")?;
    anyhow::ensure!(scope.pid > 1, "invalid recovery session");
    Ok(scope.pid)
}

#[cfg(any(windows, target_os = "linux"))]
impl Scope {
    fn read(project: &Project, run: &Run) -> Option<Self> {
        crate::store::json_read(&project.dir(&run.id).ok()?.join(SCOPE_FILE)).ok()
    }
}

#[cfg(any(windows, target_os = "linux"))]
pub fn record_scope(dir: &std::path::Path) {
    let pid = std::process::id();
    if let Ok(Some(start)) = crate::lifecycle::identity(pid) {
        let _ = crate::store::write_json(&dir.join(SCOPE_FILE), &Scope { pid, start });
    }
}

#[cfg(not(any(windows, target_os = "linux")))]
fn ports(_: &Project, _: &[Run], _: Option<u16>) -> Ports {
    Ports::new()
}

pub fn listening(project: &Project, run: &Run, port: u16) -> bool {
    owns_port(project, run, port, false)
}

pub(crate) fn owns_port(project: &Project, run: &Run, port: u16, exclusive: bool) -> bool {
    ports(
        project,
        std::slice::from_ref(run),
        exclusive.then_some(port),
    )
    .get(&0)
    .is_some_and(|ports| ports.contains(&port))
}

pub(crate) fn observed_ports(project: &Project, runs: &[Run]) -> Ports {
    ports(project, runs, None)
}

pub fn ps(
    project: &Project,
    runs: &[Run],
    targeted: bool,
    mut present: impl FnMut(&Run) -> Value,
) -> Vec<Value> {
    let mut ports = observed_ports(project, runs);
    runs.iter()
        .enumerate()
        .map(|(index, run)| {
            let mut row = present(run);
            if let Some(bound) = ports.remove(&index) {
                row["ports"] = json!(bound);
            }
            if (targeted || run.active())
                && let Ok(text) = crate::logstore::bounded_plain_tail(run, 8192)
            {
                let urls = local_urls(&text);
                if !urls.is_empty() {
                    row["urls"] = json!(urls);
                }
            }
            row
        })
        .collect()
}

fn origin(url: &str) -> Option<String> {
    let (scheme, rest) = url.split_once("://")?;
    if !matches!(scheme, "http" | "https") {
        return None;
    }
    let authority = rest
        .split(|c: char| c.is_whitespace() || "/?#".contains(c))
        .next()?
        .trim_end_matches([')', ']', ',', ';', '.', '>', '"', '\'', '`']);
    let authority = authority.rsplit('@').next()?;
    let (host, port) = authority.rsplit_once(':')?;
    if !port.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    let port = port.parse::<u16>().ok().filter(|&port| port != 0)?;
    let host = if host.eq_ignore_ascii_case("localhost") || host.eq_ignore_ascii_case("localhost.")
    {
        "localhost".to_string()
    } else if let Some(address) = host
        .strip_prefix('[')
        .and_then(|host| host.strip_suffix(']'))
    {
        let address = address.parse::<Ipv6Addr>().ok()?;
        if !address.is_loopback() {
            return None;
        }
        format!("[{address}]")
    } else {
        let address = host.parse::<Ipv4Addr>().ok()?;
        if !address.is_loopback() {
            return None;
        }
        address.to_string()
    };
    Some(format!("{scheme}://{host}:{port}"))
}

fn local_urls(text: &str) -> Vec<String> {
    let mut urls = Vec::new();
    for (i, _) in text.rmatch_indices("http") {
        if i > 0 && !text[..i].ends_with(|c: char| c.is_whitespace() || "[=(<\"'`".contains(c)) {
            continue;
        }
        if let Some(url) = origin(&text[i..])
            && !urls.contains(&url)
        {
            urls.push(url);
            if urls.len() == 8 {
                break;
            }
        }
    }
    urls.reverse();
    urls
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn log_urls_keep_only_unique_local_origins() {
        let log = "Available at http://localhost:4100/one and https://[::1]:443/private\n\
            http://u:secret@LOCALHOST:4100/token?password=hello#x http://127.0.0.2:3333,\n\
            http://localhost:4100@evil.test http://localhost.invalid:4100 http://192.168.0.2:4100\n\
            http://localhost:9999'user'@evil.test https://localhost:0 https://localhost:65536\n\
            https://localhost:+4040 xhttp://localhost:4040";
        assert_eq!(
            local_urls(log),
            [
                "https://[::1]:443",
                "http://localhost:4100",
                "http://127.0.0.2:3333"
            ]
        );
    }
}
