use crate::store::{Inventory, Project, Run, check_name, write_json};
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeSet,
    fs,
    path::Path,
    time::{SystemTime, UNIX_EPOCH},
};

#[derive(Serialize, Deserialize)]
struct Pointer {
    revision: u128,
    id: Option<String>,
}
#[derive(Serialize, Deserialize)]
struct ActiveIndex {
    revision: u128,
    services: Vec<String>,
    ids: Vec<String>,
}

fn recipe(argv: &[String]) -> Option<&str> {
    if argv.first()?.as_str() != crate::task::MARKER {
        return None;
    }
    let digest = argv.get(1)?;
    (digest.len() == 64 && digest.bytes().all(|b| b.is_ascii_hexdigit())).then_some(digest)
}
fn revision(dir: &Path) -> Result<u128> {
    Ok(fs::metadata(dir)?
        .modified()?
        .duration_since(UNIX_EPOCH)?
        .as_nanos())
}
impl Project {
    // This cache is only for observation. Launch, authorization and pruning
    // always use exact records under the project guard. An exit never creates
    // another live ID, so re-checking just the cached IDs observes late exits.
    pub fn active_runs(&self) -> Result<Vec<Run>> {
        let inventory = self.visible_runs(Vec::new())?;
        inventory.report();
        Ok(inventory.runs)
    }

    // The map also needs the latest completed generation for each service.
    // All cached IDs are re-read; the index contains no authoritative status.
    pub(crate) fn visible_runs(&self, services: Vec<String>) -> Result<Inventory> {
        let file = self.storage.join(if services.is_empty() {
            "lookup/active.json"
        } else {
            "lookup/map.json"
        });
        let stamp = revision(&self.storage)?;
        let visible = |runs: &mut Vec<Run>| {
            let mut wanted: BTreeSet<_> = services.iter().map(String::as_str).collect();
            runs.retain(|run| {
                let latest = run.name.as_deref().is_some_and(|name| wanted.remove(name));
                run.active() || latest
            });
        };
        if fs::metadata(&file)
            .and_then(|m| m.modified())
            .ok()
            .and_then(|t| t.elapsed().ok())
            .is_some_and(|age| age.as_secs() < 30)
            && let Ok(index) = crate::store::json_read::<ActiveIndex>(&file)
            && index.revision == stamp
            && index.services == services
            && let Ok(mut rows) = index
                .ids
                .iter()
                .map(|id| self.read_run(&self.dir(id)?))
                .collect::<Result<Vec<_>>>()
            && revision(&self.storage)? == stamp
        {
            visible(&mut rows);
            return Ok(Inventory {
                runs: rows,
                issues: Vec::new(),
            });
        }
        let guard = self.try_exclusive()?;
        let mut inventory = self.inventory()?;
        visible(&mut inventory.runs);
        if guard.is_some() && inventory.issues.is_empty() && revision(&self.storage)? == stamp {
            let index = ActiveIndex {
                revision: stamp,
                services,
                ids: inventory.runs.iter().map(|r| r.id.clone()).collect(),
            };
            if fs::create_dir_all(self.storage.join("lookup")).is_ok() {
                let _ = crate::store::publish(&file, &index, false);
            }
        }
        Ok(inventory)
    }

    pub(crate) fn named(&self, name: &str) -> Result<Option<Run>> {
        check_name(name)?;
        let dir = self.storage.join("lookup");
        fs::create_dir_all(&dir)?;
        let file = dir.join(format!("{:x}.json", Sha256::digest(name)));
        let stamp = revision(&self.storage)?;
        let cached = fs::read(&file)
            .ok()
            .and_then(|v| serde_json::from_slice::<Pointer>(&v).ok());
        let mut old = cached
            .as_ref()
            .and_then(|c| c.id.as_deref())
            .and_then(|id| self.dir(id).ok())
            .and_then(|d| self.read_run(&d).ok())
            .filter(|r| r.name.as_deref() == Some(name));
        if let Some(run) = &old
            && let Some(current) = crate::crossfade::successor(self, run)?
        {
            old = Some(current);
        }
        if cached
            .as_ref()
            .is_some_and(|p| p.revision == stamp && (p.id.is_none() || old.is_some()))
            || old.as_ref().is_some_and(Run::active)
        {
            return Ok(old);
        }
        // Older binaries can publish generations without maintaining our index.
        let mut dirs = Vec::new();
        for entry in fs::read_dir(&self.storage)? {
            let entry = entry?;
            let id = entry.file_name().to_string_lossy().into_owned();
            if let Some(ms) = id
                .strip_prefix("r-")
                .and_then(|s| s.split_once('-'))
                .and_then(|(s, _)| s.parse::<u64>().ok())
            {
                if old
                    .as_ref()
                    .is_some_and(|r| (ms, id.as_str()) <= (r.created_ms, r.id.as_str()))
                {
                    continue;
                }
                dirs.push((ms, id, entry.path()));
            }
        }
        dirs.sort_unstable_by(|a, b| b.cmp(a));
        let mut found = old;
        let mut complete = true;
        for (_, _, d) in dirs {
            if !d.join("state.json").is_file() {
                complete = false;
                continue;
            }
            match self.read_run(&d) {
                Ok(r) if r.name.as_deref() == Some(name) => {
                    found = Some(r);
                    break;
                }
                Ok(_) => {}
                Err(_) if !d.exists() => {
                    complete = false;
                }
                Err(e) => return Err(e),
            }
        }
        if complete && found.is_some() {
            let _ = crate::store::publish(
                &file,
                &Pointer {
                    revision: stamp,
                    id: found.as_ref().map(|r| r.id.clone()),
                },
                false,
            );
        }
        Ok(found)
    }

    pub fn prune(
        &self,
        keep: usize,
        apply: bool,
        ids: Option<&BTreeSet<String>>,
    ) -> Result<Vec<String>> {
        let _guard = self.exclusive()?;
        self.prune_locked(keep, apply, ids, None, None)
    }
    fn prune_locked(
        &self,
        keep: usize,
        apply: bool,
        ids: Option<&BTreeSet<String>>,
        protected: Option<&str>,
        launching: Option<&str>,
    ) -> Result<Vec<String>> {
        if apply {
            self.clear_retired()?;
        }
        let mut claims = crate::services::protected(self)?;
        let inventory = self.inventory()?;
        inventory.report();
        let runs = inventory.runs;
        let mut recipes = std::collections::BTreeMap::new();
        for run in &runs {
            if let Some(digest) = recipe(&run.argv) {
                *recipes.entry(digest.to_owned()).or_insert(0usize) += 1;
            }
            if (run.active() || run.status == "lost")
                && let Some(slot) = &run.crossfade
            {
                claims.insert(slot.family.clone());
            }
        }
        let mut candidates = vec![];
        for run in runs {
            if !matches!(run.status.as_str(), "exited" | "failed" | "stopped")
                || run.pinned
                || protected == Some(run.id.as_str())
                || claims.contains(&run.id)
                || self.transitioning(&run)?
            {
                continue;
            }
            let dir = self.dir(&run.id)?;
            candidates.push((run, dir));
        }
        let mut removed = vec![];
        for (run, dir) in candidates.into_iter().skip(keep) {
            if ids.is_some_and(|selected| !selected.contains(&run.id)) {
                continue;
            }
            if apply {
                self.remove_record(&dir, &run)?;
                // Only collect recipes whose last known reference was just
                // retired. Unknown or partially published runs may still need one.
                if inventory.issues.is_empty()
                    && let Some(digest) = recipe(&run.argv)
                    && let Some(count) = recipes.get_mut(digest)
                {
                    *count -= 1;
                    if *count == 0 && launching != Some(digest) {
                        let tasks = self.storage.join("tasks");
                        if tasks.canonicalize().ok()
                            == Some(self.storage.canonicalize()?.join("tasks"))
                            && let Err(e) = fs::remove_file(tasks.join(digest))
                            && e.kind() != std::io::ErrorKind::NotFound
                        {
                            eprintln!("Runfader recipe cleanup: {e}");
                        }
                    }
                }
            }
            removed.push(run.id);
        }
        Ok(removed)
    }
    fn remove_record(&self, dir: &Path, run: &Run) -> Result<()> {
        ensure!(
            dir.parent() == Some(self.storage.as_path())
                && dir.file_name().and_then(|s| s.to_str()) == Some(run.id.as_str()),
            "invalid history path"
        );
        ensure!(
            dir.canonicalize()? == self.storage.canonicalize()?.join(&run.id),
            "history record outside project storage"
        );
        let trash = self.storage.join("pruning");
        fs::create_dir_all(&trash)?;
        ensure!(
            trash.canonicalize()? == self.storage.canonicalize()?.join("pruning"),
            "invalid prune directory"
        );
        let tmp = trash.join(&run.id);
        fs::rename(dir, &tmp).context("retiring run record")?;
        fs::remove_dir_all(&tmp).context("removing retired run")?;
        Ok(())
    }
    // A locked file on Windows can interrupt deletion after the atomic retirement.
    fn clear_retired(&self) -> Result<()> {
        let trash = self.storage.join("pruning");
        if !trash.exists() {
            return Ok(());
        }
        let root = self.storage.canonicalize()?.join("pruning");
        ensure!(trash.canonicalize()? == root, "invalid prune directory");
        for entry in fs::read_dir(trash)? {
            let entry = entry?;
            let name = entry.file_name();
            if name.to_str().is_some_and(|s| self.dir(s).is_ok()) && entry.file_type()?.is_dir() {
                let path = entry.path();
                ensure!(
                    path.canonicalize()? == root.join(&name),
                    "retired record outside prune directory"
                );
                fs::remove_dir_all(path)?;
            }
        }
        Ok(())
    }
    pub(crate) fn auto_prune_locked(&self, protected: Option<&str>, argv: &[String]) -> Result<()> {
        let keep = std::env::var("RUNFADER_HISTORY_LIMIT")
            .ok()
            .map(|v| v.parse::<usize>())
            .transpose()?
            .unwrap_or(100);
        let dir = self.storage.join("lookup");
        fs::create_dir_all(&dir)?;
        let stamp = dir.join("retention");
        if fs::metadata(&stamp)
            .ok()
            .and_then(|m| m.modified().ok())
            .and_then(|t| SystemTime::now().duration_since(t).ok())
            .is_some_and(|t| t.as_secs() < 60)
        {
            return Ok(());
        }
        self.prune_locked(keep, true, None, protected, recipe(argv))?;
        fs::write(stamp, b"")?;
        Ok(())
    }
    pub(crate) fn publish_name(&self, run: &Run) -> Result<()> {
        if let Some(name) = &run.name {
            let dir = self.storage.join("lookup");
            write_json(
                &dir.join(format!("{:x}.json", Sha256::digest(name))),
                &Pointer {
                    revision: revision(&self.storage)?,
                    id: Some(run.id.clone()),
                },
            )?;
        }
        Ok(())
    }
}
