use super::pins::{self, Pins};
use super::{Cand, glob_paths};
use crate::rules::RuleDef;
use crate::size;
use regex::Regex;
use std::cmp::Ordering;
use std::collections::{BTreeMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

struct Entry {
    path: PathBuf,
    name: String,
    ver: Vec<u64>,
    mtime: Option<SystemTime>,
}

pub fn version_key(s: &str) -> Vec<u64> {
    s.split(|c: char| !c.is_ascii_digit())
        .filter(|p| !p.is_empty())
        .filter_map(|p| p.parse().ok())
        .collect()
}

fn newest_first(a: &Entry, b: &Entry) -> Ordering {
    b.ver.cmp(&a.ver).then_with(|| b.mtime.cmp(&a.mtime))
}

fn named_versions(rule: &RuleDef) -> HashSet<String> {
    let is_version = |s: &str| {
        let s = s.trim_start_matches('v');
        !s.is_empty()
            && s.split('.')
                .all(|p| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()))
    };
    let mut out = HashSet::new();
    for file in glob_paths(&rule.keep_named_in) {
        let mut f = file.clone();
        // An alias names a version, or another alias beside it or a level up. Five hops at most:
        // aliases may name each other in a loop.
        for _ in 0..5 {
            let Some(text) = crate::util::read_text_capped(&f, crate::util::SMALL_FILE) else {
                break;
            };
            let text = text.trim();
            if is_version(text) {
                out.insert(text.trim_start_matches('v').to_string());
                break;
            }
            let next = f
                .ancestors()
                .skip(1)
                .take(2)
                .map(|d| d.join(text))
                .find(|p| p.is_file() && *p != f);
            match next {
                Some(n) => f = n,
                None => break,
            }
        }
    }
    out
}

fn protected_targets(rule: &RuleDef, parent: &Path) -> HashSet<PathBuf> {
    let mut links: Vec<PathBuf> = glob_paths(&rule.protect_links);
    // Any symlink inside the parent (e.g. `current`, `latest`) also protects its target.
    if let Ok(rd) = fs::read_dir(parent) {
        links.extend(rd.flatten().map(|e| e.path()).filter(|p| p.is_symlink()));
    }
    links
        .iter()
        .filter_map(|l| fs::canonicalize(l).ok())
        .collect()
}

/// What else keeps a version: projects' pins, and virtualenvs built on a Python.
#[derive(Default)]
pub struct Users {
    pins: Pins,
    /// The `home` of every virtualenv: the Python it runs on.
    venv_pythons: Vec<PathBuf>,
}

impl Users {
    fn of(rule: &RuleDef) -> Users {
        if rule.keep_pinned.is_none() {
            return Users::default();
        }
        let walk = super::projects::home_walk();
        Users {
            pins: Pins::read(&walk.pins),
            venv_pythons: super::tools::python_envs(crate::util::home())
                .into_iter()
                .map(|(_, home)| PathBuf::from(home))
                .collect(),
        }
    }
}

/// Grouped by the regex's `name`. Kept: the newest `keep` (1 if unset), the default a version
/// manager names, any version a link points into, and with `keep_pinned`, any a project pins or a
/// virtualenv runs on.
pub fn find(rule: &RuleDef, kept: &mut Vec<PathBuf>) -> Vec<Cand> {
    find_with(rule, kept, &Users::of(rule))
}

/// The version a pin means: the newest folder it matches, as the managers resolve `3.12`.
fn pinned<'a>(entries: &[&'a Entry], pins: &[(String, PathBuf)]) -> Vec<(&'a Path, String)> {
    pins.iter()
        .filter_map(|(pin, file)| {
            let e = entries.iter().find(|e| pins::matches(pin, &e.name))?;
            Some((
                e.path.as_path(),
                format!("pinned in {}", crate::util::tilde(file)),
            ))
        })
        .collect()
}

pub fn find_with(rule: &RuleDef, kept: &mut Vec<PathBuf>, users: &Users) -> Vec<Cand> {
    let re = rule
        .version_regex
        .as_deref()
        // rules::parse refuses a rule whose regex does not compile.
        .and_then(|r| Regex::new(r).ok());
    let keep = rule.keep.unwrap_or(1);
    let mut out = Vec::new();
    for parent in glob_paths(&rule.paths) {
        // `agent-binaries/*` must not treat a hidden `.meta` folder as a tool.
        if parent
            .file_name()
            .is_some_and(|n| n.to_string_lossy().starts_with('.'))
        {
            continue;
        }
        let protect = protected_targets(rule, &parent);
        let named = named_versions(rule);
        let Ok(rd) = fs::read_dir(&parent) else {
            continue;
        };
        let lang = match rule.keep_pinned.as_deref() {
            Some("*") => parent
                .file_name()
                .map(|n| pins::lang_name(&n.to_string_lossy())),
            other => other.map(pins::lang_name),
        };
        let mut groups: BTreeMap<String, Vec<Entry>> = BTreeMap::new();
        for e in rd.flatten() {
            let path = e.path();
            let fname = e.file_name().to_string_lossy().to_string();
            if fname.starts_with('.') || path.is_symlink() {
                continue;
            }
            let (name, ver_src) = match &re {
                Some(re) => {
                    let Some(c) = re.captures(&fname) else {
                        continue;
                    };
                    let name = c
                        .name("name")
                        .map(|m| m.as_str().to_string())
                        .unwrap_or_default();
                    let ver = c
                        .name("ver")
                        .map(|m| m.as_str().to_string())
                        .unwrap_or_else(|| fname.clone());
                    (name, ver)
                }
                None => (String::new(), fname.clone()),
            };
            groups.entry(name.clone()).or_default().push(Entry {
                mtime: size::modified(&path),
                path,
                name: fname,
                ver: version_key(&ver_src),
            });
        }
        // A pin may name a version in any group (`3` matches several minors): resolved across all.
        let mut all: Vec<&Entry> = groups.values().flatten().collect();
        all.sort_by(|a, b| newest_first(a, b));
        let pinned: Vec<(PathBuf, String)> = lang
            .as_deref()
            .map(|l| pinned(&all, users.pins.of_lang(l)))
            .unwrap_or_default()
            .into_iter()
            .map(|(p, why)| (p.to_path_buf(), why))
            .collect();
        let python = lang.as_deref() == Some("python");
        for (_, mut entries) in groups {
            entries.sort_by(newest_first);
            // Why each kept one is kept: shown on the ones offered.
            let why: Vec<Option<String>> = entries
                .iter()
                .enumerate()
                .map(|(i, e)| {
                    let canon = fs::canonicalize(&e.path).unwrap_or_else(|_| e.path.clone());
                    // A link into a version (fnm's `aliases/default` points at
                    // `v20.1.0/installation`) keeps the whole version.
                    if protect.iter().any(|t| t.starts_with(&canon)) {
                        Some("a link points to it".into())
                    } else if named.contains(e.name.trim_start_matches('v')) {
                        Some("set as the default".into())
                    } else if let Some((_, why)) = pinned.iter().find(|(p, _)| *p == e.path) {
                        Some(why.clone())
                    } else if python
                        && users
                            .venv_pythons
                            .iter()
                            .any(|h| h.starts_with(&e.path) || h.starts_with(&canon))
                    {
                        // Its virtualenvs run on it: they break without it.
                        Some("a virtualenv runs on it".into())
                    } else if i < keep {
                        Some(
                            if i == 0 {
                                "newest"
                            } else {
                                "among the newest kept"
                            }
                            .into(),
                        )
                    } else {
                        None
                    }
                })
                .collect();
            let kept_names: Vec<String> = entries
                .iter()
                .zip(&why)
                .filter_map(|(e, w)| Some(format!("{} ({})", e.name, w.as_ref()?)))
                .collect();
            for (e, w) in entries.into_iter().zip(why) {
                if w.is_some() {
                    kept.push(e.path);
                    continue;
                }
                let mut c = Cand::new(e.path);
                c.label = format!("{}  ({})", e.name, crate::util::tilde(&parent));
                c.detail = format!("kept: {}", kept_names.join(", "));
                c.modified = e.mtime;
                out.push(c);
            }
        }
    }
    out
}

/// Where the editor's other profiles' extension lists are.
fn user_data_dir(ext_dir: &Path) -> Option<PathBuf> {
    let editor = ext_dir.parent()?.file_name()?.to_str()?;
    let name = match editor {
        ".vscode" => "Code",
        ".vscode-insiders" => "Code - Insiders",
        ".vscode-oss" => "VSCodium",
        ".cursor" => "Cursor",
        ".windsurf" => "Windsurf",
        ".antigravity" => "Antigravity",
        ".kiro" => "Kiro",
        ".trae" => "Trae",
        ".positron" => "Positron",
        _ => return None,
    };
    Some(
        crate::util::home()
            .join("Library/Application Support")
            .join(name),
    )
}

/// All profiles share one extensions folder; the default profile lists its extensions in
/// `<dir>/extensions.json`, other profiles in `<user data>/User/profiles/*/extensions.json`. A
/// folder is offered only if no list mentions it and the editor marked it obsolete or a newer
/// version of the same extension is present — so an unknown profile format can only make us offer
/// less, never delete something in use.
pub fn editor_extensions(rule: &RuleDef, kept: &mut Vec<PathBuf>) -> Vec<Cand> {
    static ID: std::sync::LazyLock<Regex> = std::sync::LazyLock::new(|| {
        Regex::new(r"^(?P<name>.+?)-(?P<ver>\d+\.\d+\.\d+.*)$").expect("a valid constant regex")
    });
    let id_re = &*ID;
    let mut out = Vec::new();
    for dir in glob_paths(&rule.paths) {
        let mut manifests = vec![dir.join("extensions.json")];
        if let Some(ud) = user_data_dir(&dir) {
            manifests.extend(glob_paths(&[format!(
                "{}/User/profiles/*/extensions.json",
                ud.display()
            )]));
        }
        let in_use: HashSet<String> = manifests
            .iter()
            .filter_map(|m| manifest_folders(m))
            .flatten()
            .collect();
        let obsolete = obsolete_folders(&dir);
        let Ok(rd) = fs::read_dir(&dir) else { continue };
        let folders: Vec<(String, PathBuf)> = rd
            .flatten()
            .filter(|e| e.path().is_dir() && !e.file_name().to_string_lossy().starts_with('.'))
            .map(|e| (e.file_name().to_string_lossy().to_string(), e.path()))
            .collect();
        let mut newest: std::collections::HashMap<String, Vec<u64>> =
            std::collections::HashMap::new();
        for (f, _) in &folders {
            if let Some(c) = id_re.captures(f) {
                let v = version_key(&c["ver"]);
                let e = newest.entry(c["name"].to_lowercase()).or_default();
                if v > *e {
                    *e = v;
                }
            }
        }
        for (fname, path) in folders {
            let used = in_use.contains(&fname.to_lowercase());
            let superseded = id_re.captures(&fname).and_then(|c| {
                let v = version_key(&c["ver"]);
                let n = newest.get(&c["name"].to_lowercase())?;
                (*n > v).then_some(())
            });
            let reason = if used {
                None
            } else if obsolete.contains(&fname) {
                Some("marked obsolete by the editor (uninstalled)")
            } else if superseded.is_some() {
                Some("superseded by a newer version; no profile uses it")
            } else {
                None
            };
            match reason {
                Some(r) => {
                    let mut c = Cand::new(path.clone());
                    c.label = format!("{fname}  ({})", crate::util::tilde(&dir));
                    c.detail = r.into();
                    c.modified = size::modified(&path);
                    out.push(c);
                }
                None => kept.push(path),
            }
        }
    }
    out
}

fn manifest_folders(path: &Path) -> Option<Vec<String>> {
    let text = crate::util::read_text_capped(path, crate::util::SMALL_FILE)?;
    let v: serde_json::Value = serde_json::from_str(&text).ok()?;
    let mut out = Vec::new();
    for ext in v.as_array()? {
        let folder = ext
            .get("relativeLocation")
            .and_then(|r| r.as_str())
            .map(str::to_string)
            .or_else(|| {
                let loc = ext.get("location")?;
                let p = loc.get("fsPath").or_else(|| loc.get("path"))?.as_str()?;
                Path::new(p)
                    .file_name()
                    .map(|n| n.to_string_lossy().to_string())
            });
        if let Some(f) = folder {
            out.push(f.to_lowercase());
        }
    }
    Some(out)
}

fn obsolete_folders(dir: &Path) -> HashSet<String> {
    crate::util::read_text_capped(&dir.join(".obsolete"), crate::util::SMALL_FILE)
        .and_then(|t| serde_json::from_str::<serde_json::Map<String, serde_json::Value>>(&t).ok())
        .map(|m| m.keys().cloned().collect())
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp(name: &str) -> crate::testutil::TempDir {
        crate::testutil::TempDir::new(&format!("ver-{name}"))
    }

    fn rule(dir: &Path) -> RuleDef {
        let mut r: RuleDef = toml::from_str::<toml::Table>(
            r#"id="t"
group="g"
name="n"
kind="versions""#,
        )
        .unwrap()
        .try_into()
        .unwrap();
        r.paths = vec![dir.to_string_lossy().into()];
        r
    }

    /// A built-in rule, pointed at `dir`: its real regex and keep settings.
    fn builtin(id: &str, dir: &Path) -> RuleDef {
        let mut r = crate::rules::parse_builtin()
            .into_iter()
            .find(|r| r.id == id)
            .unwrap();
        r.paths = vec![dir.to_string_lossy().into()];
        r
    }

    fn offered(rule: &RuleDef, users: &Users) -> Vec<String> {
        let mut names: Vec<String> = find_with(rule, &mut Vec::new(), users)
            .iter()
            .map(|c| c.path.file_name().unwrap().to_string_lossy().into())
            .collect();
        names.sort();
        names
    }

    #[test]
    fn a_toolchain_a_project_names_stays_and_channels_are_never_touched() {
        let t = tmp("rustup");
        for d in [
            "1.80-aarch64-apple-darwin",
            "1.88-aarch64-apple-darwin",
            "nightly-2025-01-02-aarch64-apple-darwin",
            "stable-aarch64-apple-darwin",
            "nightly-aarch64-apple-darwin",
        ] {
            fs::create_dir(t.0.join(d)).unwrap();
        }
        let rule = builtin("rust-toolchains", &t.0);
        let users = Users {
            pins: Pins::of(&[("rust", "1.88", "/p/Cargo.toml")]),
            venv_pythons: Vec::new(),
        };
        assert_eq!(
            offered(&rule, &users),
            [
                "1.80-aarch64-apple-darwin",
                "nightly-2025-01-02-aarch64-apple-darwin"
            ]
        );
        let c = &find_with(&rule, &mut Vec::new(), &users)[0];
        assert!(c.detail.contains("pinned in /p/Cargo.toml"), "{}", c.detail);
    }

    #[test]
    fn a_python_a_project_pins_or_a_virtualenv_runs_on_stays() {
        let t = tmp("pyenv");
        for v in ["3.11.4", "3.11.9", "3.12.0", "3.12.1", "3.12.2"] {
            fs::create_dir(t.0.join(v)).unwrap();
        }
        let users = Users {
            pins: Pins::of(&[("python", "3.12.1", "/p/.python-version")]),
            venv_pythons: vec![t.0.join("3.11.4/bin")],
        };
        // 3.11.9 and 3.12.2: newest of their minor.
        assert_eq!(
            offered(&builtin("python-versions", &t.0), &users),
            ["3.12.0"]
        );
    }

    #[test]
    fn mise_and_sdkman_read_the_language_from_the_folder() {
        let t = tmp("sdkman");
        let java = t.0.join("java");
        let gradle = t.0.join("gradle");
        for v in ["21.0.0-tem", "21.0.1-tem", "21.0.2-tem"] {
            fs::create_dir_all(java.join(v)).unwrap();
        }
        for v in ["8.4", "8.5"] {
            fs::create_dir_all(gradle.join(v)).unwrap();
        }
        let users = Users {
            pins: Pins::of(&[("java", "21.0.1-tem", "/p/.sdkmanrc")]),
            venv_pythons: Vec::new(),
        };
        let mut rule = builtin("sdkman-versions", &t.0);
        rule.paths = vec![format!("{}/*", t.0.display())];
        // A java pin says nothing about Gradle: its older 8.x goes.
        assert_eq!(offered(&rule, &users), ["21.0.0-tem", "8.4"]);
    }

    #[test]
    fn keeps_newest_and_symlinked() {
        let t = tmp("keep");
        let d = t.0.clone();
        for v in ["2.1.9", "2.1.10", "2.1.330", "2.1.337"] {
            fs::write(d.join(v), b"x").unwrap();
        }
        let link = d
            .join("..")
            .join(format!("mop-test-link-{}", std::process::id()));
        let _ = fs::remove_file(&link);
        std::os::unix::fs::symlink(d.join("2.1.10"), &link).unwrap();
        let mut r = rule(&d);
        r.protect_links = vec![link.to_string_lossy().into()];
        let mut names: Vec<String> = find(&r, &mut vec![])
            .iter()
            .map(|c| c.path.file_name().unwrap().to_string_lossy().into())
            .collect();
        names.sort();
        // 2.1.337 is newest, 2.1.10 is protected by the symlink.
        assert_eq!(names, vec!["2.1.330", "2.1.9"]);
        fs::remove_file(link).unwrap();
    }

    #[test]
    fn keeps_the_default_a_version_manager_names() {
        let t = tmp("named");
        let d = t.0.clone();
        let versions = d.join("versions/node");
        for v in ["v20.10.0", "v20.11.1", "v22.1.0", "v22.2.0"] {
            fs::create_dir_all(versions.join(v).join("installation")).unwrap();
        }
        // nvm: default -> lts/iron -> v20.10.0 (an older patch than 20.11.1).
        fs::create_dir_all(d.join("alias/lts")).unwrap();
        fs::write(d.join("alias/default"), "lts/iron\n").unwrap();
        fs::write(d.join("alias/lts/iron"), "v20.10.0\n").unwrap();
        // fnm: a link to inside v22.1.0.
        let link = d.join("aliases-default");
        std::os::unix::fs::symlink(versions.join("v22.1.0/installation"), &link).unwrap();
        let mut r = rule(&versions);
        r.version_regex = Some(r"^v(?P<name>\d+)\.".into());
        r.keep_named_in = vec![d.join("alias/default").to_string_lossy().into()];
        r.protect_links = vec![link.to_string_lossy().into()];
        let offered = find(&r, &mut vec![]);
        assert!(
            offered.is_empty(),
            "{:?}",
            offered.iter().map(|c| &c.path).collect::<Vec<_>>()
        );
    }

    #[test]
    fn one_folder_per_tool_and_hidden_folders_skipped() {
        let t = tmp("pertool");
        let d = t.0.clone();
        for p in [
            "claude/2.1.320",
            "claude/2.1.321",
            "codex/0.169.0",
            "muse/1.4.23",
        ] {
            fs::create_dir_all(d.join(p)).unwrap();
            fs::write(d.join(p).join("bin"), b"x").unwrap();
        }
        fs::create_dir_all(d.join(".meta")).unwrap();
        for f in [
            "claude-2.1.321.json",
            "codex-0.166.0.json",
            "muse-1.4.20.json",
        ] {
            fs::write(d.join(".meta").join(f), b"{}").unwrap();
        }
        let mut r = rule(&d);
        r.paths = vec![format!("{}/*", d.display())];
        let found: Vec<String> = find(&r, &mut vec![])
            .iter()
            .map(|c| c.path.strip_prefix(&d).unwrap().to_string_lossy().into())
            .collect();
        assert_eq!(found, vec!["claude/2.1.320"]);
    }

    #[test]
    fn groups_by_name() {
        let t = tmp("group");
        let d = t.0.clone();
        for v in ["chromium-1140", "chromium-1155", "firefox-1465"] {
            fs::create_dir(d.join(v)).unwrap();
        }
        let mut r = rule(&d);
        r.version_regex = Some(r"^(?P<name>[a-z_-]+?)-(?P<ver>\d+)$".into());
        let c = find(&r, &mut vec![]);
        assert_eq!(c.len(), 1);
        assert!(c[0].path.ends_with("chromium-1140"));
    }

    #[test]
    fn editor_extensions_only_offers_superseded_or_obsolete() {
        let t = tmp("ext");
        let d = t.0.clone();
        for f in [
            "a.b-1.0.0",
            "a.b-1.1.0",
            "c.d-2.0.0",
            "e.f-1.0.0",
            "g.h-3.0.0",
            "g.h-3.1.0",
        ] {
            fs::create_dir(d.join(f)).unwrap();
        }
        // a.b-1.1.0 in use; c.d unlisted but no newer version (could be another profile) -> kept;
        // e.f marked obsolete; g.h-3.0.0 is listed (another profile pinned the old version) ->
        // kept, g.h-3.1.0 listed too.
        fs::write(
            d.join("extensions.json"),
            r#"[{"relativeLocation":"a.b-1.1.0"},{"location":{"path":"/x/g.h-3.1.0"}},{"relativeLocation":"g.h-3.0.0"}]"#,
        )
        .unwrap();
        fs::write(d.join(".obsolete"), r#"{"e.f-1.0.0":true}"#).unwrap();
        let mut r = rule(&d);
        r.paths = vec![d.to_string_lossy().into()];
        let mut names: Vec<String> = editor_extensions(&r, &mut vec![])
            .iter()
            .map(|c| c.path.file_name().unwrap().to_string_lossy().into())
            .collect();
        names.sort();
        assert_eq!(names, vec!["a.b-1.0.0", "e.f-1.0.0"]);
    }
}
