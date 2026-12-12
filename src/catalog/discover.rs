//! Read declarations only. Discovery must never run project code (even make -p
//! evaluates shell expressions) or depend on an open editor.
use super::{Catalog, Entry};
use crate::store::Project;
use anyhow::{Context, Result, ensure};
use serde::Deserialize;
use serde_json::Value;
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    io::{ErrorKind, Read},
    path::Path,
};
use toml_edit::DocumentMut;

const LIMIT: u64 = 2 * 1024 * 1024;

fn contents(path: &Path) -> Result<Option<String>> {
    let meta = match fs::symlink_metadata(path) {
        Ok(meta) => meta,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e.into()),
    };
    ensure!(meta.is_file(), "not a regular file");
    ensure!(meta.len() <= LIMIT, "file exceeds 2 MiB");
    let mut text = String::new();
    fs::File::open(path)?
        .take(LIMIT + 1)
        .read_to_string(&mut text)?;
    ensure!(text.len() as u64 <= LIMIT, "file exceeds 2 MiB");
    Ok(Some(text.trim_start_matches('\u{feff}').to_owned()))
}

struct Source<'a> {
    catalog: &'a mut Catalog,
    root: &'a Path,
    file: &'a str,
}

fn literal(name: &str) -> bool {
    !name.is_empty()
        && !name.starts_with('-')
        && name.len() <= 240
        && name
            .chars()
            .all(|c| c.is_alphanumeric() || "_./:@+-".contains(c))
}

impl Source<'_> {
    fn insert(&mut self, label: String, args: &[&str]) {
        // Explicit service aliases and tasks.json labels always win.
        self.catalog.tasks.entry(label).or_insert_with(|| Entry {
            source: self.file.to_owned(),
            service: None,
            config: Value::Null,
            discovered: Some(args.iter().map(|arg| arg.to_string()).collect()),
        });
    }

    fn javascript(&mut self, text: &str) -> Result<()> {
        let doc: Value = serde_json::from_str(text).context("invalid package.json")?;
        let Some(scripts) = doc.get("scripts") else {
            return Ok(());
        };
        let manager = doc["packageManager"]
            .as_str()
            .map(|v| v.split('@').next().unwrap_or(""))
            .filter(|m| matches!(*m, "npm" | "pnpm" | "yarn" | "bun"))
            .or_else(|| {
                [
                    ("pnpm-lock.yaml", "pnpm"),
                    ("yarn.lock", "yarn"),
                    ("bun.lock", "bun"),
                    ("bun.lockb", "bun"),
                ]
                .into_iter()
                .find(|(file, _)| self.root.join(file).is_file())
                .map(|(_, m)| m)
            })
            .unwrap_or("npm");
        let exe = if cfg!(windows) && manager != "bun" {
            format!("{manager}.cmd")
        } else {
            manager.to_owned()
        };
        for (name, script) in scripts.as_object().context("scripts must be an object")? {
            if literal(name) && script.as_str().is_some_and(|s| !s.trim().is_empty()) {
                self.insert(format!("{manager}: {name}"), &[&exe, "run", name]);
            }
        }
        Ok(())
    }

    fn python(&mut self, text: &str) -> Result<()> {
        // Never include parser excerpts in MCP warnings: a manifest can hold secrets.
        let doc = text
            .parse::<DocumentMut>()
            .map_err(|_| anyhow::anyhow!("invalid TOML"))?;
        let interpreter = if cfg!(windows) {
            "Scripts/python.exe"
        } else {
            "bin/python"
        };
        let python = [".venv", "venv"]
            .into_iter()
            .map(|dir| self.root.join(dir).join(interpreter))
            .find(|path| path.is_file())
            .map(|p| {
                crate::lifecycle::display_path(&p)
                    .to_string_lossy()
                    .into_owned()
            })
            .unwrap_or_else(|| {
                if cfg!(windows) {
                    "python".into()
                } else {
                    "python3".into()
                }
            });
        for (path, runner) in [
            ("project.scripts", "python"),
            ("tool.poetry.scripts", "poetry"),
            ("tool.pdm.scripts", "pdm"),
            ("tool.poe.tasks", "poe"),
            ("tool.taskipy.tasks", "task"),
            ("tool.hatch.envs.default.scripts", "hatch"),
        ] {
            let Some(table) = path
                .split('.')
                .try_fold(doc.as_item(), |item, key| item.get(key))
                .and_then(|item| item.as_table_like())
            else {
                continue;
            };
            for (name, value) in table.iter() {
                if !literal(name) || name.starts_with('_') && runner == "pdm" {
                    continue;
                }
                let label = format!("{runner}: {name}");
                match runner {
                    "python" => {
                        let Some((module, attr)) = value.as_str().and_then(|s| s.split_once(':'))
                        else {
                            continue;
                        };
                        let dotted = |s: &str| {
                            s.split('.').all(|part| {
                                !part.is_empty()
                                    && part.chars().all(|c| c == '_' || c.is_alphanumeric())
                            })
                        };
                        if dotted(module) && dotted(attr) {
                            // Run a PEP 621 entry point even when the project
                            // hasn't installed a console script onto PATH yet.
                            const CALL: &str = "import sys, importlib, operator; name, module, attr = sys.argv[1:]; sys.argv = [name]; sys.path.insert(0, 'src'); sys.exit(operator.attrgetter(attr)(importlib.import_module(module))())";
                            self.insert(label, &[&python, "-c", CALL, name, module, attr]);
                        }
                    }
                    "poe" | "task" => self.insert(label, &[runner, name]),
                    _ => self.insert(label, &[runner, "run", name]),
                }
            }
        }
        Ok(())
    }

    fn make(&mut self, text: &str) {
        let mut continued = false;
        let mut definition = 0usize;
        for raw in text.lines() {
            let skip = continued || raw.starts_with('\t');
            continued = raw.trim_end().ends_with('\\');
            if skip {
                continue;
            }
            let line = raw.split('#').next().unwrap_or_default().trim();
            if line.starts_with("define ") {
                definition += 1;
                continue;
            }
            if line == "endef" {
                definition = definition.saturating_sub(1);
                continue;
            }
            if definition != 0 || line.starts_with('$') || line.starts_with("include ") {
                continue;
            }
            let Some((targets, rest)) = line.split_once(':') else {
                continue;
            };
            if rest.trim_start_matches(':').starts_with('=')
                || targets.contains(['=', '$', '%', '\\'])
            {
                continue;
            }
            let names = if targets.trim() == ".PHONY" {
                rest.split(';').next().unwrap_or_default()
            } else {
                targets
            };
            for name in names.split_whitespace() {
                if literal(name) && !name.starts_with('.') && !name.contains(':') {
                    self.insert(format!("make: {name}"), &["make", "-f", self.file, name]);
                }
            }
        }
    }

    fn parse(&mut self) -> Result<()> {
        let Some(text) = contents(&self.root.join(self.file))? else {
            return Ok(());
        };
        match self.file {
            "package.json" => self.javascript(&text),
            "pyproject.toml" => self.python(&text),
            _ => {
                self.make(&text);
                Ok(())
            }
        }
    }
}

#[derive(Deserialize)]
struct Compose {
    #[serde(default)]
    services: BTreeMap<String, serde::de::IgnoredAny>,
}

fn compose(root: &Path, catalog: &mut Catalog) -> Result<()> {
    let mut files = Vec::new();
    let mut names = BTreeSet::new();
    for suffix in ["", ".override"] {
        let file = ["compose", "docker-compose"]
            .into_iter()
            .flat_map(|stem| ["yaml", "yml"].map(move |ext| format!("{stem}{suffix}.{ext}")))
            .find(|name| root.join(name).exists());
        let Some(file) = file else { break };
        let text = contents(&root.join(&file))?.context("compose file disappeared")?;
        let doc: Compose = serde_saphyr::from_str(&text)
            .map_err(|_| anyhow::anyhow!("invalid Compose YAML in {file}"))?;
        names.extend(doc.services.into_keys());
        files.push(file);
    }
    if files.is_empty() {
        return Ok(());
    }
    let mut source = Source {
        root,
        catalog,
        file: &files[0],
    };
    for name in names {
        if !literal(&name)
            || !name
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
        {
            continue;
        }
        let mut args = vec!["docker", "compose"];
        for file in &files {
            args.extend(["-f", file.as_str()]);
        }
        args.extend(["up", name.as_str()]);
        source.insert(format!("compose: {name}"), &args);
    }
    Ok(())
}

pub(super) fn load(project: &Project, catalog: &mut Catalog) {
    let root = &project.root;
    let makefiles = if cfg!(windows) {
        ["GNUmakefile", "Makefile", "makefile"]
    } else {
        ["GNUmakefile", "makefile", "Makefile"]
    };
    let makefile = makefiles.into_iter().find(|name| root.join(name).exists());
    for file in ["package.json", "pyproject.toml"]
        .into_iter()
        .chain(makefile)
    {
        let mut src = Source {
            root,
            catalog,
            file,
        };
        if let Err(e) = src.parse() {
            src.catalog.warnings.push(format!("{file}: {e}"));
        }
    }
    if let Err(e) = compose(root, catalog) {
        catalog.warnings.push(format!("Compose: {e}"));
    }
}
