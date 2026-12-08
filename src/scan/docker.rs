//! What `docker system df` says can be reclaimed, removed by docker's own prune commands.

use crate::model::{Action, Item, Safety};
use crate::rules::RuleDef;
use crate::util::{parse_size, run, which};
use std::time::Duration;

pub fn find(_rule: &RuleDef) -> Vec<Item> {
    if !which("docker") {
        return vec![];
    }
    // Fails fast when the daemon (Docker Desktop / OrbStack / Colima) is not running.
    let Some(out) = run(
        "docker",
        &["system", "df", "--format", "{{json .}}"],
        Duration::from_secs(15),
    ) else {
        return vec![];
    };
    if !out.ok {
        return vec![];
    }
    let mut items = Vec::new();
    for line in out.stdout.lines() {
        let Ok(v) = serde_json::from_str::<serde_json::Value>(line) else {
            continue;
        };
        let s = |k: &str| v.get(k).and_then(|x| x.as_str()).unwrap_or("").to_string();
        let size = parse_size(&s("Reclaimable")).unwrap_or(0);
        if size == 0 {
            continue;
        }
        let (label, args, safety): (&str, &[&str], Safety) = match s("Type").as_str() {
            "Build Cache" => ("Build cache", &["builder", "prune", "-af"], Safety::Safe),
            "Containers" => (
                "Stopped containers",
                &["container", "prune", "-f"],
                Safety::Caution,
            ),
            "Images" => (
                "Images not used by any container",
                &["image", "prune", "-af"],
                Safety::Caution,
            ),
            "Local Volumes" => (
                "Volumes not used by any container",
                &["volume", "prune", "-af"],
                Safety::Risky,
            ),
            _ => continue,
        };
        items.push(Item {
            label: label.into(),
            measured: None,
            size,
            modified: None,
            detail: format!("{} total, {} active", s("TotalCount"), s("Active")),
            action: Action::Command {
                program: "docker".into(),
                args: args.iter().map(|a| a.to_string()).collect(),
            },
            safety,
        });
    }
    items
}
