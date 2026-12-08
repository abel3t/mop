use crate::model::Safety;
use crate::util::{expand_tilde, home, norm};
use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone)]
pub struct App {
    pub name: String,
    pub path: PathBuf,
    pub bundle_id: String,
    pub tokens: Vec<String>,
}

const APP_DIRS: &[&str] = &[
    "/Applications",
    "/Applications/Utilities",
    "~/Applications",
    "/System/Applications",
    "/System/Applications/Utilities",
];

pub fn installed_apps() -> Vec<App> {
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    for dir in APP_DIRS {
        let dir = expand_tilde(dir);
        let Ok(rd) = fs::read_dir(&dir) else { continue };
        for e in rd.flatten() {
            let p = e.path();
            if p.extension().is_some_and(|x| x == "app") {
                if let Some(app) = read_app(&p)
                    && seen.insert(app.path.clone())
                {
                    out.push(app);
                }
            } else if p.is_dir() && !p.ends_with("Utilities") {
                // One level of vendor folders, e.g. /Applications/Adobe Foo/Foo.app
                if let Ok(sub) = fs::read_dir(&p) {
                    for s in sub.flatten() {
                        let sp = s.path();
                        if sp.extension().is_some_and(|x| x == "app")
                            && let Some(app) = read_app(&sp)
                            && seen.insert(app.path.clone())
                        {
                            out.push(app);
                        }
                    }
                }
            }
        }
    }
    out.sort_by_key(|a| a.name.to_lowercase());
    out
}

fn read_app(path: &Path) -> Option<App> {
    let file_name = path.file_stem()?.to_string_lossy().to_string();
    let info: Option<plist::Dictionary> = plist::from_file(path.join("Contents/Info.plist")).ok();
    let get = |k: &str| {
        info.as_ref()
            .and_then(|d| d.get(k))
            .and_then(|v| v.as_string())
            .map(str::to_string)
    };
    let bundle_id = get("CFBundleIdentifier").unwrap_or_default();
    // From three letters on: shorter names would match other programs' folders.
    let mut tokens: Vec<String> = [
        Some(file_name.clone()),
        get("CFBundleName"),
        get("CFBundleDisplayName"),
        get("CFBundleExecutable"),
    ]
    .into_iter()
    .flatten()
    .map(|s| norm(&s))
    .filter(|s| s.len() >= 3)
    .collect();
    // Last part of the bundle id from four letters on: a shorter one (`app`, `mac`) is too common.
    if let Some(last) = bundle_id.rsplit('.').next() {
        let n = norm(last);
        if n.len() >= 4 {
            tokens.push(n);
        }
    }
    tokens.sort();
    tokens.dedup();
    Some(App {
        name: file_name,
        path: path.to_path_buf(),
        bundle_id,
        tokens,
    })
}

pub struct Installed {
    pub bundle_ids: Vec<String>,
    pub tokens: HashSet<String>,
}

impl Installed {
    pub fn from(apps: &[App]) -> Self {
        let mut bundle_ids: Vec<String> = apps
            .iter()
            .filter(|a| !a.bundle_id.is_empty())
            .map(|a| a.bundle_id.to_lowercase())
            .collect();
        bundle_ids.sort();
        let tokens = apps.iter().flat_map(|a| a.tokens.iter().cloned()).collect();
        Installed { bundle_ids, tokens }
    }

    pub fn owns(&self, entry: &str) -> bool {
        let lower = entry.to_lowercase();
        let lower = lower
            .trim_end_matches(".plist")
            .trim_end_matches(".savedstate")
            .trim_end_matches(".binarycookies");
        // Group Containers are prefixed with a team id: ABCDE12345.com.foo.bar
        let lower = strip_team_id(lower);
        if self.bundle_ids.iter().any(|b| {
            lower == b || lower.starts_with(&format!("{b}.")) || b.starts_with(&format!("{lower}."))
        }) {
            return true;
        }
        let n = norm(entry.split('.').next_back().unwrap_or(entry));
        let whole = norm(entry);
        self.tokens.contains(&whole) || (n.len() >= 4 && self.tokens.contains(&n))
    }
}

/// Always the id whole: `com.google.chrome` is not `group.com.google.chromeremotedesktop`.
fn names_id(lower: &str, id: &str) -> bool {
    let stripped = strip_team_id(lower);
    stripped == id
        || stripped.starts_with(&format!("{id}."))
        || lower.ends_with(&format!(".{id}"))
        || lower.contains(&format!(".{id}."))
        || stripped.trim_end_matches(".plist") == id
        || stripped.trim_end_matches(".savedstate") == id
        || stripped.trim_end_matches(".binarycookies") == id
}

/// Without a team id (ten letters and digits, `abcde12345.com.foo`) or `group.` in front, as Group
/// Containers are named.
fn strip_team_id(s: &str) -> &str {
    match s.split_once('.') {
        Some((head, rest))
            if head.len() == 10
                && head.chars().all(|c| c.is_ascii_alphanumeric())
                && rest.contains('.') =>
        {
            rest
        }
        Some(("group", rest)) => rest,
        _ => s,
    }
}

pub const LIBRARY_LOCATIONS: &[&str] = &[
    "Application Support",
    "Caches",
    "Containers",
    "Group Containers",
    "Preferences",
    "Saved Application State",
    "HTTPStorages",
    "WebKit",
    "Logs",
    "Cookies",
    "LaunchAgents",
    "Application Scripts",
];

#[derive(Debug, Clone)]
pub struct Leftover {
    pub path: PathBuf,
    pub safety: Safety,
    pub why: String,
}

/// The bundle itself first. `others`: bundle ids of the other installed apps, whose files are never
/// taken (uninstalling `com.google.Chrome` keeps `com.google.Chrome.canary`'s).
pub fn leftovers(app: &App, others: &[String]) -> Vec<Leftover> {
    let roots = [home().join("Library"), PathBuf::from("/Library")];
    leftovers_in(app, others, &roots, home())
}

/// A name is weak evidence (it may be another app's, or a command-line tool's); a bundle id is
/// strong, but what it names may still hold your data.
fn judge(loc: &str, path: &Path, by_id: bool) -> (Safety, String) {
    if !by_id {
        return (
            Safety::Risky,
            format!("{loc} (same name only: may be another program's)"),
        );
    }
    match loc {
        // Rebuilt by the app, or only of use to it.
        "Caches" | "Logs" | "Saved Application State" => {
            (Safety::Safe, format!("{loc} (bundle id)"))
        }
        // A sandboxed app keeps what you made in it in Data/Documents, inside its container: not a
        // cache.
        "Containers" if holds_documents(path) => (
            Safety::Risky,
            format!("{loc} (bundle id) · holds documents made in the app"),
        ),
        // Settings, logins, local databases: gone for good with the app.
        _ => (
            Safety::Caution,
            format!("{loc} (bundle id) · the app's data and settings"),
        ),
    }
}

/// Downloads, Desktop and the like in there are links to your own folders: deleting the container
/// removes the link, never what it points to.
fn holds_documents(container: &Path) -> bool {
    let docs = container.join("Data/Documents");
    if fs::symlink_metadata(&docs).is_ok_and(|m| m.file_type().is_symlink()) {
        return false;
    }
    match fs::read_dir(&docs) {
        Ok(rd) => rd.flatten().any(|e| e.file_name() != ".DS_Store"),
        // There, but unreadable: it may hold anything.
        Err(e) => e.kind() != std::io::ErrorKind::NotFound,
    }
}

fn leftovers_in(app: &App, others: &[String], roots: &[PathBuf], home: &Path) -> Vec<Leftover> {
    let mut out = vec![Leftover {
        path: app.path.clone(),
        safety: Safety::Safe,
        why: "application bundle".into(),
    }];
    let bid = app.bundle_id.to_lowercase();
    let siblings: Vec<String> = others
        .iter()
        .map(|o| o.to_lowercase())
        .filter(|o| !bid.is_empty() && o.starts_with(&format!("{bid}.")))
        .collect();
    // An id with no dot ("apple") would match half of ~/Library; only Apple's own apps may take
    // com.apple.* files.
    let id_usable = bid.contains('.') && !bid.starts_with('.') && !bid.ends_with('.');
    let apple = bid.starts_with("com.apple.");
    let name_tokens: HashSet<&str> = app.tokens.iter().map(String::as_str).collect();
    for root in roots {
        for loc in LIBRARY_LOCATIONS
            .iter()
            .chain(["LaunchDaemons", "PrivilegedHelperTools"].iter())
        {
            let dir = root.join(loc);
            let Ok(rd) = fs::read_dir(&dir) else { continue };
            for e in rd.flatten() {
                let fname = e.file_name().to_string_lossy().to_string();
                let lower = fname.to_lowercase();
                let stripped = strip_team_id(&lower);
                let is_id = |id: &str| names_id(&lower, id);
                let by_id = id_usable
                    && is_id(&bid)
                    && !siblings.iter().any(|o| is_id(o))
                    && (apple || !stripped.starts_with("com.apple."));
                // Exact name match only; never substring.
                let by_name = matches!(*loc, "Application Support" | "Caches" | "Logs")
                    && name_tokens.contains(norm(&fname).as_str());
                if by_id || by_name {
                    let path = e.path();
                    let (safety, why) = judge(loc, &path, by_id);
                    out.push(Leftover { path, safety, why });
                }
            }
        }
    }
    // Dot-folders in home named after the app (~/.vscode, ~/.cursor): named only, and often a
    // command-line tool's of the same name, so risky.
    if let Ok(rd) = fs::read_dir(home) {
        for e in rd.flatten() {
            let fname = e.file_name().to_string_lossy().to_string();
            // ~/.claude is the claude command's, not Claude.app's: a folder named after a command
            // on PATH belongs to that command.
            if let Some(rest) = fname.strip_prefix('.')
                && rest.len() >= 3
                && name_tokens.contains(norm(rest).as_str())
                && !crate::util::which(rest)
            {
                out.push(Leftover {
                    path: e.path(),
                    safety: Safety::Risky,
                    why: "dot-folder in home, same name only: may be a command-line tool's".into(),
                });
            }
        }
    }
    let mut seen = HashSet::new();
    out.retain(|l| seen.insert(l.path.clone()));
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_bundle_id_matches_only_whole() {
        let id = "com.google.chrome";
        for yes in [
            "com.google.chrome",
            "com.google.chrome.plist",
            "com.google.chrome.helper",
            "group.com.google.chrome",
            "group.com.google.chrome.shared",
            "eqhxz8m8av.com.google.chrome",
        ] {
            assert!(names_id(yes, id), "{yes}");
        }
        for no in [
            "group.com.google.chromeremotedesktop",
            "com.google.chromeremotedesktop.plist",
            "com.google.chrome-canary",
        ] {
            assert!(!names_id(no, id), "{no}");
        }
    }

    #[test]
    fn leftovers_are_judged_by_how_sure_and_what_they_hold() {
        let t = crate::testutil::TempDir::new("leftovers");
        let lib = t.dir("Library");
        let id = "com.example.notes";
        t.dir(&format!("Library/Caches/{id}"));
        t.dir(&format!("Library/Application Support/{id}"));
        t.dir("Library/Application Support/Notely");
        t.file(&format!(
            "Library/Containers/{id}/Data/Documents/my essay.txt"
        ));
        t.dir("Library/Containers/com.example.notes.helper/Data/Documents");
        t.dir(".notely");
        let app = App {
            name: "Notely".into(),
            path: t.0.join("Notely.app"),
            bundle_id: id.into(),
            tokens: vec!["notely".into()],
        };
        let found = leftovers_in(&app, &[], &[lib], &t.0);
        let safety = |rel: &str| {
            let p = t.0.join(rel);
            found
                .iter()
                .find(|l| l.path == p)
                .map(|l| l.safety)
                .unwrap_or_else(|| panic!("{rel} not offered: {found:?}"))
        };
        assert_eq!(safety(&format!("Library/Caches/{id}")), Safety::Safe);
        assert_eq!(
            safety(&format!("Library/Application Support/{id}")),
            Safety::Caution
        );
        assert_eq!(safety("Library/Application Support/Notely"), Safety::Risky);
        assert_eq!(safety(&format!("Library/Containers/{id}")), Safety::Risky);
        assert_eq!(
            safety("Library/Containers/com.example.notes.helper"),
            Safety::Caution
        );
        assert_eq!(safety(".notely"), Safety::Risky);
    }

    #[test]
    fn ownership() {
        let apps = vec![App {
            name: "Slack".into(),
            path: "/Applications/Slack.app".into(),
            bundle_id: "com.tinyspeck.slackmacgap".into(),
            tokens: vec!["slack".into(), "slackmacgap".into()],
        }];
        let inst = Installed::from(&apps);
        assert!(inst.owns("com.tinyspeck.slackmacgap"));
        assert!(inst.owns("com.tinyspeck.slackmacgap.ShipIt"));
        assert!(inst.owns("com.tinyspeck.slackmacgap.plist"));
        assert!(inst.owns("Slack"));
        assert!(inst.owns("ABCDE12345.com.tinyspeck.slackmacgap"));
        assert!(!inst.owns("com.spotify.client"));
        assert!(!inst.owns("Spotify"));
    }
}
