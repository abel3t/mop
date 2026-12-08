use super::manual::link_target;
use super::usage::Usage;
use super::{Tool, cands_for};
use crate::model::Action;
use crate::scan::Cand;
use std::fs;
use std::path::{Path, PathBuf};

pub(super) fn uv(tools: &Path, bin: &Path, u: &Usage) -> Vec<Cand> {
    let program = match bin.join("uv") {
        p if p.exists() => p.to_string_lossy().to_string(),
        _ => "uv".into(),
    };
    // uv links each tool's commands into its bin folder: a link into a tool's environment is one of
    // its commands.
    let links: Vec<(String, PathBuf)> = fs::read_dir(bin)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| {
            Some((
                e.file_name().to_string_lossy().into(),
                link_target(&e.path())?,
            ))
        })
        .collect();
    let mut out = Vec::new();
    for e in fs::read_dir(tools).into_iter().flatten().flatten() {
        let name = e.file_name().to_string_lossy().to_string();
        if name.starts_with('.') || !e.path().is_dir() {
            continue;
        }
        let mut names: Vec<String> = links
            .iter()
            .filter(|(_, t)| t.starts_with(e.path()))
            .map(|(n, _)| n.clone())
            .collect();
        names.push(name.clone());
        let t = Tool {
            label: name.clone(),
            path: e.path(),
            action: Some(Action::Command {
                program: program.clone(),
                args: vec!["tool".into(), "uninstall".into(), name],
            }),
            names,
            note: String::new(),
        };
        out.extend(cands_for(u, t, true, true));
    }
    out
}
