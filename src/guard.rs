//! Depends on nothing else in mop but `util::home`, so no rule or scan code can change what it
//! allows.

use crate::util::home;
use std::fs;
use std::path::{Component, Path, PathBuf};

/// Written here, not taken from the rules, because this guards against wrong rules. A tool's own
/// home (`~/.vscode`) is not here: uninstalling the tool may take it.
const PROTECTED_IN_HOME: &[&str] = &[
    "Library",
    "Documents",
    "Desktop",
    "Downloads",
    "Pictures",
    "Movies",
    "Music",
    "Public",
    "Applications",
    ".Trash",
    ".ssh",
    ".gnupg",
    ".aws",
    ".azure",
    ".kube",
    ".docker",
    ".password-store",
    ".terraform.d",
    // shared by many tools
    ".config",
    ".local",
];

/// Not even one file below these: no rule has reason to reach in there.
const PRIVATE_SUBTREES: &[&str] = &[
    ".ssh",
    ".gnupg",
    ".password-store",
    "Library/Keychains",
    "Library/Mail",
    "Library/Messages",
];

/// Subtrees that are synced elsewhere: deleting here deletes from the cloud too.
const CLOUD_SUBTREES: &[&str] = &["Library/Mobile Documents", "Library/CloudStorage"];

/// Outside home, only below these, never the folders themselves.
const ALLOWED_OUTSIDE_HOME: &[&str] = &[
    "/Applications",
    "/Library/Application Support",
    "/Library/Caches",
    "/Library/LaunchAgents",
    "/Library/LaunchDaemons",
    "/Library/PrivilegedHelperTools",
    "/Library/Preferences",
    "/Library/Logs",
];

const PROTECTED_OUTSIDE_HOME: &[&str] = &["/Applications/Utilities"];

const SYSTEM_SUBTREES: &[&str] = &[
    "/Library/Application Support/Apple",
    "/Library/Preferences/SystemConfiguration",
];

/// Where only broken links may go: a working program there may be in use.
const LINKS_ONLY: &str = "/usr/local/bin";

/// Only the normal path components, so `/Applications//` and `/Applications/.` are judged as
/// `/Applications`; lowercased, since APFS is case-insensitive by default and `~/documents` is
/// `~/Documents`.
fn parts(p: &Path) -> Vec<String> {
    p.components()
        .filter_map(|c| match c {
            Component::Normal(s) => Some(s.to_string_lossy().to_lowercase()),
            _ => None,
        })
        .collect()
}

pub fn guard(p: &Path) -> Result<(), String> {
    guard_in(p, home())
}

pub(crate) fn guard_in(p: &Path, home: &Path) -> Result<(), String> {
    if !p.is_absolute() {
        return Err("not an absolute path".into());
    }
    if p.components().any(|c| matches!(c, Component::ParentDir)) {
        return Err("path contains ..".into());
    }
    let parts = parts(p);
    let home = self::parts(home);
    // A home of `/` (HOME=/) would put every path "in home", past the checks made for everywhere
    // else.
    if home.len() < 2 {
        return Err("the home folder looks wrong (check HOME)".into());
    }
    if home.starts_with(&parts) {
        return Err("refusing to delete home or a parent of it".into());
    }
    // Installed by hand (~/.local/bin) it looks like any other tool, and a build folder may hold
    // the one running: mop never offers itself.
    if own_exe().is_some_and(|me| self::parts(me).starts_with(&parts)) {
        return Err("that is mop itself".into());
    }
    if parts
        .iter()
        .any(|c| c.ends_with(".photoslibrary") || c.ends_with(".photolibrary"))
    {
        return Err("Photos library is protected".into());
    }
    if let Some(rel) = parts.strip_prefix(home.as_slice()) {
        let first = rel[0].as_str();
        if rel.len() == 1 && is_protected_home_name(first) {
            return Err(format!(
                "~/{} is protected",
                p.file_name().unwrap_or_default().to_string_lossy()
            ));
        }
        // Hidden folders are tools' own, judged by the rules above.
        if rel.len() == 1 && !first.starts_with('.') && holds_repos(p, 4) {
            return Err(format!(
                "~/{} holds repositories: delete them one by one",
                p.file_name().unwrap_or_default().to_string_lossy()
            ));
        }
        if first == "library" && rel.len() == 2 {
            return Err("top-level ~/Library folders are protected".into());
        }
        if PRIVATE_SUBTREES
            .iter()
            .any(|s| rel.starts_with(&self::parts(Path::new(s))))
        {
            return Err("keys, passwords, mail and messages are never deleted".into());
        }
        if CLOUD_SUBTREES
            .iter()
            .any(|c| rel.starts_with(&self::parts(Path::new(c))))
        {
            return Err(
                "iCloud / cloud-synced folder: delete it from the cloud app instead".into(),
            );
        }
        return Ok(());
    }
    if PROTECTED_OUTSIDE_HOME
        .iter()
        .any(|x| self::parts(Path::new(x)) == parts)
    {
        return Err(format!("{} is protected", p.display()));
    }
    if parts.first().is_some_and(|c| c == "library")
        && (parts.iter().any(|c| c.starts_with("com.apple."))
            || SYSTEM_SUBTREES
                .iter()
                .any(|x| parts.starts_with(&self::parts(Path::new(x)))))
    {
        return Err("part of macOS".into());
    }
    if parts.starts_with(&self::parts(Path::new(LINKS_ONLY))) {
        let broken = fs::symlink_metadata(p).is_ok_and(|m| m.file_type().is_symlink())
            && fs::metadata(p).is_err();
        // Three parts: a link right in /usr/local/bin, not in a folder below.
        return if parts.len() == 3 && broken {
            Ok(())
        } else {
            Err(format!("only broken links are removed from {LINKS_ONLY}"))
        };
    }
    if ALLOWED_OUTSIDE_HOME.iter().any(|a| {
        let a = self::parts(Path::new(a));
        parts.len() > a.len() && parts.starts_with(&a)
    }) {
        return Ok(());
    }
    Err("outside the allowed locations".into())
}

/// The running program, links resolved; None if macOS will not say.
fn own_exe() -> Option<&'static Path> {
    static EXE: std::sync::OnceLock<Option<PathBuf>> = std::sync::OnceLock::new();
    EXE.get_or_init(|| std::env::current_exe().and_then(fs::canonicalize).ok())
        .as_deref()
}

pub fn is_protected_home_name(name: &str) -> bool {
    PROTECTED_IN_HOME
        .iter()
        .any(|x| x.eq_ignore_ascii_case(name))
}

/// `depth` 4 reaches `~/go/src/github.com/org/repo`.
fn holds_repos(dir: &Path, depth: usize) -> bool {
    if dir.file_name().is_some_and(|n| n == "node_modules") {
        return false;
    }
    if [".git", ".hg", ".jj", ".svn", ".sl"]
        .iter()
        .any(|m| dir.join(m).exists())
    {
        return true;
    }
    depth > 0
        && fs::read_dir(dir).is_ok_and(|rd| {
            rd.flatten().any(|e| {
                let name = e.file_name();
                e.file_type().is_ok_and(|t| t.is_dir())
                    && !name.to_string_lossy().starts_with('.')
                    && holds_repos(&e.path(), depth - 1)
            })
        })
}

/// Where `p` really is, spelled as on disk: its parent resolved (links followed), its name as the
/// folder lists it. APFS finds a name whatever its case or Unicode form (`~/.ſſh` opens `~/.ssh`),
/// so a check on the spelling asked for can be fooled: the guard judges this one too. The last
/// component is not followed, so a symlink is judged, and removed, as itself.
pub(crate) fn real_location(p: &Path) -> std::io::Result<PathBuf> {
    use std::os::unix::fs::MetadataExt;
    let (Some(parent), Some(name)) = (p.parent(), p.file_name()) else {
        return Err(std::io::Error::other("no parent folder"));
    };
    let parent = fs::canonicalize(parent)?;
    let at = parent.join(name);
    let md = fs::symlink_metadata(&at)?;
    if !md.file_type().is_symlink() {
        return fs::canonicalize(&at);
    }
    // A link: the folder's own entry for this very file gives its spelling.
    let listed = fs::read_dir(&parent)?.flatten().find(|e| {
        e.metadata()
            .is_ok_and(|m| m.ino() == md.ino() && m.dev() == md.dev())
    });
    Ok(listed.map_or(at, |e| parent.join(e.file_name())))
}

/// A checkout itself may go; a folder of them goes one by one.
pub(crate) fn holds_precious(dir: &Path, home: &Path) -> Option<String> {
    if holds_photos(dir, 3) {
        return Some("holds a Photos library".into());
    }
    let rel = dir.strip_prefix(home).ok()?;
    let own = rel
        .components()
        .all(|c| !c.as_os_str().to_string_lossy().starts_with('.'))
        && !rel.starts_with("Library");
    let checkout = [".git", ".hg", ".jj", ".svn", ".sl"]
        .iter()
        .any(|m| dir.join(m).exists());
    let below = || {
        fs::read_dir(dir).is_ok_and(|rd| {
            rd.flatten().any(|e| {
                e.file_type().is_ok_and(|t| t.is_dir())
                    && !e.file_name().to_string_lossy().starts_with('.')
                    && holds_repos(&e.path(), 3)
            })
        })
    };
    (own && !checkout && below()).then(|| "holds repositories: delete them one by one".into())
}

fn holds_photos(dir: &Path, depth: usize) -> bool {
    fs::read_dir(dir).is_ok_and(|rd| {
        rd.flatten().any(|e| {
            let name = e.file_name().to_string_lossy().to_lowercase();
            e.file_type().is_ok_and(|t| t.is_dir())
                && (name.ends_with(".photoslibrary")
                    || name.ends_with(".photolibrary")
                    || (depth > 0
                        && !name.starts_with('.')
                        && name != "node_modules"
                        && holds_photos(&e.path(), depth - 1)))
        })
    })
}

pub fn is_protected_name(p: &Path) -> bool {
    let name = p.file_name().and_then(|n| n.to_str()).unwrap_or("");
    // Claude Code keeps long-term memory inside ~/.claude/projects/<project>/memory.
    matches!(
        name,
        "memory" | "CLAUDE.md" | "AGENTS.md" | "settings.json" | ".DS_Store"
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::TempDir as FakeHome;

    fn refused(p: &str) -> bool {
        guard(Path::new(p)).is_err()
    }

    #[test]
    fn a_home_of_slash_guards_nothing_so_nothing_passes() {
        for p in ["/etc/hosts", "/usr/local/lib/x", "/Users/someone/x"] {
            assert!(guard_in(Path::new(p), Path::new("/")).is_err(), "{p}");
        }
    }

    #[test]
    fn keys_mail_and_messages_are_never_reached_into() {
        let h = Path::new("/Users/you");
        for rel in [
            ".ssh/id_ed25519",
            ".gnupg/private-keys-v1.d",
            ".password-store/bank.gpg",
            "Library/Keychains/login.keychain-db",
            "Library/Mail/V10",
            "Library/Messages/chat.db",
        ] {
            assert!(guard_in(&h.join(rel), h).is_err(), "{rel}");
        }
        assert!(guard_in(&h.join(".npm/_cacache"), h).is_ok());
    }

    #[test]
    fn guard_rails() {
        let h = home();
        assert!(guard(h).is_err());
        assert!(guard(Path::new("/")).is_err());
        assert!(guard(Path::new("/Users")).is_err());
        assert!(guard(&h.join("Library")).is_err());
        assert!(guard(&h.join("Library/Caches")).is_err());
        assert!(guard(&h.join("Documents")).is_err());
        assert!(guard(&h.join("Library/Mobile Documents/com~apple~CloudDocs/x")).is_err());
        assert!(guard(&h.join("Library/Caches/foo")).is_ok());
        assert!(guard(&h.join(".npm/_cacache")).is_ok());
        assert!(guard(Path::new("/System/Library/foo")).is_err());
        assert!(guard(Path::new("/Applications")).is_err());
        assert!(guard(Path::new("/Applications/Foo.app")).is_ok());
        assert!(guard(&h.join("Library/Caches/../../Documents")).is_err());
    }

    #[test]
    fn guard_refuses_relative_and_parent_paths() {
        assert!(refused("Library/Caches/foo"));
        assert!(refused("./foo"));
        assert!(refused("/Applications/Foo.app/../.."));
        assert!(refused("/Library/Caches/x/../../../etc"));
    }

    #[test]
    fn guard_refuses_allowed_roots_spelled_differently() {
        // A trailing slash or `.` used to slip past a string comparison.
        for p in [
            "/Applications/",
            "/Applications//",
            "/Applications/.",
            "/Applications/./",
            "/applications",
            "/APPLICATIONS/",
            "/Library/Caches/",
            "/Library/Caches/.",
            "/library/caches",
            "/Library/Application Support//",
            "/Library/LaunchDaemons/.",
            "/Library",
            "/Library/",
        ] {
            assert!(refused(p), "{p} must be refused");
        }
    }

    #[test]
    fn guard_allows_only_below_the_allowed_roots() {
        for p in [
            "/Applications/Foo.app",
            "/Applications/Vendor/Foo.app",
            "/Library/Caches/com.foo",
            "/Library/Application Support/Foo",
            "/Library/LaunchAgents/com.foo.plist",
            "/Library/LaunchDaemons/com.foo.plist",
            "/Library/PrivilegedHelperTools/com.foo.helper",
            "/Library/Preferences/com.foo.plist",
            "/Library/Logs/Foo",
        ] {
            assert!(!refused(p), "{p} should be allowed");
        }
        for p in [
            "/Applications/Utilities",
            "/applications/utilities/",
            "/System/Applications/Foo.app",
            "/Library/Frameworks/Foo.framework",
            "/Library/Extensions/Foo.kext",
            "/usr/local/bin",
            "/usr/local/lib/foo",
            "/usr/local/foo",
            "/opt/homebrew",
            "/private/var/folders/x",
            "/Volumes/Backup",
            "/etc/hosts",
            "/bin/rm",
            "/ApplicationsX/Foo.app",
            "/Library/CachesX/foo",
            // macOS's own, inside allowed locations.
            "/Library/Application Support/Apple/Foo",
            "/Library/Preferences/SystemConfiguration",
            "/Library/Preferences/com.apple.loginwindow.plist",
            "/Library/LaunchDaemons/com.apple.foo.plist",
            // Not a broken link (here: not there at all, or a real program).
            "/usr/local/bin/mop-no-such-link",
            "/usr/bin/true",
        ] {
            assert!(refused(p), "{p} must be refused");
        }
    }

    #[test]
    fn mop_never_deletes_itself_or_a_folder_holding_it() {
        // This test's own binary, with the folder two up taken as home: the folder it sits in
        // would otherwise be an ordinary folder to offer. (Cargo's layout of target/ varies.)
        let me = std::env::current_exe().unwrap().canonicalize().unwrap();
        let home = me.ancestors().nth(2).unwrap();
        for p in [me.as_path(), me.parent().unwrap()] {
            assert_eq!(
                guard_in(p, home),
                Err("that is mop itself".into()),
                "{}",
                p.display()
            );
        }
        assert!(guard_in(&home.join("mop-test-elsewhere"), home).is_ok());
    }

    #[test]
    fn guard_protects_home_folders_that_hold_repositories() {
        let h = FakeHome::new("repos");
        let g = |rel: &str| guard_in(&h.0.join(rel), &h.0);
        h.write("work/org/team/app/.git/HEAD", "data"); // three folders down
        h.write("Code/.git/HEAD", "data"); // a repository itself
        h.write("go/src/github.com/org/repo/.git/HEAD", "data"); // four, like GOPATH
        h.write("hg/lib/.hg/store", "data"); // not only git
        h.write("node_modules/pkg/.git/HEAD", "data"); // a dependency folder is not yours
        h.write("deep/a/b/c/d/e/.git/HEAD", "data"); // too deep to look for
        h.write("stuff/node_modules/pkg/.git/HEAD", "data"); // dependencies do not count
        h.write(".tool/.git/HEAD", "data"); // a tool's own: left to the rules
        h.write("old/file", "data");
        for rel in ["work", "WORK", "Code", "go", "hg"] {
            assert!(g(rel).is_err(), "~/{rel} must be refused");
        }
        for rel in [
            "deep",
            "node_modules",
            "stuff",
            ".tool",
            "old",
            "work/org",
            "work/org/team/app",
            "Code/src",
        ] {
            assert!(g(rel).is_ok(), "~/{rel} should be allowed");
        }
    }

    #[test]
    fn guard_protects_home_folders_whatever_the_case() {
        let h = FakeHome::new("case");
        let g = |rel: &str| guard_in(&h.0.join(rel), &h.0);
        for rel in [
            "Documents",
            "documents",
            "DOCUMENTS",
            "Documents/",
            "Documents/.",
            "Desktop",
            "downloads",
            "Pictures",
            ".ssh",
            ".SSH",
            ".gnupg",
            ".config",
            ".aws",
            ".Kube",
            ".docker",
            ".Trash",
            "Library",
            "library",
            "Library/Caches",
            "library/caches",
            "LIBRARY/Application Support",
            "Library/Preferences",
            "Library/Mobile Documents",
            "library/mobile documents/com~apple~CloudDocs/x",
            "Library/CloudStorage/GoogleDrive-x/My Drive",
            "library/cloudstorage/Dropbox/file",
            "Pictures/Photos Library.photoslibrary",
            "Pictures/Photos Library.photoslibrary/originals/x.jpg",
            "Pictures/Old.PHOTOSLIBRARY",
        ] {
            assert!(g(rel).is_err(), "~/{rel} must be refused");
        }
        for rel in [
            "Library/Caches/com.foo",
            "library/caches/com.foo",
            "Library/Application Support/Foo",
            ".npm/_cacache",
            "Documents/old.zip",
            "Projects/app/node_modules",
        ] {
            assert!(g(rel).is_ok(), "~/{rel} should be allowed");
        }
    }

    #[test]
    fn guard_refuses_home_and_its_parents_whatever_the_case() {
        let h = FakeHome::new("parents");
        assert!(guard_in(&h.0, &h.0).is_err());
        assert!(guard_in(Path::new(&format!("{}/", h.0.display())), &h.0).is_err());
        assert!(guard_in(h.0.parent().unwrap(), &h.0).is_err());
        let upper = PathBuf::from(h.0.to_string_lossy().to_uppercase());
        assert!(guard_in(&upper, &h.0).is_err());
        assert!(guard_in(&upper.join("Documents"), &h.0).is_err());
        assert!(guard_in(Path::new("/"), &h.0).is_err());
    }
}
