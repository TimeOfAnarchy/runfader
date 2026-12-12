use super::*;

pub(super) struct Resolver<'a> {
    catalog: &'a Catalog,
    root: String,
    params: &'a Parameters,
    inspect: bool,
    pub used: BTreeMap<String, Value>,
    pub needs_file: bool,
}
impl<'a> Resolver<'a> {
    pub fn new(
        catalog: &'a Catalog,
        project: &Project,
        params: &'a Parameters,
        inspect: bool,
    ) -> Self {
        let root = crate::lifecycle::display_path(&project.root)
            .to_string_lossy()
            .into_owned();
        Self {
            catalog,
            root,
            params,
            inspect,
            used: BTreeMap::new(),
            needs_file: false,
        }
    }
    fn input(&mut self, id: &str) -> Result<String> {
        let spec = self
            .catalog
            .inputs
            .iter()
            .find(|i| i["id"].as_str() == Some(id))
            .with_context(|| format!("unknown input {id}"))?;
        ensure!(
            spec["password"] != true
                && matches!(spec["type"].as_str(), Some("pickString" | "promptString")),
            "input {id} needs its interactive provider"
        );
        self.used.insert(id.to_string(), spec.clone());
        let value = self
            .params
            .inputs
            .get(id)
            .map(String::as_str)
            .or(spec["default"].as_str());
        if self.inspect {
            return Ok("input".into());
        }
        let value = value.with_context(|| format!("supply inputs.{id} for this task"))?;
        if spec["type"] == "pickString" {
            ensure!(
                array(spec, "options")?
                    .iter()
                    .any(|o| o.as_str().or(o["value"].as_str()) == Some(value)),
                "invalid choice for input {id}"
            );
        }
        Ok(value.into())
    }
    fn variable(&mut self, key: &str) -> Result<String> {
        if matches!(key, "workspaceFolder" | "cwd") {
            return Ok(self.root.clone());
        }
        if key == "workspaceFolderBasename" {
            return Ok(Path::new(&self.root)
                .file_name()
                .unwrap_or_default()
                .to_string_lossy()
                .into());
        }
        if matches!(key, "pathSeparator" | "/") {
            return Ok(std::path::MAIN_SEPARATOR_STR.into());
        }
        if let Some(k) = key.strip_prefix("workspaceFolder:") {
            return self
                .catalog
                .folders
                .get(k)
                .cloned()
                .or_else(|| {
                    (Path::new(&self.root).file_name()?.to_str()? == k).then(|| self.root.clone())
                })
                .with_context(|| format!("unknown workspace folder {k}"));
        }
        if let Some(k) = key.strip_prefix("env:") {
            return Ok(env::var(k).unwrap_or_default());
        }
        if let Some(k) = key.strip_prefix("input:") {
            return self.input(k);
        }
        if matches!(key, "file" | "fileDirname" | "relativeFile") {
            self.needs_file = true;
            if self.inspect {
                return Ok(self.root.clone());
            }
            let file = Path::new(&self.root).join(
                self.params
                    .file
                    .as_ref()
                    .context("this task needs a file parameter or an active editor file")?,
            );
            return Ok(match key {
                "fileDirname" => file.parent().context("file has no parent")?,
                "relativeFile" => {
                    return Ok(pathdiff::diff_paths(&file, &self.root)
                        .unwrap_or(file)
                        .to_string_lossy()
                        .into());
                }
                _ => &file,
            }
            .to_string_lossy()
            .into());
        }
        bail!("unsupported task variable: {key}")
    }
    fn text(&mut self, v: &Value) -> Result<String> {
        let mut rest = v.as_str().context("expected a task string")?;
        let mut out = String::new();
        while let Some((prefix, after)) = rest.split_once("${") {
            out.push_str(prefix);
            let Some((key, tail)) = after.split_once('}') else {
                out.push_str("${");
                out.push_str(after);
                return Ok(out);
            };
            out.push_str(&self.variable(key)?);
            rest = tail;
        }
        out.push_str(rest);
        Ok(out)
    }
    fn shell(&mut self, c: &Value, opts: &Value) -> Result<Vec<String>> {
        let shell = &opts["shell"];
        let exe = if let Some(v) = shell.get("executable") {
            self.text(v)?
        } else if cfg!(windows) {
            "powershell.exe".into()
        } else {
            "/bin/sh".into()
        };
        let base = Path::new(&exe)
            .file_stem()
            .unwrap_or_default()
            .to_string_lossy()
            .to_lowercase();
        let pwsh = matches!(base.as_str(), "powershell" | "pwsh");
        let cmd = base == "cmd";
        let mut argv = vec![exe];
        if shell.get("args").is_some() {
            for a in array(shell, "args")? {
                argv.push(self.text(a)?);
            }
        } else {
            let flags: &[&str] = if pwsh {
                &["-NoLogo", "-NoProfile", "-NonInteractive", "-Command"]
            } else if cmd {
                &["/d", "/s", "/c"]
            } else {
                &["-c"]
            };
            argv.extend(flags.iter().map(|s| s.to_string()));
        }
        if c.get("args").is_none() && c["command"].is_string() {
            argv.push(self.text(&c["command"])?);
            return Ok(argv);
        }
        ensure!(
            cmd || pwsh || matches!(base.as_str(), "sh" | "bash" | "zsh" | "dash" | "ksh"),
            "unsupported shell argument quoting for {base}"
        );
        let mut parts = Vec::new();
        for arg in std::iter::once(&c["command"]).chain(array(c, "args")?) {
            let value = self.text(arg.get("value").unwrap_or(arg))?;
            let quote = arg
                .get("quoting")
                .and_then(Value::as_str)
                .unwrap_or("strong");
            let part = if cmd {
                ensure!(
                    !value.contains(['%', '"', '!', '\r', '\n']),
                    "this cmd argument needs an explicit shell command line"
                );
                format!("\"{value}\"")
            } else if quote == "weak" {
                format!(
                    "\"{}\"",
                    value.replace('"', if pwsh { "\u{60}\"" } else { "\\\"" })
                )
            } else {
                ensure!(
                    quote == "strong",
                    "unsupported explicit shell quoting: {quote}"
                );
                format!(
                    "'{}'",
                    value.replace('\'', if pwsh { "''" } else { "'\\''" })
                )
            };
            parts.push(part);
        }
        let line = parts.join(" ");
        argv.push(if pwsh {
            format!(
                "& {line}; if (-not $?) {{ if ($LASTEXITCODE) {{ exit $LASTEXITCODE }}; exit 1 }}"
            )
        } else {
            line
        });
        Ok(argv)
    }
    pub fn recipe(&mut self, label: &str) -> Result<Recipe> {
        let mut nodes = BTreeMap::new();
        self.visit(label, &mut BTreeSet::new(), &mut nodes, false)?;
        Ok(Recipe {
            root: label.into(),
            nodes,
        })
    }
    fn visit(
        &mut self,
        label: &str,
        visiting: &mut BTreeSet<String>,
        nodes: &mut BTreeMap<String, Step>,
        dependency: bool,
    ) -> Result<()> {
        if nodes.contains_key(label) {
            return Ok(());
        }
        ensure!(
            visiting.insert(label.into()),
            "task dependency cycle at {label}"
        );
        let entry = self
            .catalog
            .tasks
            .get(label)
            .with_context(|| format!("unknown task dependency: {label}"))?;
        ensure!(
            !dependency || entry.service.is_none(),
            "use a Runfader group to depend on managed service {label}"
        );
        if let Some(argv) = &entry.discovered {
            // These are literal arguments from a manifest, not VS Code
            // expressions. They must not inherit tasks.json shell or cwd.
            nodes.insert(
                label.into(),
                Step {
                    argv: argv.clone(),
                    cwd: PathBuf::from(&self.root),
                    env: BTreeMap::new(),
                    deps: Vec::new(),
                    sequence: false,
                },
            );
            visiting.remove(label);
            return Ok(());
        }
        let c = &entry.config;
        ensure!(
            !dependency || c["isBackground"] != true,
            "dependency {label} requires a background readiness matcher"
        );
        let deps: Vec<String> = match c.get("dependsOn") {
            None => vec![],
            Some(Value::String(s)) => vec![s.clone()],
            Some(v) => serde_json::from_value(v.clone()).context("dependsOn needs task labels")?,
        };
        for dep in &deps {
            self.visit(dep, visiting, nodes, true)?;
        }
        let def = if c["command"].is_null() {
            c.get("_execution").unwrap_or(c)
        } else {
            c
        };
        if let Some(reason) = def["unavailable"].as_str() {
            bail!("{label}: {reason}");
        }
        let mut opts = self.catalog.options.clone();
        for extra in [def.get("options"), c.get("options")].into_iter().flatten() {
            merge(&mut opts, extra);
        }
        let cwd = if let Some(v) = opts.get("cwd") {
            PathBuf::from(&self.root).join(self.text(v)?)
        } else {
            PathBuf::from(&self.root)
        };
        let mut env = BTreeMap::new();
        if let Some(vars) = opts.get("env") {
            for (k, v) in vars.as_object().context("expected options.env object")? {
                env.insert(k.clone(), self.text(v)?);
            }
        }
        let argv = match def["type"].as_str() {
            Some("process") => std::iter::once(&def["command"])
                .chain(array(def, "args")?)
                .map(|a| self.text(a))
                .collect::<Result<_>>()?,
            Some("shell") => self.shell(def, &opts)?,
            None if !deps.is_empty() => vec![],
            _ => bail!("{label} requires a VS Code task provider with shell or process execution"),
        };
        nodes.insert(
            label.into(),
            Step {
                env,
                cwd,
                argv,
                deps,
                sequence: c["dependsOrder"] == "sequence",
            },
        );
        visiting.remove(label);
        Ok(())
    }
}
