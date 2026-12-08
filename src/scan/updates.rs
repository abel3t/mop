use super::{Cand, glob_paths};
use crate::rules::RuleDef;
use std::fs;
use std::path::{Path, PathBuf};

/// Sparkle update caches: `~/Library/Caches/<bundle id>/org.sparkle-project.Sparkle`. Skipped while
/// that app's updater is running: it may be installing from there.
pub fn sparkle(rule: &RuleDef, kept: &mut Vec<PathBuf>) -> Vec<Cand> {
    // Processes unknown: any updater may be running, so none is offered.
    let Some(cmdlines) = crate::procs::command_lines() else {
        kept.extend(glob_paths(&rule.paths));
        return Vec::new();
    };
    let mut out = Vec::new();
    for p in glob_paths(&rule.paths) {
        let Some(bundle) = p.parent().and_then(|b| b.file_name()) else {
            continue;
        };
        let bundle = bundle.to_string_lossy().into_owned();
        if updater_running(&cmdlines, &bundle) {
            kept.push(p);
            continue;
        }
        let mut c = Cand::new(p);
        c.detail = format!("update downloads of {bundle}");
        out.push(c);
    }
    out
}

/// Sparkle's `Autoupdate` / `Updater.app` gets the bundle id as an argument.
fn updater_running(cmdlines: &[(i32, String)], bundle: &str) -> bool {
    cmdlines.iter().any(|(_, c)| {
        (c.contains("Sparkle") || c.contains("Autoupdate") || c.contains("Updater.app"))
            && c.split_whitespace().any(|t| t.eq_ignore_ascii_case(bundle))
    })
}

/// Downloaded Ollama models, as one item that names them. Blobs are shared between models and
/// `ollama rm` needs the server running, so per-model removal is left to `ollama rm`.
pub fn ollama(rule: &RuleDef) -> Vec<Cand> {
    let mut out = Vec::new();
    for dir in glob_paths(&rule.paths) {
        let models = model_names(&dir.join("manifests"));
        if models.is_empty() {
            continue;
        }
        let mut c = Cand::new(dir);
        c.detail = format!("{} model(s): {}", models.len(), models.join(", "));
        out.push(c);
    }
    out
}

/// `manifests/<registry>/<namespace>/<model>/<tag>` -> "model:tag" ("namespace/model:tag" outside
/// the library, "registry/…" off ollama.com).
fn model_names(manifests: &Path) -> Vec<String> {
    let mut out = Vec::new();
    let level = |p: &Path| -> Vec<PathBuf> {
        let mut v: Vec<PathBuf> = fs::read_dir(p)
            .map(|rd| rd.flatten().map(|e| e.path()).collect())
            .unwrap_or_default();
        v.retain(|p| {
            !p.file_name()
                .is_some_and(|n| n.to_string_lossy().starts_with('.'))
        });
        v.sort();
        v
    };
    let name = |p: &Path| {
        p.file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .to_string()
    };
    for reg in level(manifests) {
        for ns in level(&reg) {
            for model in level(&ns) {
                for tag in level(&model).into_iter().filter(|t| t.is_file()) {
                    let mut n = format!("{}:{}", name(&model), name(&tag));
                    if name(&ns) != "library" {
                        n = format!("{}/{n}", name(&ns));
                    }
                    if name(&reg) != "registry.ollama.ai" {
                        n = format!("{}/{n}", name(&reg));
                    }
                    out.push(n);
                }
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn updater_detection_needs_the_bundle_id() {
        let cl = vec![(
            1,
            "/Applications/ChatGPT.app/Contents/Frameworks/Sparkle.framework/Versions/B/Autoupdate com.openai.codex /Users/x x".to_string(),
        )];
        assert!(updater_running(&cl, "com.openai.codex"));
        assert!(!updater_running(&cl, "com.openai.chat"));
        assert!(!updater_running(&cl, "com.openai"));
        let unrelated = vec![(2, "/usr/bin/vim com.openai.codex".to_string())];
        assert!(!updater_running(&unrelated, "com.openai.codex"));
    }

    #[test]
    fn names_models_from_manifests() {
        let _tmp_d = crate::testutil::TempDir::new("ollama");
        let d = _tmp_d.0.clone();
        for p in [
            "registry.ollama.ai/library/gemma4/e4b",
            "registry.ollama.ai/library/llama3/latest",
            "registry.ollama.ai/someone/coder/7b",
            "hf.co/org/model/q4",
        ] {
            let f = d.join(p);
            fs::create_dir_all(f.parent().unwrap()).unwrap();
            fs::write(f, "{}").unwrap();
        }
        fs::write(d.join("registry.ollama.ai/.DS_Store"), "").unwrap();
        let mut names = model_names(&d);
        names.sort();
        assert_eq!(
            names,
            vec![
                "gemma4:e4b",
                "hf.co/org/model:q4",
                "llama3:latest",
                "someone/coder:7b"
            ]
        );
        assert!(model_names(&d.join("missing")).is_empty());
    }
}
