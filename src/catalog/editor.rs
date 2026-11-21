use super::*;
use std::{
    io::{BufRead, BufReader, Read, Write},
    net::{Ipv4Addr, SocketAddr, TcpStream},
    time::Duration,
};

#[derive(Deserialize)]
pub(super) struct EditorTask {
    pub name: String,
    pub source: String,
    pub config: Value,
}
#[derive(Deserialize)]
pub(super) struct Snapshot {
    pub tasks: Vec<EditorTask>,
    pub inputs: Vec<Value>,
    pub options: Value,
    pub folders: BTreeMap<String, String>,
}
#[derive(Deserialize)]
struct Endpoint {
    port: u16,
    token: String,
    proof: String,
}

pub(super) fn snapshot(project: &Project) -> Result<Option<Snapshot>> {
    // Registrations contain only a random credential and a loopback port.
    // Prefer the latest open trusted window. Ignore registrations left by a crash.
    let dir = project.storage.join("editors");
    let files = match fs::read_dir(dir) {
        Ok(d) => d,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e.into()),
    };
    let mut files: Vec<_> = files
        .filter_map(Result::ok)
        .filter(|e| e.path().extension().is_some_and(|s| s == "json"))
        .collect();
    files.sort_by_key(|e| std::cmp::Reverse(e.file_name()));
    for file in files {
        let Some(ep) = fs::read(file.path())
            .ok()
            .and_then(|v| serde_json::from_slice::<Endpoint>(&v).ok())
        else {
            continue;
        };
        let addr = SocketAddr::from((Ipv4Addr::LOCALHOST, ep.port));
        let Ok(mut stream) = TcpStream::connect_timeout(&addr, Duration::from_millis(200)) else {
            continue;
        };
        stream.set_read_timeout(Some(Duration::from_secs(2)))?;
        stream.set_write_timeout(Some(Duration::from_secs(2)))?;
        if writeln!(stream, "{}", ep.token).is_err() {
            continue;
        }
        let mut reader = BufReader::new(stream);
        let mut ack = String::new();
        if reader.by_ref().take(100).read_line(&mut ack).is_err() || ack.trim() != ep.proof {
            continue;
        }
        let mut data = String::new();
        reader
            .get_ref()
            .set_read_timeout(Some(Duration::from_secs(12)))?;
        reader
            .take(16 * 1024 * 1024 + 1)
            .read_line(&mut data)
            .context("reading VS Code task providers")?;
        ensure!(
            data.len() <= 16 * 1024 * 1024,
            "editor task catalog exceeds 16 MiB"
        );
        let response: Value =
            serde_json::from_str(&data).context("invalid editor catalog response")?;
        if let Some(error) = response["error"].as_str() {
            bail!("VS Code task discovery: {error}");
        }
        return Ok(Some(serde_json::from_value(response)?));
    }
    Ok(None)
}
