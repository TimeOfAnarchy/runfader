//! Human-readable counterparts to the CLI's diagnostic JSON responses.
use serde_json::Value;

fn text(v: &Value) -> &str {
    v.as_str().unwrap_or("-")
}

fn label(name: &str, v: &Value) {
    if v.is_null() || v.as_array().is_some_and(Vec::is_empty) {
        return;
    }
    let display = match v {
        Value::Array(values) => values
            .iter()
            .map(|s| {
                s.as_str()
                    .map(str::to_owned)
                    .unwrap_or_else(|| s.to_string())
            })
            .collect::<Vec<_>>()
            .join(", "),
        Value::String(s) => s.clone(),
        _ => v.to_string(),
    };
    println!("  {name:<16} {display}");
}

fn plan(value: &Value) {
    println!("Shutdown plan for {}", text(&value["service"]));
    for step in value["steps"].as_array().into_iter().flatten() {
        let action = text(&step["action"]);
        let verb = match action {
            "independent" | "shared" => "keep",
            "finished" => "release",
            other => other,
        };
        println!("  {verb:<9} {}  {}", text(&step["name"]), text(&step["id"]));
        match action {
            "shared" => label("Shared with", &step["shared_with"]),
            "independent" => println!("  Independent run"),
            "blocked" => label("Reason", &step["blocked"]),
            "stop" if step["force_after_ms"] == "never" => {
                println!("  Wait until exit, no automatic force stop")
            }
            "stop" => label("Force after (ms)", &step["force_after_ms"]),
            _ => {}
        }
        if step["pinned"] == true {
            println!("  Pinned for human control");
        }
    }
    if value["can_apply"] == true {
        println!("Plan token  {}", text(&value["token"]));
    }
}

pub fn diagnostic(value: &Value) -> bool {
    if let Some(issues) = value["issues"].as_array() {
        println!(
            "{} active  {} records  {} protected  {:.1} MiB",
            value["active"],
            value["records"],
            value["protected"],
            value["record_bytes"].as_f64().unwrap_or_default() / 1048576.
        );
        if issues.is_empty() {
            println!("No problems found.");
        }
        for issue in issues {
            println!(
                "  {}  [{}]  {}",
                text(&issue["target"]),
                text(&issue["code"]),
                text(&issue["message"])
            );
        }
    } else if value.get("steps").is_some() {
        plan(value);
    } else if value.get("checked_ms").is_some() {
        let state = match value["ready"].as_bool() {
            Some(true) => "ready",
            Some(false) => "not ready",
            None => "no probe configured",
        };
        println!(
            "{}  {}  {state}",
            text(&value["id"]),
            text(&value["status"])
        );
        for (name, key) in [
            ("Address", "address"),
            ("HTTP status", "http_status"),
            ("Expected status", "expected_status"),
            ("Elapsed (ms)", "elapsed_ms"),
            ("Error", "error"),
        ] {
            label(name, &value[key]);
        }
    } else if value.get("dependents").is_some() {
        println!("{}", text(&value["service"]));
        let run = &value["run"];
        for (name, key) in [
            ("Run", "id"),
            ("Status", "status"),
            ("Started by", "actor"),
            ("Client", "client"),
            ("Session", "owner"),
            ("Reason", "reason"),
            ("Pinned", "pinned"),
            ("Groups", "groups"),
            ("Listening", "ports"),
            ("Reserved", "reserved_ports"),
            ("URLs from log", "urls"),
            ("Lifetime", "lifetime"),
            ("Adopted from", "adopted"),
            ("Probe", "probe"),
            ("Retries", "recovery"),
            ("Pending restart", "pending_restart"),
            ("Stop blocked", "stop_blocked"),
            ("Force after (ms)", "force_after_ms"),
            ("Log warning", "log_warning"),
            ("Error", "error"),
        ] {
            label(name, &run[key]);
        }
        label("Needs", &value["dependencies"]);
        label("Used by", &value["dependents"]);
        for link in value["runtime_links"].as_array().into_iter().flatten() {
            println!(
                "  Runtime link     {} -> {}  {}",
                text(&link["from"]),
                text(&link["to"]),
                text(&link["label"])
            );
        }
        if value["down"].is_object() {
            plan(&value["down"]);
        }
    } else {
        return false;
    }
    true
}
