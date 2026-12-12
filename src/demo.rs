//! Self-contained examples for the editor and terminal. The preview never
//! serves files from the user's workspace.
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use std::{
    io::{self, IsTerminal, Read, Write},
    net::{TcpListener, TcpStream},
    num::NonZeroU16,
    process::Command,
    thread,
    time::{Duration, Instant},
};

#[derive(Clone, Copy, clap::ValueEnum)]
pub enum Role {
    Preview,
    Worker,
}

pub fn serve(role: Role, port: NonZeroU16) -> Result<()> {
    // Limit lifetime even if an editor is killed before its cleanup runs.
    let deadline = Instant::now() + Duration::from_secs(600);
    let addr = ([127, 0, 0, 1], port.get());
    match role {
        Role::Worker => {
            let mut tick = 0u32;
            while Instant::now() < deadline {
                tick += 1;
                println!("Demo worker · heartbeat {tick}");
                thread::sleep(Duration::from_secs(1));
            }
        }
        Role::Preview => {
            let listener = TcpListener::bind(std::net::SocketAddr::from(addr))?;
            listener.set_nonblocking(true)?;
            println!("Demo preview http://127.0.0.1:{port}");
            while Instant::now() < deadline {
                match listener.accept() {
                    Ok((socket, _)) => {
                        let _ = respond(socket);
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(40))
                    }
                    Err(e) => return Err(e.into()),
                }
            }
        }
    }
    Ok(())
}

fn respond(mut stream: TcpStream) -> Result<()> {
    stream.set_nonblocking(false)?;
    stream.set_read_timeout(Some(Duration::from_millis(250)))?;
    stream.set_write_timeout(Some(Duration::from_millis(250)))?;
    let mut buffer = [0; 4096];
    let mut n = 0;
    let deadline = Instant::now() + Duration::from_millis(350);
    while n < buffer.len() && Instant::now() < deadline {
        let count = stream.read(&mut buffer[n..])?;
        if count == 0 {
            return Ok(());
        }
        n += count;
        if buffer[..n].windows(4).any(|s| s == b"\r\n\r\n") {
            break;
        }
    }
    let (status, body) = if buffer[..n].starts_with(b"GET /health ") {
        ("200 OK", "ready".to_owned())
    } else if buffer[..n].starts_with(b"GET / ") {
        (
            "200 OK",
            format!(
                r#"<!doctype html><html lang="en"><meta charset="utf-8"><meta name="viewport" content="width=device-width, initial-scale=1">
<title>Runfader · Local preview</title>
<style>body{{margin:12vh auto;padding:24px;max-width:640px;background:#13171d;color:#eef6ff;font:18px/1.6 system-ui}}b{{color:#73dec2}}h1{{line-height:1.2}}</style>
<b>Runfader · Local demo</b><h1>Your preview is running.</h1>
<p>Process ID <strong>{}</strong></p><p>Start Review in the process map, then shut down Dev stack. Reload this page to check that the same process is still serving it.</p></html>"#,
                std::process::id()
            ),
        )
    } else {
        ("404 Not Found", "Not found".into())
    };
    write!(
        stream,
        "HTTP/1.1 {status}\r\nConnection: close\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nCache-Control: no-store\r\n\r\n{body}",
        body.len()
    )?;
    Ok(())
}

pub fn dashboard(once: bool) -> Result<()> {
    ensure!(
        once || (io::stdin().is_terminal() && io::stdout().is_terminal()),
        "use 'runfader tui --demo --once' outside an interactive terminal"
    );
    let temp = tempfile::Builder::new().prefix("runfader-tui-").tempdir()?;
    let root = temp.path().join("demo");
    std::fs::create_dir(&root)?;
    let binary = crate::lifecycle::display_path(&std::env::current_exe()?);
    let port = TcpListener::bind(("127.0.0.1", 0))?.local_addr()?.port();
    let command = |role: &str| json!([binary, "demo-process", role, port.to_string()]);
    let config = json!({"services":{
        "dev":{"depends_on":["worker"]},
        "review":{"depends_on":["preview"]},
        "worker":{"argv":command("worker"),"depends_on":["preview"]},
        "preview":{"argv":command("preview"),"ready_tcp":port,"ready_http":{"path":"/health"}}
    }});
    std::fs::write(root.join("runfader.json"), serde_json::to_vec(&config)?)?;
    // Give the whole child process tree its own state without changing the
    // environment in the parent, including when a user set RUNFADER_STATE_DIR.
    let child = || {
        let mut cmd = Command::new(&binary);
        cmd.current_dir(&root)
            .arg("--project")
            .arg(&root)
            .env("RUNFADER_STATE_DIR", temp.path().join("state"));
        cmd
    };
    let cli = |args: &[&str]| -> Result<Value> {
        let out = child().arg("--json").args(args).output()?;
        ensure!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr).trim()
        );
        Ok(serde_json::from_slice(&out.stdout)?)
    };
    let session = (|| -> Result<()> {
        cli(&[
            "--agent",
            "--session",
            "demo",
            "--reason",
            "Try a shared preview",
            "up",
            "dev",
        ])?;
        cli(&["up", "review"])?;
        let mut cmd = child();
        cmd.env("RUNFADER_TUI_EXAMPLE", "1").arg("tui");
        if once {
            cmd.arg("--once");
        }
        ensure!(
            cmd.status()?.success(),
            "demo dashboard exited unexpectedly"
        );
        Ok(())
    })();
    let cleanup = (|| -> Result<()> {
        let active = cli(&["ps", "--active-only"])?;
        for run in active.as_array().context("missing demo inventory")? {
            cli(&[
                "stop",
                run["id"].as_str().context("missing demo run ID")?,
                "--force",
            ])?;
        }
        ensure!(
            cli(&["ps", "--active-only"])? == json!([]),
            "demo still running"
        );
        Ok(())
    })();
    if let Err(e) = cleanup {
        let path = temp.keep();
        return Err(e).with_context(|| format!("demo state retained in {}", path.display()));
    }
    temp.close()?;
    session
}
