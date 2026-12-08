use crate::model::Action;
use crate::util::{run, which};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::time::Duration;

/// Without an answer from `brew --prefix`, where it installs itself: /opt/homebrew on Apple
/// Silicon, /usr/local on Intel.
pub fn prefix() -> &'static Path {
    static PREFIX: OnceLock<PathBuf> = OnceLock::new();
    PREFIX.get_or_init(|| {
        run("brew", &["--prefix"], Duration::from_secs(20))
            .filter(|o| o.ok && !o.stdout.trim().is_empty())
            .map(|o| PathBuf::from(o.stdout.trim()))
            .unwrap_or_else(|| {
                let arm = Path::new("/opt/homebrew");
                if arm.is_dir() {
                    arm.into()
                } else {
                    "/usr/local".into()
                }
            })
    })
}

/// A name that looks like an option is never passed.
pub fn uninstall_action(cask: bool, names: Vec<String>) -> Action {
    Action::BrewUninstall {
        cask,
        names: names.into_iter().filter(|n| !n.starts_with('-')).collect(),
    }
}

/// Through `env` to turn Homebrew's own autoremove off: it would take dependencies nobody chose (a
/// Python a virtualenv was built on). Options are dropped from `names` here too.
pub fn uninstall_command(cask: bool, names: &[String]) -> (String, Vec<String>) {
    let mut args: Vec<String> = ["HOMEBREW_NO_AUTOREMOVE=1", "brew", "uninstall"]
        .map(String::from)
        .to_vec();
    args.push(if cask { "--cask" } else { "--formula" }.into());
    args.extend(names.iter().filter(|n| !n.starts_with('-')).cloned());
    ("/usr/bin/env".into(), args)
}

/// A name may have gone since the scan (by hand, or with another tool), and brew refuses the whole
/// command for one it cannot find.
pub fn still_installed(names: &[String]) -> Vec<String> {
    still_installed_in(prefix(), names)
}

fn still_installed_in(prefix: &Path, names: &[String]) -> Vec<String> {
    names
        .iter()
        .filter(|n| {
            // `owner/tap/name` is installed as `name`.
            let n = n.rsplit('/').next().unwrap_or(n);
            prefix.join("Cellar").join(n).exists() || prefix.join("Caskroom").join(n).exists()
        })
        .cloned()
        .collect()
}

/// "Foo.app" -> cask token.
pub fn casks() -> HashMap<String, String> {
    let mut map = HashMap::new();
    if !which("brew") {
        return map;
    }
    let Some(out) = run(
        "brew",
        &["info", "--cask", "--json=v2", "--installed"],
        Duration::from_secs(90),
    ) else {
        return map;
    };
    let Ok(v) = serde_json::from_str::<serde_json::Value>(&out.stdout) else {
        return map;
    };
    for cask in v
        .get("casks")
        .and_then(|c| c.as_array())
        .into_iter()
        .flatten()
    {
        let Some(token) = cask.get("token").and_then(|t| t.as_str()) else {
            continue;
        };
        for art in cask
            .get("artifacts")
            .and_then(|a| a.as_array())
            .into_iter()
            .flatten()
        {
            for app in art
                .get("app")
                .and_then(|a| a.as_array())
                .into_iter()
                .flatten()
            {
                // Either "Foo.app" or {"target": "Foo.app"}
                let name = app.as_str().map(str::to_string).or_else(|| {
                    app.get("target")
                        .and_then(|t| t.as_str())
                        .map(str::to_string)
                });
                if let Some(n) = name {
                    let file = n.rsplit('/').next().unwrap_or(&n).to_string();
                    map.insert(file, token.to_string());
                }
            }
        }
    }
    map
}

#[cfg(test)]
mod tests {
    use super::*;

    fn strings(v: &[&str]) -> Vec<String> {
        v.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn a_formula_gone_since_the_scan_is_left_out() {
        let t = crate::testutil::TempDir::new("brew");
        t.dir("Cellar/ggml/1.0");
        t.dir("Caskroom/macterm");
        t.dir("Cellar/multica/2.0");
        let names = strings(&["ggml", "llama.cpp", "multica-ai/tap/multica", "macterm"]);
        assert_eq!(
            still_installed_in(&t.0, &names),
            strings(&["ggml", "multica-ai/tap/multica", "macterm"])
        );
        assert!(still_installed_in(&t.0, &strings(&["llama.cpp"])).is_empty());
    }

    #[test]
    fn uninstalls_exactly_the_names_and_never_an_option() {
        let (program, args) = uninstall_command(true, &strings(&["foo", "--force", "bar"]));
        assert_eq!(program, "/usr/bin/env");
        assert_eq!(
            args,
            strings(&[
                "HOMEBREW_NO_AUTOREMOVE=1",
                "brew",
                "uninstall",
                "--cask",
                "foo",
                "bar"
            ])
        );
    }
}
