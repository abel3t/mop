use super::{Cand, Ctx, old_enough};
use crate::apps::Installed;
use crate::rules::RuleDef;
use crate::size;
use crate::util::{home, norm};
use std::collections::HashSet;
use std::fs;
use std::path::Path;

/// Not Caches and Logs: the System group's catch-all rules offer everything in those, owned or not.
pub const LOCATIONS: &[&str] = &[
    "Application Support",
    "Containers",
    "Group Containers",
    "Saved Application State",
    "HTTPStorages",
    "WebKit",
    "Application Scripts",
    "LaunchAgents",
];

/// Shared or vendor folders that are not tied to a single app.
const NOT_APPS: &[&str] = &[
    "addressbook",
    "callhistorydb",
    "callhistorytransactions",
    "clouddocs",
    "crashreporter",
    "dock",
    "fileprovider",
    "icloud",
    "knowledge",
    "mobilesync",
    "syncservices",
    "google",
    "microsoft",
    "jetbrains",
    "mozilla",
    "adobe",
    "apple",
    "homebrew",
    "caches",
    "animoji",
    "accessibility",
    "contacts",
    "ubiquity",
    "networkserviceproxy",
    "dmd",
    "familysettings",
    "stickies",
    "com",
    "org",
    "io",
    "net",
    "group",
    "sharedfilelist",
    "icdd",
    "locationaccessstorestorage",
    "visionkit",
    "cloudkit",
    "mtlcompilerservice",
    "default",
];

pub fn find(rule: &RuleDef, ctx: &Ctx) -> Vec<Cand> {
    let installed = Installed::from(&ctx.apps);
    let tools = cli_tools();
    let mut out = Vec::new();
    for loc in LOCATIONS {
        let dir = home().join("Library").join(loc);
        let Ok(rd) = fs::read_dir(&dir) else { continue };
        for e in rd.flatten() {
            let name = e.file_name().to_string_lossy().to_string();
            if !looks_orphan(&name, &installed, &tools) {
                continue;
            }
            let path = e.path();
            if *loc == "LaunchAgents" && launch_agent_target_exists(&path) {
                continue;
            }
            let t = size::recent_activity(&path);
            if !old_enough(rule, t) {
                continue;
            }
            let mut c = Cand::new(path);
            c.detail = format!("no installed app matches \"{name}\" ({loc})");
            c.modified = t;
            out.push(c);
        }
    }
    out
}

pub fn looks_orphan(name: &str, installed: &Installed, tools: &HashSet<String>) -> bool {
    let lower = name.to_lowercase();
    if name.starts_with('.')
        || lower.starts_with("com.apple.")
        || lower.starts_with("group.com.apple.")
    {
        return false;
    }
    // Group Containers of Apple apps: <team>.com.apple.*
    if lower.contains(".com.apple.") || lower.starts_with("systemgroup.") {
        return false;
    }
    let n = norm(name);
    !(NOT_APPS.contains(&n.as_str()) || tools.contains(&n) || installed.owns(name))
}

/// Names of command-line tools on PATH, so ~/Library/Application Support/<tool> is not mistaken for
/// a removed app.
pub fn cli_tools() -> HashSet<String> {
    let mut set = HashSet::new();
    let dirs = std::env::var_os("PATH")
        .map(|p| std::env::split_paths(&p).collect::<Vec<_>>())
        .unwrap_or_default();
    for d in dirs {
        if let Ok(rd) = fs::read_dir(d) {
            for e in rd.flatten() {
                let n = norm(&e.file_name().to_string_lossy());
                // A one-letter name would claim unrelated folders.
                if n.len() >= 2 {
                    set.insert(n);
                }
            }
        }
    }
    set
}

/// When the plist cannot be read or names no program, it counts as there: the agent is kept.
fn launch_agent_target_exists(plist_path: &Path) -> bool {
    let Ok(d) = plist::from_file::<_, plist::Dictionary>(plist_path) else {
        return true;
    };
    let program = d
        .get("Program")
        .and_then(|v| v.as_string())
        .or_else(|| d.get("ProgramArguments")?.as_array()?.first()?.as_string());
    match program {
        Some(p) => Path::new(p).exists(),
        None => true,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::apps::App;

    fn installed() -> Installed {
        Installed::from(&[
            App {
                name: "Slack".into(),
                path: "/Applications/Slack.app".into(),
                bundle_id: "com.tinyspeck.slackmacgap".into(),
                tokens: vec!["slack".into(), "slackmacgap".into()],
            },
            App {
                name: "Visual Studio Code".into(),
                path: "/Applications/Visual Studio Code.app".into(),
                bundle_id: "com.microsoft.VSCode".into(),
                tokens: vec!["code".into(), "visualstudiocode".into(), "vscode".into()],
            },
        ])
    }

    fn orphan(name: &str) -> bool {
        let tools: HashSet<String> = ["node", "python3", "gh"].map(String::from).into();
        looks_orphan(name, &installed(), &tools)
    }

    #[test]
    fn installed_apps_are_never_orphans() {
        for n in [
            "Slack",
            "slack",
            "com.tinyspeck.slackmacgap",
            "com.tinyspeck.slackmacgap.ShipIt",
            "com.tinyspeck.slackmacgap.savedState",
            "com.tinyspeck.slackmacgap.binarycookies",
            "ABCDE12345.com.tinyspeck.slackmacgap",
            "Code",
            "com.microsoft.VSCode",
            "com.microsoft.VSCode.ShipIt",
        ] {
            assert!(!orphan(n), "{n} belongs to an installed app");
        }
    }

    #[test]
    fn apple_shared_and_hidden_entries_are_never_orphans() {
        for n in [
            ".DS_Store",
            ".localized",
            "com.apple.Safari",
            "COM.APPLE.mail",
            "group.com.apple.notes",
            "K36BKF7T3D.group.com.apple.configurator",
            "systemgroup.com.apple.configurationprofiles",
            "AddressBook",
            "CloudDocs",
            "Google",
            "Microsoft",
            "JetBrains",
            "Mozilla",
            "Adobe",
            "Apple",
            "default",
        ] {
            assert!(!orphan(n), "{n} is shared or Apple's");
        }
    }

    #[test]
    fn cli_tools_on_path_are_not_orphans() {
        assert!(!orphan("node"));
        assert!(!orphan("gh"));
        assert!(!orphan("Python3"));
    }

    #[test]
    fn unknown_apps_are_orphans() {
        for n in [
            "Spotify",
            "com.spotify.client",
            "com.spotify.client.savedState",
            "ABCDE12345.com.spotify.client",
            "Zoom",
        ] {
            assert!(orphan(n), "{n} matches nothing installed");
        }
    }

    #[test]
    fn short_tokens_do_not_claim_unrelated_folders() {
        // Names are matched whole, never as substrings: "slack" does not own "slackbot".
        assert!(orphan("com.other.app"));
        assert!(orphan("com.example.slackbot"));
    }

    fn tmp(tag: &str) -> crate::testutil::TempDir {
        crate::testutil::TempDir::new(&format!("orph-{tag}"))
    }

    fn agent(dir: &Path, name: &str, body: &str) -> std::path::PathBuf {
        let p = dir.join(name);
        fs::write(
            &p,
            format!(
                r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict><key>Label</key><string>x</string>{body}</dict></plist>"#
            ),
        )
        .unwrap();
        p
    }

    #[test]
    fn launch_agents_are_orphans_only_when_their_program_is_gone() {
        let t = tmp("agents");
        let d = t.0.clone();
        let live = agent(
            &d,
            "live.plist",
            "<key>Program</key><string>/bin/sh</string>",
        );
        let live_args = agent(
            &d,
            "args.plist",
            "<key>ProgramArguments</key><array><string>/bin/sh</string><string>-c</string></array>",
        );
        let dead = agent(
            &d,
            "dead.plist",
            "<key>Program</key><string>/Applications/Gone.app/Contents/MacOS/gone</string>",
        );
        let dead_args = agent(
            &d,
            "dead-args.plist",
            "<key>ProgramArguments</key><array><string>/no/such/bin</string></array>",
        );
        let no_program = agent(&d, "none.plist", "");
        let garbage = d.join("garbage.plist");
        fs::write(&garbage, b"not a plist").unwrap();

        assert!(launch_agent_target_exists(&live));
        assert!(launch_agent_target_exists(&live_args));
        assert!(!launch_agent_target_exists(&dead));
        assert!(!launch_agent_target_exists(&dead_args));
        // When in doubt, keep it.
        assert!(launch_agent_target_exists(&no_program));
        assert!(launch_agent_target_exists(&garbage));
    }
}
