//! Explicit project-local MCP setup. An editor upgrade can remove its versioned
//! extension folder, so clients use a verified, content-addressed executable.
use crate::{lifecycle::display_path, store::Project};
use anyhow::{Context, Result, bail, ensure};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    env, fs,
    io::{ErrorKind, Read, Write},
    ops::Range,
    path::{Path, PathBuf},
};
use tempfile::NamedTempFile;

#[derive(Clone, Copy, clap::ValueEnum)]
pub enum Client {
    Codex,
    Claude,
}

struct Server {
    command: String,
    args: [String; 3],
}

fn file_metadata(path: &Path) -> Result<Option<fs::Metadata>> {
    match fs::symlink_metadata(path) {
        Ok(meta) => {
            ensure!(
                !meta.is_symlink(),
                "refusing symbolic link {}",
                path.display()
            );
            #[cfg(windows)]
            {
                use std::os::windows::fs::MetadataExt;
                ensure!(
                    meta.file_attributes() & 0x400 == 0,
                    "refusing reparse point {}",
                    path.display()
                );
            }
            Ok(Some(meta))
        }
        Err(err) if err.kind() == ErrorKind::NotFound => Ok(None),
        Err(err) => Err(err.into()),
    }
}

fn directory(path: &Path) -> Result<()> {
    match fs::create_dir(path) {
        Ok(()) => {
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                fs::set_permissions(path, fs::Permissions::from_mode(0o700))?;
            }
        }
        Err(err) if err.kind() == ErrorKind::AlreadyExists => {}
        Err(err) => return Err(err.into()),
    }
    ensure!(
        file_metadata(path)?.is_some_and(|m| m.is_dir()),
        "expected directory {}",
        path.display()
    );
    Ok(())
}

fn install(path: &Path, binary: &[u8]) -> Result<()> {
    let dir = path.parent().context("missing binary directory")?;
    directory(dir.parent().context("missing client directory")?)?;
    directory(dir)?;
    if file_metadata(path)?.is_none() {
        let mut file = NamedTempFile::new_in(dir)?;
        file.write_all(binary)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            file.as_file()
                .set_permissions(fs::Permissions::from_mode(0o700))?;
        }
        file.as_file().sync_all()?;
        if let Err(e) = file.persist_noclobber(path)
            && e.error.kind() != ErrorKind::AlreadyExists
        {
            return Err(e.into());
        }
    }
    let meta = file_metadata(path)?.context("missing installed MCP binary")?;
    ensure!(
        meta.is_file() && meta.len() == binary.len() as u64 && fs::read(path)? == binary,
        "installed MCP binary failed verification"
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        ensure!(
            meta.permissions().mode() & 0o100 != 0,
            "installed MCP binary is not executable"
        );
    }
    Ok(())
}

impl Server {
    // Change only the command literal of a previous Runfader-managed entry.
    // Hand-written definitions, changed args and foreign paths stay untouched.
    fn update(&self, text: &str, old: &str, span: Range<usize>) -> Result<String> {
        if self.command == old {
            return Ok(text.to_owned());
        }
        let current = Path::new(&self.command);
        let old = Path::new(old);
        let dir = old.parent().context("unrecognized runfader command")?;
        ensure!(
            current.file_name() == old.file_name()
                && dir.parent() == current.parent().and_then(Path::parent)
                && dir
                    .file_name()
                    .and_then(|s| s.to_str())
                    .is_some_and(|s| s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit())),
            "a different runfader command is already configured"
        );
        let mut out = text.to_owned();
        out.replace_range(span, &serde_json::to_string(&self.command)?);
        Ok(out)
    }

    fn codex(&self, text: &str, nl: &str) -> Result<String> {
        let doc = toml_edit::Document::parse(text).map_err(|_| anyhow::anyhow!("invalid TOML"))?;
        if let Some(servers) = doc.as_table().get("mcp_servers") {
            let table = servers
                .as_table_like()
                .context("mcp_servers must be a table")?;
            if let Some(item) = table.get("runfader") {
                let server = item.as_table_like().context("invalid runfader entry")?;
                let args = server
                    .get("args")
                    .and_then(|i| i.as_array())
                    .context("existing runfader entry has no args")?;
                ensure!(
                    args.iter()
                        .map(|s| s.as_str())
                        .eq(self.args.iter().map(|s| Some(s.as_str())))
                        && server
                            .get("enabled")
                            .is_none_or(|s| s.as_bool() == Some(true))
                        && !server.contains_key("url"),
                    "existing runfader entry conflicts with this project"
                );
                let cmd = server.get("command").context("missing command")?;
                let value = cmd.as_str().context("invalid command")?;
                return self.update(text, value, cmd.span().context("missing TOML span")?);
            }
            // TOML forbids extending an inline table later with a section.
            // Edit inside its opening brace so other literals stay intact.
            if servers.is_inline_table() {
                let mut out = text.to_owned();
                let start = servers.span().context("missing inline table span")?.start;
                let separator = if table.is_empty() { " " } else { ", " };
                out.insert_str(
                    start + 1,
                    &format!(
                        " runfader = {{ command = {}, args = {} }}{separator}",
                        serde_json::to_string(&self.command)?,
                        serde_json::to_string(&self.args)?
                    ),
                );
                return Ok(out);
            }
        }
        let mut prefix = text.to_owned();
        if !prefix.is_empty() {
            if !prefix.ends_with('\n') {
                prefix.push_str(nl);
            }
            prefix.push_str(nl);
        }
        Ok(format!(
            "{prefix}[mcp_servers.runfader]{nl}command = {}{nl}args = {}{nl}",
            serde_json::to_string(&self.command)?,
            serde_json::to_string(&self.args)?
        ))
    }

    fn claude(&self, text: &str, nl: &str) -> Result<String> {
        use jsonc_parser::ast::{Object, Value as Node};
        fn unique(obj: &Object<'_>) -> Result<()> {
            let mut keys = std::collections::BTreeSet::new();
            for prop in &obj.properties {
                ensure!(
                    keys.insert(prop.name.as_str()),
                    "ambiguous duplicate JSON property"
                );
            }
            Ok(())
        }
        let entry = json!({"type":"stdio","command":self.command,"args":self.args});
        let servers = json!({"runfader":entry});
        if text.trim().is_empty() {
            return Ok(
                serde_json::to_string_pretty(&json!({"mcpServers":servers}))?.replace('\n', nl)
                    + nl,
            );
        }
        let doc: Value = serde_json::from_str(text).map_err(|_| anyhow::anyhow!("invalid JSON"))?;
        let parsed = jsonc_parser::parse_to_ast(text, &Default::default(), &Default::default())
            .map_err(|_| anyhow::anyhow!("invalid JSON"))?;
        let root = parsed
            .value
            .as_ref()
            .and_then(Node::as_object)
            .context("expected JSON object")?;
        unique(root)?;
        let (obj, key, value, depth) = if let Some(existing) = root.get("mcpServers") {
            let obj = existing
                .value
                .as_object()
                .context("mcpServers must be an object")?;
            unique(obj)?;
            if let Some(previous) = obj.get("runfader") {
                let previous = previous
                    .value
                    .as_object()
                    .context("invalid runfader entry")?;
                unique(previous)?;
                let saved = &doc["mcpServers"]["runfader"];
                ensure!(
                    saved["args"] == entry["args"]
                        && (saved.get("type").is_none() || saved["type"] == "stdio")
                        && saved.get("url").is_none(),
                    "existing runfader entry conflicts with this project"
                );
                let old = previous
                    .get("command")
                    .and_then(|p| p.value.as_string_lit())
                    .context("missing runfader command")?;
                return self.update(text, old.value.as_ref(), old.range.start..old.range.end);
            }
            (obj, "runfader", entry, 2)
        } else {
            (root, "mcpServers", servers, 1)
        };
        let indent = "  ".repeat(depth);
        let formatted =
            serde_json::to_string_pretty(&value)?.replace('\n', &format!("{nl}{indent}"));
        let suffix = if obj.properties.is_empty() {
            format!("{nl}{}", "  ".repeat(depth - 1))
        } else {
            ",".into()
        };
        let mut out = text.to_owned();
        out.insert_str(
            obj.range.start + 1,
            &format!("{nl}{indent}\"{key}\": {formatted}{suffix}"),
        );
        Ok(out)
    }

    fn edit(&self, client: Client, text: &str) -> Result<String> {
        let nl = if text.contains("\r\n") { "\r\n" } else { "\n" };
        let (bom, body) = text.split_at(if text.starts_with('\u{feff}') { 3 } else { 0 });
        let merge = |source: &str| match client {
            Client::Codex => self.codex(source, nl),
            Client::Claude => self.claude(source, nl),
        };
        let edited = merge(body)?;
        ensure!(
            merge(&edited)? == edited,
            "unable to preserve the existing configuration"
        );
        Ok(format!("{bom}{edited}"))
    }
}

fn read_config(path: &Path) -> Result<Option<String>> {
    let Some(meta) = file_metadata(path)? else {
        return Ok(None);
    };
    ensure!(
        meta.is_file() && meta.len() <= 2 * 1024 * 1024,
        "expected a regular configuration file up to 2 MiB"
    );
    let mut text = String::new();
    fs::File::open(path)?
        .take(2 * 1024 * 1024 + 1)
        .read_to_string(&mut text)?;
    ensure!(text.len() <= 2 * 1024 * 1024, "configuration exceeds 2 MiB");
    Ok(Some(text))
}

pub fn connect(project: &Project, client: Client) -> Result<Value> {
    let _guard = project.exclusive()?;
    let root = display_path(&project.root);
    let home = env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" })
        .and_then(|path| fs::canonicalize(path).ok());
    ensure!(
        home.as_ref() != Some(&project.root),
        "select a project folder instead of the user home directory"
    );
    let config = match client {
        Client::Codex => {
            let dir = root.join(".codex");
            if let Some(global) = env::var_os("CODEX_HOME") {
                let global = std::path::absolute(global)?;
                let at_root = global
                    .file_name()
                    .and_then(|s| s.to_str())
                    .is_some_and(|s| s.eq_ignore_ascii_case(".codex"))
                    && global.parent().and_then(|p| p.canonicalize().ok()).as_ref()
                        == Some(&project.root);
                ensure!(
                    !at_root && !global.canonicalize().is_ok_and(|p| display_path(&p) == dir),
                    "the project's .codex directory is also CODEX_HOME"
                );
            }
            directory(&dir)?;
            dir.join("config.toml")
        }
        Client::Claude => root.join(".mcp.json"),
    };
    let binary = fs::read(env::current_exe()?)?;
    let digest = format!("{:x}", Sha256::digest(&binary));
    let executable = display_path(
        project
            .storage
            .parent()
            .context("missing storage directory")?,
    )
    .join("mcp-bin")
    .join(digest)
    .join(format!("runfader{}", env::consts::EXE_SUFFIX));
    let string = |path: PathBuf| {
        path.into_os_string()
            .into_string()
            .map_err(|_| anyhow::anyhow!("paths must be valid Unicode"))
    };
    let server = Server {
        command: string(executable.clone())?,
        args: ["--project".into(), string(root)?, "mcp".into()],
    };
    if matches!(client, Client::Claude)
        && (server.command.contains("${") || server.args[1].contains("${"))
    {
        bail!("Claude Code expands variables in this path");
    }
    let previous = read_config(&config)?;
    let edited = server
        .edit(client, previous.as_deref().unwrap_or_default())
        .with_context(|| format!("cannot safely update {}", config.display()))?;
    install(&executable, &binary)?;
    let changed = previous.as_ref() != Some(&edited);
    if changed {
        let parent = config.parent().context("missing configuration directory")?;
        ensure!(
            file_metadata(parent)?.is_some_and(|meta| meta.is_dir()),
            "configuration directory changed"
        );
        let mut staged = NamedTempFile::new_in(parent)?;
        staged.write_all(edited.as_bytes())?;
        if let Some(meta) = file_metadata(&config)? {
            ensure!(!meta.permissions().readonly(), "configuration is read-only");
            staged.as_file().set_permissions(meta.permissions())?;
        }
        staged.as_file().sync_all()?;
        ensure!(
            file_metadata(parent)?.is_some_and(|meta| meta.is_dir())
                && read_config(&config)? == previous,
            "configuration changed during setup; please retry"
        );
        if previous.is_none() {
            staged.persist_noclobber(&config)?;
        } else {
            staged.persist(&config)?;
        }
    }
    Ok(json!({"file":config,"command":server.command,"changed":changed}))
}
