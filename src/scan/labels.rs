//! Names for folders whose own name says little (`App-bxkqhfz…`, `Profile 3`, a hash): read from
//! the metadata the tool itself wrote next to them. When it cannot be read the path is shown as it
//! is.

use crate::util::tilde;
use std::fs;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};

/// (label, what it says) for a path, when its tool left a better name.
pub fn describe(p: &Path) -> Option<(String, String)> {
    if p.join("hub").is_dir()
        && let Some(d) = hugging_face(p)
    {
        return Some(d);
    }
    let parent = p.parent()?;
    let pname = parent.file_name()?.to_string_lossy();
    match pname.as_ref() {
        "DerivedData" => derived_data(p),
        "Archives" if parent.parent()?.ends_with("Xcode") => archives(p),
        "workspaceStorage" => workspace_storage(p),
        "virtualenvs" if p.ancestors().any(|a| a.ends_with("pypoetry")) => poetry_env(p),
        _ if parent.parent()?.ends_with("projects") && p.ancestors().any(is_claude_home) => {
            claude_session(p)
        }
        _ => chromium_profile(p),
    }
}

/// What `source` is to the folder (`there`, as `built from`), or that it no longer exists.
fn gone_or_not(source: &Path, what: &str, there: &str) -> String {
    if source.exists() {
        format!("{there} {}", tilde(source))
    } else {
        format!("its {what} {} no longer exists", tilde(source))
    }
}

/// Xcode writes `info.plist` with the workspace or project a folder belongs to: worktrees of one
/// app get told apart by their paths.
fn derived_data(p: &Path) -> Option<(String, String)> {
    let v = plist::Value::from_file(p.join("info.plist")).ok()?;
    let ws = PathBuf::from(v.as_dictionary()?.get("WorkspacePath")?.as_string()?);
    let name = ws.file_stem()?.to_string_lossy().into_owned();
    let place = ws.parent().map(tilde).unwrap_or_default();
    Some((
        format!("{name} · {place}"),
        gone_or_not(&ws, "project", "built from"),
    ))
}

/// A day's archives: each `.xcarchive` names its app, version and build.
fn archives(p: &Path) -> Option<(String, String)> {
    let mut apps = Vec::new();
    for e in fs::read_dir(p).ok()?.flatten() {
        let a = e.path();
        if a.extension().is_none_or(|x| x != "xcarchive") {
            continue;
        }
        let Some(d) = plist::Value::from_file(a.join("Info.plist"))
            .ok()
            .and_then(|v| v.into_dictionary())
        else {
            continue;
        };
        let name = d.get("Name").and_then(|n| n.as_string()).unwrap_or("?");
        let props = d
            .get("ApplicationProperties")
            .and_then(|x| x.as_dictionary());
        let get = |k: &str| props.and_then(|x| x.get(k)).and_then(|x| x.as_string());
        apps.push(
            match (get("CFBundleShortVersionString"), get("CFBundleVersion")) {
                (Some(v), Some(b)) => format!("{name} {v} ({b})"),
                (Some(v), None) => format!("{name} {v}"),
                _ => name.to_string(),
            },
        );
    }
    if apps.is_empty() {
        return None;
    }
    apps.sort();
    let day = p.file_name()?.to_string_lossy();
    Some((format!("{day}: {}", apps.join(", ")), String::new()))
}

/// VS Code and its forks keep each opened folder's state under a hash; the folder is named in
/// `workspace.json`.
fn workspace_storage(p: &Path) -> Option<(String, String)> {
    let j: serde_json::Value = serde_json::from_str(&crate::util::read_text_capped(
        &p.join("workspace.json"),
        crate::util::SMALL_FILE,
    )?)
    .ok()?;
    let uri = j.get("folder").or_else(|| j.get("workspace"))?.as_str()?;
    match uri.strip_prefix("file://") {
        Some(path) => {
            let path = PathBuf::from(percent_decode(path));
            Some((
                tilde(&path),
                gone_or_not(&path, "folder", "editor state of"),
            ))
        }
        // vscode-remote://ssh-remote+host/path and the like.
        None => Some((percent_decode(uri), "a remote folder".into())),
    }
}

/// Each is kept as `hub/models--org--name`, the name it was asked for being `org/name`.
fn hugging_face(p: &Path) -> Option<(String, String)> {
    let mut names: Vec<String> = fs::read_dir(p.join("hub"))
        .ok()?
        .flatten()
        .filter_map(|e| {
            let n = e.file_name().to_string_lossy().into_owned();
            let (kind, rest) = n.split_once("--")?;
            matches!(kind, "models" | "datasets" | "spaces").then(|| rest.replacen("--", "/", 1))
        })
        .collect();
    if names.is_empty() {
        return None;
    }
    names.sort();
    let n = names.len();
    let shown = names.iter().take(4).cloned().collect::<Vec<_>>().join(", ");
    let more = if n > 4 {
        format!(" +{}", n - 4)
    } else {
        String::new()
    };
    Some((
        tilde(p),
        format!(
            "{n} download{}: {shown}{more}",
            if n == 1 { "" } else { "s" }
        ),
    ))
}

/// Poetry names an environment `<project>-<8 characters>-py<version>`.
fn poetry_env(p: &Path) -> Option<(String, String)> {
    let name = p.file_name()?.to_string_lossy();
    let (rest, py) = name.rsplit_once("-py")?;
    let (project, hash) = rest.rsplit_once('-')?;
    (hash.len() == 8).then(|| (format!("{project} (Python {py})"), String::new()))
}

fn is_claude_home(a: &Path) -> bool {
    a.file_name().is_some_and(|n| n == ".claude")
        || std::env::var_os("CLAUDE_CONFIG_DIR").is_some_and(|d| a == Path::new(&d))
}

/// Claude Code keeps sessions under a folder named after the project path with `/` turned into `-`,
/// which cannot be turned back. The session lines carry the real `cwd`.
fn claude_session(p: &Path) -> Option<(String, String)> {
    let file = if p.is_file() {
        p.to_path_buf()
    } else {
        p.with_extension("jsonl")
    };
    // Any session of the same project carries the same `cwd`.
    let f = fs::File::open(&file).ok().or_else(|| {
        let sibling = fs::read_dir(p.parent()?)
            .ok()?
            .flatten()
            .map(|e| e.path())
            .find(|x| x.extension().is_some_and(|e| e == "jsonl"))?;
        fs::File::open(sibling).ok()
    })?;
    let cwd = BufReader::new(f)
        .lines()
        .take(50)
        .map_while(Result::ok)
        .find_map(|l| {
            let j: serde_json::Value = serde_json::from_str(&l).ok()?;
            Some(j.get("cwd")?.as_str()?.to_string())
        })?;
    let cwd = PathBuf::from(cwd);
    let what = p.file_stem()?.to_string_lossy();
    let short: String = what.chars().take(8).collect();
    let why = if cwd.exists() {
        format!("a session in {}", tilde(&cwd))
    } else {
        format!("its project folder {} no longer exists", tilde(&cwd))
    };
    Some((format!("{} · {short}", tilde(&cwd)), why))
}

/// A Chromium browser's profile folder (`Profile 3`) is named in the browser's `Local State`: show
/// the name its owner gave it.
fn chromium_profile(p: &Path) -> Option<(String, String)> {
    for profile in p.ancestors().skip(1).take(3) {
        let Some(root) = profile.parent() else { break };
        let Some(text) =
            crate::util::read_text_capped(&root.join("Local State"), crate::util::SMALL_FILE)
        else {
            continue;
        };
        let j: serde_json::Value = serde_json::from_str(&text).ok()?;
        let dir = profile.file_name()?.to_string_lossy().into_owned();
        let name = j
            .pointer("/profile/info_cache")?
            .get(&dir)?
            .get("name")?
            .as_str()?
            .to_string();
        let rel = p.strip_prefix(profile).ok()?;
        return Some((
            format!("{} · {dir} ({name}) › {}", tilde(root), rel.display()),
            String::new(),
        ));
    }
    None
}

fn percent_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        let hex = |c: u8| (c as char).to_digit(16);
        if b[i] == b'%'
            && i + 2 < b.len()
            && let (Some(h), Some(l)) = (hex(b[i + 1]), hex(b[i + 2]))
        {
            out.push(u8::try_from(h * 16 + l).unwrap_or(b'?')); // two hex digits: at most 255
            i += 3;
        } else {
            out.push(b[i]);
            i += 1;
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::TempDir as Tmp;

    #[test]
    fn derived_data_names_its_workspace_and_says_when_it_is_gone() {
        let t = Tmp::new("dd");
        let ws = t.0.join("code/app-wt2/App.xcworkspace");
        fs::create_dir_all(&ws).unwrap();
        let mut d = plist::Dictionary::new();
        d.insert(
            "WorkspacePath".into(),
            ws.to_string_lossy().into_owned().into(),
        );
        let dd = t.0.join("DerivedData/App-bxkqhfz");
        fs::create_dir_all(&dd).unwrap();
        plist::Value::Dictionary(d.clone())
            .to_file_xml(dd.join("info.plist"))
            .unwrap();
        let (label, why) = describe(&dd).unwrap();
        assert!(
            label.starts_with("App · ") && label.ends_with("code/app-wt2"),
            "{label}"
        );
        assert!(why.starts_with("built from"), "{why}");
        fs::remove_dir_all(&ws).unwrap();
        assert!(describe(&dd).unwrap().1.contains("no longer exists"));
    }

    #[test]
    fn archives_name_app_version_and_build() {
        let t = Tmp::new("arch");
        let day = t.0.join("Xcode/Archives/2026-03-01");
        let arch = day.join("App 1-3-26, 10.00.xcarchive");
        fs::create_dir_all(&arch).unwrap();
        let mut props = plist::Dictionary::new();
        props.insert("CFBundleShortVersionString".into(), "1.4".into());
        props.insert("CFBundleVersion".into(), "37".into());
        let mut d = plist::Dictionary::new();
        d.insert("Name".into(), "App".into());
        d.insert(
            "ApplicationProperties".into(),
            plist::Value::Dictionary(props),
        );
        plist::Value::Dictionary(d)
            .to_file_xml(arch.join("Info.plist"))
            .unwrap();
        assert_eq!(describe(&day).unwrap().0, "2026-03-01: App 1.4 (37)");
    }

    #[test]
    fn workspace_storage_names_the_folder() {
        let t = Tmp::new("ws");
        let folder = t.0.join("my code/app");
        fs::create_dir_all(&folder).unwrap();
        let uri = format!("file://{}", folder.to_string_lossy().replace(' ', "%20"));
        let h = t.write(
            "workspaceStorage/0a1b2c/workspace.json",
            &format!(r#"{{"folder":"{uri}"}}"#),
        );
        let (label, why) = describe(h.parent().unwrap()).unwrap();
        assert!(label.ends_with("my code/app"), "{label}");
        assert!(why.starts_with("editor state of"), "{why}");
    }

    #[test]
    fn poetry_environments_name_their_project() {
        let p = Path::new("/c/pypoetry/virtualenvs/shop-api-Xy3_kq9Z-py3.12");
        assert_eq!(describe(p).unwrap().0, "shop-api (Python 3.12)");
    }

    #[test]
    fn chromium_profiles_show_their_given_name() {
        let t = Tmp::new("chrome");
        t.write(
            "Chrome/Local State",
            r#"{"profile":{"info_cache":{"Profile 3":{"name":"Work"}}}}"#,
        );
        let cache = t.0.join("Chrome/Profile 3/Code Cache");
        fs::create_dir_all(&cache).unwrap();
        let (label, _) = describe(&cache).unwrap();
        assert!(label.ends_with("Profile 3 (Work) › Code Cache"), "{label}");
    }

    #[test]
    fn claude_sessions_name_their_project_folder() {
        let t = Tmp::new("claude");
        let s = t.write(
            ".claude/projects/-x-my-app/0f3c9a2e-aaaa.jsonl",
            "{\"type\":\"summary\"}\n{\"cwd\":\"/x/my-app\",\"type\":\"user\"}\n",
        );
        let (label, why) = describe(&s).unwrap();
        assert_eq!(label, "/x/my-app · 0f3c9a2e");
        assert!(why.contains("no longer exists"), "{why}");
    }

    #[test]
    fn a_hugging_face_cache_names_what_it_holds() {
        let t = Tmp::new("hf");
        for d in [
            "models--adefossez--HTDemucs",
            "datasets--org--a--b",
            "blobs/3f",
        ] {
            fs::create_dir_all(t.0.join("hf/hub").join(d)).unwrap();
        }
        let (_, what) = describe(&t.0.join("hf")).unwrap();
        assert_eq!(what, "2 downloads: adefossez/HTDemucs, org/a--b");
    }

    #[test]
    fn unknown_folders_keep_their_path() {
        assert!(describe(Path::new("/nowhere/at/all")).is_none());
    }
}
