//! Private editor transport. Keep only the project binding between requests.
//! Each page rechecks the run and holds the log lock only while reading it.
use crate::{
    logstore, metrics, services,
    store::{PAGE, Project},
};
use anyhow::Result;
use serde::Deserialize;
use serde_json::{Value, json};
use std::io::{self, BufRead, Write};

#[derive(Deserialize)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
enum Request {
    Activity {},
    Stats {},
    Graph {},
    Logs {
        id: String,
        cursor: Option<u64>,
        plain: bool,
    },
}

pub fn activity(project: &Project) -> Result<Value> {
    let rows = project.active_runs()?;
    Ok(json!(rows.iter().map(|r|json!({
        "id":r.id,"name":r.name,"status":r.status,"pid":r.pid,
        "actor":r.actor,"owner":r.owner,"pinned":r.pinned,
        "pending_restart":r.status=="stopping" && project.pending_restart(r).ok().flatten().is_some()
    })).collect::<Vec<_>>()))
}

fn read(project: &Project, line: &str) -> Result<Value> {
    match serde_json::from_str(line)? {
        Request::Activity {} => activity(project),
        Request::Stats {} => metrics::stats(project, None),
        Request::Graph {} => services::graph::snapshot(project),
        Request::Logs { id, cursor, plain } => {
            let run = project.read_run(&project.dir(&id)?)?;
            let page = logstore::read(&run, cursor, PAGE, plain)?;
            Ok(json!({"page":page, "active":run.active()}))
        }
    }
}

pub fn serve(project: &Project) -> Result<()> {
    let mut out = io::BufWriter::new(io::stdout().lock());
    for line in io::stdin().lock().lines() {
        let response =
            read(project, &line?).unwrap_or_else(|error| json!({"error":format!("{error:#}")}));
        serde_json::to_writer(&mut out, &response)?;
        out.write_all(b"\n")?;
        out.flush()?;
    }
    Ok(())
}
