//! Walking home for build output.

use super::git::judge;
use crate::model::Build;
use std::collections::HashSet;
use std::fs;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

/// (artifact folder, marker files of which at least one must sit next to it; none listed: no marker
/// needed)
pub(super) const ARTIFACTS: &[(&str, &[&str])] = &[
    ("node_modules", &["package.json"]),
    (".next", &["package.json"]),
    (".nuxt", &["package.json"]),
    (".svelte-kit", &["package.json"]),
    (".turbo", &["package.json"]),
    (".parcel-cache", &["package.json"]),
    (".angular", &["package.json", "angular.json"]),
    ("target", &["Cargo.toml", "pom.xml"]),
    (
        ".venv",
        &["pyproject.toml", "requirements.txt", "setup.py", "Pipfile"],
    ),
    (
        "venv",
        &["pyproject.toml", "requirements.txt", "setup.py", "Pipfile"],
    ),
    ("Pods", &["Podfile"]),
    (".build", &["Package.swift"]),
    (".dart_tool", &["pubspec.yaml"]),
    (
        "build",
        &[
            "build.gradle",
            "build.gradle.kts",
            "settings.gradle",
            "settings.gradle.kts",
            "pubspec.yaml",
        ],
    ),
    (
        ".gradle",
        &[
            "build.gradle",
            "build.gradle.kts",
            "settings.gradle",
            "settings.gradle.kts",
        ],
    ),
    (".zig-cache", &["build.zig"]),
    ("zig-cache", &["build.zig"]),
    ("zig-out", &["build.zig"]),
    ("DerivedData", &[]),
];

pub(super) fn is_artifact_name(name: &str) -> bool {
    ARTIFACTS.iter().any(|(a, _)| *a == name)
}

/// A folder named like build output but holding none of these is offered as risky.
pub(super) fn looks_built(name: &str, markers: &HashSet<&str>, dir: &Path) -> bool {
    let has = |names: &[&str]| names.iter().any(|n| dir.join(n).exists());
    match name {
        "node_modules" => {
            has(&[
                ".package-lock.json",
                ".modules.yaml",
                ".yarn-integrity",
                ".yarn-state.yml",
                ".pnpm",
                ".bin",
            ]) || holds_packages(dir)
        }
        ".next" => has(&[
            "BUILD_ID",
            "build-manifest.json",
            "cache",
            "server",
            "trace",
        ]),
        ".nuxt" => has(&["nuxt.d.ts", "manifest", "dist", "dev", "tsconfig.json"]),
        ".svelte-kit" => has(&["generated", "output", "ambient.d.ts", "tsconfig.json"]),
        ".turbo" => has(&["cache", "cookies", "runs", "daemon"]),
        ".parcel-cache" => has(&["data.mdb", "lock.mdb"]),
        ".angular" => has(&["cache"]),
        "target" if markers.contains("Cargo.toml") => {
            has(&["CACHEDIR.TAG", ".rustc_info.json", "debug", "release"])
        }
        "target" => has(&[
            "classes",
            "test-classes",
            "maven-status",
            "maven-archiver",
            "generated-sources",
        ]),
        ".venv" | "venv" => has(&["pyvenv.cfg", "conda-meta"]),
        "Pods" => has(&["Manifest.lock", "Pods.xcodeproj"]),
        ".build" => has(&[
            "workspace-state.json",
            "checkouts",
            "repositories",
            "artifacts",
            "debug",
            "release",
        ]),
        ".dart_tool" => has(&["package_config.json", "pub", "flutter_build"]),
        "build" => has(&[
            ".last_build_id",
            "intermediates",
            "outputs",
            "tmp",
            "generated",
            "kotlin",
            "classes",
            "reports",
            "test-results",
            "flutter_assets",
            "native_assets",
        ]),
        ".gradle" => {
            has(&[
                "file-system.probe",
                "buildOutputCleanup",
                "vcs-1",
                "configuration-cache",
            ]) || fs::read_dir(dir).is_ok_and(|rd| {
                rd.flatten().any(|e| {
                    e.file_name()
                        .to_string_lossy()
                        .starts_with(|c: char| c.is_ascii_digit())
                })
            })
        }
        ".zig-cache" | "zig-cache" => has(&["h", "o", "z", "tmp"]),
        "zig-out" => has(&["bin", "lib"]),
        "DerivedData" => {
            has(&[
                "ModuleCache.noindex",
                "SymbolCache.noindex",
                "CompilationCache.noindex",
            ]) || fs::read_dir(dir)
                .is_ok_and(|rd| rd.flatten().any(|e| e.path().join("info.plist").is_file()))
        }
        _ => false,
    }
}

/// A node_modules with packages in it (some installers leave no marker file). Only its first
/// entries are looked at: enough to tell, and cheap.
pub(super) fn holds_packages(dir: &Path) -> bool {
    fs::read_dir(dir).is_ok_and(|rd| {
        rd.flatten().take(50).any(|e| {
            let p = e.path();
            p.join("package.json").is_file()
                || (e.file_name().to_string_lossy().starts_with('@')
                    && fs::read_dir(&p).is_ok_and(|s| {
                        s.flatten()
                            .take(5)
                            .any(|x| x.path().join("package.json").is_file())
                    }))
        })
    })
}

/// macOS packages: a folder Finder shows as one file, an app's or a document's own (an Electron app
/// ships a package.json next to its node_modules; an Alfred workflow its own node_modules). Any
/// folder holding `Contents/Info.plist` counts too.
pub(super) const BUNDLES: &[&str] = &[
    "alfredpreferences",
    "alfredworkflow",
    "app",
    "appex",
    "band",
    "bundle",
    "component",
    "dsym",
    "fcpbundle",
    "framework",
    "imovielibrary",
    "kext",
    "logicx",
    "musiclibrary",
    "photolibrary",
    "photoslibrary",
    "playground",
    "plugin",
    "prefpane",
    "pvm",
    "qlgenerator",
    "saver",
    "sparsebundle",
    "tvlibrary",
    "utm",
    "vmwarevm",
    "vst",
    "vst3",
    "xcarchive",
    "xcodeproj",
    "xcresult",
    "xcworkspace",
];

pub(super) fn is_bundle(name: &str) -> bool {
    name.rsplit_once('.')
        .is_some_and(|(_, ext)| BUNDLES.iter().any(|b| b.eq_ignore_ascii_case(ext)))
}

/// Only git can be asked which folders are source.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Vcs {
    Git,
    Mercurial,
    Jujutsu,
    Sapling,
    Subversion,
    Bazaar,
    Darcs,
    Pijul,
    Fossil,
}

impl Vcs {
    pub(super) fn name(self) -> &'static str {
        match self {
            Vcs::Git => "git",
            Vcs::Mercurial => "Mercurial",
            Vcs::Jujutsu => "Jujutsu",
            Vcs::Sapling => "Sapling",
            Vcs::Subversion => "Subversion",
            Vcs::Bazaar => "Bazaar",
            Vcs::Darcs => "Darcs",
            Vcs::Pijul => "Pijul",
            Vcs::Fossil => "Fossil",
        }
    }
}

pub(super) const VCS: &[(&str, Vcs)] = &[
    (".git", Vcs::Git),
    (".hg", Vcs::Mercurial),
    (".jj", Vcs::Jujutsu),
    (".sl", Vcs::Sapling),
    (".svn", Vcs::Subversion),
    (".bzr", Vcs::Bazaar),
    ("_darcs", Vcs::Darcs),
    (".pijul", Vcs::Pijul),
    (".fslckout", Vcs::Fossil),
];

#[derive(Default)]
pub struct Walk {
    /// (project, its build output), sorted.
    pub builds: Vec<(PathBuf, Build)>,
    /// Folders holding pyvenv.cfg, sorted.
    pub venvs: Vec<PathBuf>,
    /// Files naming the language version a project wants (`.python-version`…), sorted.
    pub pins: Vec<PathBuf>,
    /// Folders macOS would not let it read (no Full Disk Access: ~/Documents, ~/Desktop…), sorted:
    /// what is in them was not seen.
    pub unread: Vec<PathBuf>,
}

#[derive(Clone, Default)]
pub(super) struct Ctx {
    /// The outermost checkout below home: the project.
    pub(super) owner: Option<Arc<PathBuf>>,
    /// The nearest checkout (home's own included).
    pub(super) checkout: Option<Checkout>,
}

#[derive(Clone)]
pub(super) struct Checkout {
    pub(super) root: Arc<PathBuf>,
    pub(super) vcs: Vcs,
}

pub(super) struct Found {
    pub(super) project: PathBuf,
    pub(super) folder: PathBuf,
    pub(super) checkout: Option<Checkout>,
    pub(super) looks_built: bool,
}

#[derive(Default)]
pub(super) struct Raw {
    pub(super) builds: Vec<Found>,
    pub(super) venvs: Vec<PathBuf>,
    pub(super) pins: Vec<PathBuf>,
    pub(super) unread: Vec<PathBuf>,
}

/// Hidden folders are walked too. Not entered: `~/Library` (apps' data, which the other rules
/// cover; reading it makes macOS ask about every app's container), `~/.Trash`, version-control
/// internals, dependency trees, environments, macOS packages, symlinks, folders only in the cloud
/// and other disks mounted inside home. Each repository is then asked which of its build folders it
/// tracks (source: never offered) or does not ignore.
pub fn discover(home: &Path) -> Walk {
    let Ok(md) = fs::metadata(home) else {
        return Walk::default();
    };
    let raw = Mutex::new(Raw::default());
    let dev = md.dev();
    rayon::scope(|s| visit(s, home, home.to_path_buf(), dev, Ctx::default(), &raw));
    let raw = raw.into_inner().unwrap_or_default();
    let mut builds = judge(home, raw.builds);
    builds.sort();
    let mut venvs = raw.venvs;
    venvs.sort();
    let mut unread = raw.unread;
    unread.sort();
    let mut pins = raw.pins;
    pins.sort();
    Walk {
        builds,
        venvs,
        pins,
        unread,
    }
}

/// Subfolders are spawned, so the stack stays flat however deep the tree goes.
pub(super) fn visit<'s>(
    s: &rayon::Scope<'s>,
    home: &'s Path,
    dir: PathBuf,
    dev: u64,
    ctx: Ctx,
    raw: &'s Mutex<Raw>,
) {
    let rd = match fs::read_dir(&dir) {
        Ok(rd) => rd,
        Err(e) => {
            if e.kind() == std::io::ErrorKind::PermissionDenied
                && let Ok(mut r) = raw.lock()
            {
                r.unread.push(dir);
            }
            return;
        }
    };
    // file_type() does not follow symlinks: a link to a folder is not a folder here. Paths are made
    // only for folders: most entries are files. A folder in the cloud only (iCloud Desktop &
    // Documents) is not one either: it is neither entered (that downloads it) nor offered (deleting
    // it deletes the cloud copy).
    let entries: Vec<(String, Option<fs::DirEntry>)> = rd
        .flatten()
        .map(|e| {
            let name = e.file_name().to_string_lossy().into_owned();
            let is_dir = e.file_type().is_ok_and(|t| t.is_dir())
                && e.metadata().is_ok_and(|m| !crate::util::is_dataless(&m));
            (name, is_dir.then_some(e))
        })
        .collect();
    let names: HashSet<&str> = entries.iter().map(|(n, _)| n.as_str()).collect();
    let at_home = dir == home;
    // A macOS package whose extension is not in `BUNDLES`.
    if names.contains("Contents") && dir.join("Contents/Info.plist").is_file() {
        return;
    }
    let pins: Vec<PathBuf> = crate::scan::pins::PROJECT_FILES
        .iter()
        .filter(|f| names.contains(**f))
        .map(|f| dir.join(f))
        .filter(|p| p.is_file())
        .collect();
    if !pins.is_empty()
        && let Ok(mut r) = raw.lock()
    {
        r.pins.extend(pins);
    }
    if names.contains("pyvenv.cfg") {
        if let Ok(mut r) = raw.lock() {
            r.venvs.push(dir);
        }
        return;
    }
    // A conda environment: its packages, not projects.
    if names.contains("conda-meta") {
        return;
    }
    // Installed by an app, not built here: its node_modules and dist are part of it. VS Code and
    // its forks write `.vsixmanifest` into every extension (old ones are the editor-extensions
    // rule's); Raycast marks the node_modules it installs.
    if names.contains(".vsixmanifest")
        || (names.contains("node_modules")
            && dir
                .join("node_modules/.raycast-shared-dependencies")
                .exists())
    {
        return;
    }
    let mut ctx = ctx;
    // Colocated checkouts (.jj next to .git) are asked through git.
    let here = VCS
        .iter()
        .filter(|(m, _)| names.contains(m))
        .min_by_key(|(_, vcs)| *vcs != Vcs::Git)
        .map(|(_, vcs)| *vcs);
    if let Some(vcs) = here {
        let me = Arc::new(dir.clone());
        if ctx.owner.is_none() && dir != home {
            ctx.owner = Some(me.clone());
        }
        ctx.checkout = Some(Checkout { root: me, vcs });
    }
    let mut found = Vec::new();
    for (name, entry) in &entries {
        let Some(entry) = entry else {
            continue;
        };
        let path = &entry.path();
        let marked = ARTIFACTS.iter().any(|(a, markers)| {
            a == name && (markers.is_empty() || markers.iter().any(|m| names.contains(m)))
        });
        if marked {
            found.push(Found {
                project: ctx.owner.as_deref().unwrap_or(&dir).clone(),
                folder: path.clone(),
                checkout: ctx.checkout.clone(),
                looks_built: looks_built(name, &names, path),
            });
            continue;
        }
        let skip = VCS.iter().any(|(m, _)| m == name)
            || matches!(name.as_str(), "node_modules" | "site-packages")
            || (at_home && matches!(name.as_str(), "Library" | ".Trash"))
            || is_bundle(name)
            // Another disk mounted inside home. The entry's own metadata, not a link's target: it
            // is not a link.
            || entry.metadata().map_or(true, |m| m.dev() != dev);
        if skip {
            continue;
        }
        let (path, ctx) = (path.clone(), ctx.clone());
        s.spawn(move |s| visit(s, home, path, dev, ctx, raw));
    }
    if !found.is_empty()
        && let Ok(mut r) = raw.lock()
    {
        r.builds.extend(found);
    }
}

/// The last walk of home, reused for a minute: the scan's rules and the tools' Python check both
/// need it.
pub fn home_walk() -> Arc<Walk> {
    static LAST: Mutex<Option<(std::time::Instant, Arc<Walk>)>> = Mutex::new(None);
    let mut last = LAST.lock().unwrap_or_else(|e| e.into_inner());
    if let Some((t, w)) = last.as_ref()
        && t.elapsed() < std::time::Duration::from_secs(60)
    {
        return w.clone();
    }
    let w = Arc::new(discover(crate::util::home()));
    *last = Some((std::time::Instant::now(), w.clone()));
    w
}
