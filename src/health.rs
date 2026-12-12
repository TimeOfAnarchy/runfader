use crate::store::{Project, Run, now};
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    io::{Read, Write},
    net::{SocketAddr, TcpStream},
    time::{Duration, Instant},
};

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Http {
    pub path: String,
    #[serde(default = "success")]
    pub status: u16,
}

fn success() -> u16 {
    200
}

impl Http {
    pub fn validate(&self) -> Result<()> {
        ensure!(
            self.path.starts_with('/')
                && !self.path.starts_with("//")
                && self.path.len() <= 1024
                && self
                    .path
                    .bytes()
                    .all(|b| b.is_ascii_graphic() && !matches!(b, b'#' | b'\\')),
            "ready_http.path must be a local HTTP path starting with / (max 1024 ASCII bytes)"
        );
        ensure!(
            (200..=599).contains(&self.status),
            "ready_http.status must be between 200 and 599"
        );
        Ok(())
    }
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Probe {
    pub port: u16,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub http: Option<Http>,
}

impl Probe {
    pub fn port(&self, run: &Run) -> u16 {
        run.crossfade.as_ref().map_or(self.port, |s| s.port.get())
    }

    pub fn check(&self, project: &Project, run: &Run) -> Result<Option<u16>> {
        ensure!(run.status == "running", "process is {}", run.status);
        let port = self.port(run);
        if self.http.is_some()
            || (cfg!(any(windows, target_os = "linux"))
                && run.reserved_ports.iter().any(|p| p.get() == port))
        {
            ensure!(
                crate::endpoints::owns_port(project, run, port, true),
                "no exclusive run-owned listener on TCP port {port}"
            );
        }
        let address = SocketAddr::from(([127, 0, 0, 1], port));
        let mut stream = TcpStream::connect_timeout(&address, Duration::from_millis(150))
            .with_context(|| format!("connecting to {address}"))?;
        let Some(http) = &self.http else {
            return Ok(None);
        };
        http.validate()?;
        // Never follow redirects, forward credentials, read a body, or use a
        // proxy. Bound wall time even for a peer sending one byte at a time.
        let deadline = Instant::now() + Duration::from_millis(500);
        stream.set_write_timeout(Some(Duration::from_millis(150)))?;
        write!(
            stream,
            "GET {} HTTP/1.1\r\nHost: {address}\r\nConnection: close\r\n\r\n",
            http.path
        )?;
        let mut line = [0u8; 1024];
        let mut len = 0;
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            ensure!(!left.is_zero(), "HTTP status timed out");
            stream.set_read_timeout(Some(left))?;
            let n = stream
                .read(&mut line[len..])
                .context("reading HTTP status")?;
            ensure!(n > 0, "missing HTTP status line");
            len += n;
            if let Some(end) = line[..len].iter().position(|b| *b == b'\n') {
                let mut fields = std::str::from_utf8(&line[..end])?.split_ascii_whitespace();
                ensure!(
                    matches!(fields.next(), Some("HTTP/1.0" | "HTTP/1.1")),
                    "invalid HTTP status line"
                );
                let code = fields.next().context("missing HTTP status")?;
                ensure!(
                    code.len() == 3 && code.bytes().all(|c| c.is_ascii_digit()),
                    "invalid HTTP status"
                );
                return Ok(Some(code.parse()?));
            }
            ensure!(len < line.len(), "HTTP status line too long");
        }
    }

    pub fn ready(&self, project: &Project, run: &Run) -> Result<()> {
        let response = self.check(project, run)?;
        if let (Some(http), Some(status)) = (&self.http, response) {
            ensure!(
                http.status == status,
                "HTTP {status}, expected {}",
                http.status
            );
        }
        Ok(())
    }
}

pub fn inspect(project: &Project, target: &str) -> Result<Value> {
    let run = project.resolve(target)?;
    let mut result = json!({"id":run.id, "status":run.status, "checked_ms":now(), "ready": null});
    let Some(probe) = &run.probe else {
        result["kind"] = json!("process");
        return Ok(result);
    };
    let start = Instant::now();
    let port = probe.port(&run);
    result["kind"] = json!(if probe.http.is_some() { "http" } else { "tcp" });
    result["address"] = json!(format!("127.0.0.1:{port}"));
    if let Some(http) = &probe.http {
        result["expected_status"] = json!(http.status);
    }
    let response = probe.check(project, &run);
    let current = project.resolve(&run.id)?;
    result["status"] = json!(current.status);
    result["elapsed_ms"] = json!(start.elapsed().as_millis());
    result["ready"] = json!(false);
    if current.pid != run.pid || current.status != "running" {
        result["error"] = json!("process changed or stopped during check");
    } else {
        match response {
            Ok(code) => {
                if let Some(status) = code {
                    result["http_status"] = json!(status);
                }
                let ready = code == probe.http.as_ref().map(|http| http.status);
                result["ready"] = json!(ready);
                if ready && probe.http.is_some() {
                    result["url"] = json!(format!("http://127.0.0.1:{port}"));
                }
            }
            Err(e) => result["error"] = json!(format!("{e:#}")),
        }
    }
    Ok(result)
}
