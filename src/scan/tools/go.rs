use super::usage::Usage;
use super::{Tool, cands_for};
use crate::scan::Cand;
use crate::util::{run, which};
use std::collections::HashMap;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::time::Duration;

/// What `go install` put in `bin`: one program each, nothing else of it outside the module cache.
pub(super) fn go(bin: &Path, u: &Usage) -> Vec<Cand> {
    let modules = module_paths(bin);
    let mut out = Vec::new();
    let mut entries: Vec<_> = fs::read_dir(bin).into_iter().flatten().flatten().collect();
    entries.sort_by_key(|e| e.file_name());
    for e in entries {
        let name = e.file_name().to_string_lossy().to_string();
        let path = e.path();
        // Links are someone else's program; only a real file is what go install wrote.
        let is_program = fs::symlink_metadata(&path)
            .is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0);
        if name.starts_with('.') || !is_program {
            continue;
        }
        let label = match modules.get(&name) {
            Some(m) => format!("{name} ({m})"),
            None => name.clone(),
        };
        let t = Tool {
            label,
            path,
            action: None,
            names: vec![name],
            note: String::new(),
        };
        out.extend(cands_for(u, t, true, true));
    }
    out
}

/// Program -> the package it was built from, from `go version -m` (all at once: it takes a
/// folder). Without Go installed, programs go by their names alone.
fn module_paths(bin: &Path) -> HashMap<String, String> {
    let Some(o) = which("go")
        .then(|| {
            run(
                "go",
                &["version", "-m", &bin.to_string_lossy()],
                Duration::from_secs(30),
            )
        })
        .flatten()
    else {
        return HashMap::new();
    };
    parse_version_m(&o.stdout)
}

/// `/u/go/bin/gopls: go1.22.1` then `\tpath\tgolang.org/x/tools/gopls`.
pub(super) fn parse_version_m(text: &str) -> HashMap<String, String> {
    let mut out = HashMap::new();
    let mut current: Option<String> = None;
    for line in text.lines() {
        if !line.starts_with('\t') {
            current = line
                .rsplit_once(": ")
                .and_then(|(p, _)| Path::new(p).file_name())
                .map(|n| n.to_string_lossy().into_owned());
        } else if let (Some(prog), Some(path)) = (&current, line.trim().strip_prefix("path\t")) {
            out.insert(prog.clone(), path.trim().to_string());
        }
    }
    out
}
