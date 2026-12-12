use crate::{
    services,
    store::{Actor, Project, Run},
    task::{self, Recipe, Step},
};
use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    env, fs,
    io::ErrorKind,
    path::{Path, PathBuf},
};

mod discover;
mod editor;
mod resolve;

#[derive(Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Parameters {
    pub inputs: BTreeMap<String, String>,
    pub file: Option<PathBuf>,
}

pub struct Catalog {
    tasks: BTreeMap<String, Entry>,
    inputs: Vec<Value>,
    options: Value,
    folders: BTreeMap<String, String>,
    warnings: Vec<String>,
}
struct Entry {
    source: String,
    service: Option<String>,
    discovered: Option<Vec<String>>,
    config: Value,
}
#[derive(Serialize)]
pub struct Launch {
    pub task: String,
    pub service: Option<String>,
    pub runs: Vec<Run>,
}

fn read(path: &Path, comments: bool) -> Result<Value> {
    let text = match fs::read_to_string(path) {
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(json!({})),
        value => value.with_context(|| format!("reading {}", path.display()))?,
    };
    let text = text.trim_start_matches('\u{feff}');
    if comments {
        jsonc_parser::parse_to_serde_value(text, &Default::default())
            .with_context(|| format!("parsing {}", path.display()))
    } else {
        serde_json::from_str(text).with_context(|| format!("parsing {}", path.display()))
    }
}
fn merge(dst: &mut Value, src: &Value) {
    if let (Some(left), Some(right)) = (dst.as_object_mut(), src.as_object()) {
        for (key, value) in right {
            merge(left.entry(key.clone()).or_insert(Value::Null), value);
        }
    } else {
        *dst = src.clone();
    }
}
fn platform(value: &Value) -> Value {
    let mut result = value.clone();
    let key = if cfg!(windows) {
        "windows"
    } else if cfg!(target_os = "macos") {
        "osx"
    } else {
        "linux"
    };
    if let Some(over) = value.get(key) {
        merge(&mut result, over);
    }
    result
}
fn array<'a>(v: &'a Value, key: &str) -> Result<&'a [Value]> {
    match v.get(key) {
        None => Ok(&[]),
        Some(a) => a
            .as_array()
            .map(Vec::as_slice)
            .with_context(|| format!("{key} must be an array")),
    }
}

impl Catalog {
    pub fn load(project: &Project) -> Result<Self> {
        let manifest = read(&project.root.join("runfader.json"), false)?;
        let map = read(&project.root.join("runfader.map.json"), false)?;
        let disk = platform(&read(&project.root.join(".vscode/tasks.json"), true)?);

        ensure!(
            manifest.is_object() && map.is_object() && disk.is_object(),
            "task and service manifests must be JSON objects"
        );
        let mut catalog = Self {
            tasks: BTreeMap::new(),
            inputs: array(&disk, "inputs")?.to_vec(),
            options: json!({}),
            folders: BTreeMap::new(),
            warnings: Vec::new(),
        };
        for task in array(&disk, "tasks")? {
            let config = platform(task);
            let Some(label) = config["label"].as_str().map(str::to_owned) else {
                continue;
            };
            ensure!(
                !catalog.tasks.contains_key(&label),
                "duplicate task label: {label}"
            );
            catalog.tasks.insert(
                label,
                Entry {
                    source: "tasks.json".into(),
                    service: None,
                    discovered: None,
                    config,
                },
            );
        }
        let services = manifest
            .get("services")
            .map(|v| v.as_object().context("services must be an object"))
            .transpose()?;
        let nodes = map
            .get("nodes")
            .map(|v| v.as_object().context("map nodes must be an object"))
            .transpose()?;
        let aliases =
            services::graph::aliases(nodes, |id| services.is_some_and(|s| s.contains_key(id)))?;
        for (&label, &id) in &aliases {
            let entry = catalog
                .tasks
                .entry(label.to_owned())
                .or_insert_with(|| Entry {
                    source: "Runfader".into(),
                    service: None,
                    discovered: None,
                    config: Value::Null,
                });
            entry.service = Some(id.to_owned());
        }
        for id in services.into_iter().flatten().map(|(id, _)| id) {
            if nodes
                .and_then(|n| n.get(id))
                .is_some_and(|v| v.get("task").is_some())
            {
                continue;
            }
            let mut label = id.clone();
            while catalog.tasks.contains_key(&label) {
                label = format!("runfader:{label}");
            }
            catalog.tasks.insert(
                label,
                Entry {
                    source: "Runfader".into(),
                    service: Some(id.clone()),
                    discovered: None,
                    config: Value::Null,
                },
            );
        }

        discover::load(project, &mut catalog);

        // Reserve file and service names before merging the transient editor
        // catalog, so disconnecting the editor cannot redirect a provider launch.
        match editor::snapshot(project) {
            Ok(Some(snapshot)) => {
                catalog.options = snapshot.options;
                catalog.folders = snapshot.folders;
                for input in snapshot.inputs {
                    if !catalog.inputs.iter().any(|i| i["id"] == input["id"]) {
                        catalog.inputs.push(input);
                    }
                }
                for task in snapshot.tasks {
                    let mut name = task.name;
                    if let Some(entry) = catalog.tasks.get_mut(&name) {
                        if aliases.contains_key(name.as_str()) {
                            continue;
                        }
                        if entry.discovered.is_some()
                            && task.source == "npm"
                            && entry.source == "package.json"
                        {
                            continue;
                        }
                        if task.source == "tasks.json" && entry.source == "tasks.json" {
                            if entry.config["type"].is_string()
                                && entry.config["command"].is_null()
                                && let Some(execution) = task.config.get("_execution")
                            {
                                entry.config["_execution"] = execution.clone();
                            }
                            continue;
                        }
                        let prefix = format!("{}: {}", task.source, name);
                        name = prefix.clone();
                        let mut serial = 2;
                        while catalog.tasks.contains_key(&name) {
                            name = format!("{prefix} ({serial})");
                            serial += 1;
                        }
                    }
                    catalog.tasks.insert(
                        name,
                        Entry {
                            source: task.source,
                            service: None,
                            discovered: None,
                            config: platform(&task.config),
                        },
                    );
                }
            }
            Ok(None) => {}
            Err(error) => catalog
                .warnings
                .push(format!("Editor tasks unavailable: {error:#}")),
        }
        if let Some(options) = disk.get("options") {
            merge(&mut catalog.options, options);
        }
        Ok(catalog)
    }

    pub fn list(&self, project: &Project, query: &str, offset: usize, limit: usize) -> Value {
        let q = query.to_lowercase();
        let matches: Vec<_> = self
            .tasks
            .iter()
            .filter(|(name, entry)| {
                name.to_lowercase().contains(&q)
                    || entry.source.to_lowercase().contains(&q)
                    || entry
                        .service
                        .as_ref()
                        .is_some_and(|s| s.to_lowercase().contains(&q))
            })
            .collect();
        let items: Vec<_> = matches
            .iter()
            .skip(offset)
            .take(limit)
            .map(|(name, entry)| {
                let mut row = json!({"name":name,"source":entry.source});
                if let Some(s) = &entry.service {
                    row["service"] = json!(s);
                } else if let Some(argv) = &entry.discovered {
                    row["argv"] = json!(argv);
                    row["discovered"] = json!(true);
                } else {
                    let params = Parameters::default();
                    let mut resolver = resolve::Resolver::new(self, project, &params, true);
                    if let Err(e) = resolver.recipe(name) {
                        row["unavailable"] = json!(format!("{e:#}"));
                    }
                    if !resolver.used.is_empty() {
                        row["inputs"] = json!(resolver.used.values().collect::<Vec<_>>());
                    }
                    if resolver.needs_file {
                        row["needs_file"] = json!(true);
                    }
                }
                row
            })
            .collect();
        let mut page = json!({"tasks":items,"total":matches.len()});
        if !self.warnings.is_empty() {
            page["warning"] = json!(self.warnings.join("\n"));
        }
        if offset.saturating_add(limit) < matches.len() {
            page["next_offset"] = json!(offset + limit);
        }
        page
    }

    pub(crate) fn check_task(
        &self,
        project: &Project,
        name: &str,
        params: &Parameters,
        actor: Actor,
    ) -> Result<Run> {
        let entry = self
            .tasks
            .get(name)
            .context("unknown task, see list_tasks")?;
        ensure!(
            entry.service.is_none(),
            "use up for managed services or groups"
        );
        self.run(project, name, params, actor)?
            .runs
            .pop()
            .context("missing task run")
    }

    pub fn run(
        &self,
        project: &Project,
        name: &str,
        params: &Parameters,
        actor: Actor,
    ) -> Result<Launch> {
        let entry = self
            .tasks
            .get(name)
            .with_context(|| format!("unknown task {name}. Use list_tasks for exact names"))?;
        let runs = if let Some(service) = &entry.service {
            ensure!(params.inputs.is_empty(), "this service has no task inputs");
            services::start_task(project, service, actor)?
        } else {
            let mut resolver = resolve::Resolver::new(self, project, params, false);
            let recipe = resolver.recipe(name)?;
            for key in params.inputs.keys() {
                ensure!(
                    resolver.used.contains_key(key),
                    "unknown input {key} for {name}"
                );
            }
            vec![task::launch_recipe(project, run_name(name), actor, recipe)?]
        };
        Ok(Launch {
            task: name.to_string(),
            service: entry.service.clone(),
            runs,
        })
    }
}
// Keep named generations compatible with the original VS Code launcher.
fn run_name(label: &str) -> String {
    let mut slug = String::new();
    let mut invalid = false;
    for c in label.chars() {
        if c.is_ascii_alphanumeric() || "._-".contains(c) {
            slug.push(c);
            invalid = false;
        } else if !invalid {
            slug.push('-');
            invalid = true;
        }
    }
    let part = slug.trim_matches('-');
    let part = if part.is_empty() {
        "run"
    } else {
        &part[..part.len().min(54)]
    };
    let hash = format!("{:x}", Sha256::digest(label));
    format!("task.{part}.{}", &hash[..10])
}
