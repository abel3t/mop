use super::node::{label, read_json};
use super::usage::Usage;
use super::{Tool, cands_for};
use crate::model::Action;
use crate::scan::Cand;
use std::path::Path;

pub(super) fn cargo(cargo_home: &Path, u: &Usage) -> Vec<Cand> {
    let Some(j) = read_json(&cargo_home.join(".crates2.json")) else {
        return Vec::new();
    };
    let Some(installs) = j.get("installs").and_then(|i| i.as_object()) else {
        return Vec::new();
    };
    let program = match cargo_home.join("bin/cargo") {
        p if p.exists() => p.to_string_lossy().to_string(),
        _ => "cargo".into(),
    };
    let mut out = Vec::new();
    for (key, v) in installs {
        // `ripgrep 14.1.0 (registry+https://…)`
        let mut it = key.split(' ');
        let (Some(name), version) = (it.next(), it.next().unwrap_or("")) else {
            continue;
        };
        let bins: Vec<String> = v
            .get("bins")
            .and_then(|b| b.as_array())
            .map(|a| {
                a.iter()
                    .filter_map(|x| Some(x.as_str()?.to_string()))
                    .collect()
            })
            .unwrap_or_default();
        // cargo keeps no folder per crate: its first program still there stands for it.
        let Some(path) = bins
            .iter()
            .map(|b| cargo_home.join("bin").join(b))
            .find(|p| p.exists())
        else {
            continue;
        };
        let t = Tool {
            label: label(name, version, ""),
            path,
            action: Some(Action::Command {
                program: program.clone(),
                args: vec!["uninstall".into(), name.into()],
            }),
            names: bins,
            note: String::new(),
        };
        out.extend(cands_for(u, t, true, true));
    }
    out
}
