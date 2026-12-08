use std::path::{Path, PathBuf};
use std::time::Duration;

pub struct Running {
    /// Each process's executable, and the absolute paths in its arguments (`node
    /// /…/versions/1.2.3/index.js`).
    paths: Vec<(i32, PathBuf)>,
    apps: Vec<App>,
    complete: bool,
}

impl Running {
    pub fn snapshot() -> Self {
        match (exec_paths(), arg_paths()) {
            (Some(mut v), Some(a)) => {
                let apps = apps_of(v.iter().map(|(_, p)| p.as_path()));
                v.extend(a);
                Running {
                    paths: v,
                    apps,
                    complete: true,
                }
            }
            _ => Running::unknown(),
        }
    }

    /// False when the processes could not all be listed: then a path that no listed process uses
    /// may still be in use.
    pub fn complete(&self) -> bool {
        self.complete
    }

    #[cfg(test)]
    pub fn from_paths(paths: &[(i32, &str)]) -> Self {
        Running {
            paths: paths.iter().map(|(p, s)| (*p, PathBuf::from(s))).collect(),
            apps: Vec::new(),
            complete: true,
        }
    }

    #[cfg(test)]
    pub fn from_apps(apps: Vec<App>) -> Self {
        Running {
            paths: Vec::new(),
            apps,
            complete: true,
        }
    }

    pub(crate) fn unknown() -> Self {
        Running {
            paths: Vec::new(),
            apps: Vec::new(),
            complete: false,
        }
    }

    /// An app rewrites its caches while it runs, and deleting them under it can crash it or leave
    /// it half broken.
    pub fn app_owning(&self, p: &Path) -> Option<&str> {
        owner(&self.apps, crate::util::home(), p).map(|a| a.name.as_str())
    }

    pub fn using(&self, p: &Path) -> Option<(i32, &Path)> {
        let real = std::fs::canonicalize(p).ok();
        self.paths
            .iter()
            .find(|(_, r)| r.starts_with(p) || real.as_ref().is_some_and(|c| r.starts_with(c)))
            .map(|(pid, r)| (*pid, r.as_path()))
    }
}

#[derive(Debug, Clone)]
pub struct App {
    pub name: String,
    /// Squeezed like every key here.
    id: String,
    /// The company part of the id (`google`): `Caches/Google/Chrome`.
    vendor: String,
    keys: Vec<String>,
}

/// `Brave-Browser` = `Brave Browser`.
fn squeeze(s: &str) -> String {
    s.chars()
        .filter(|c| c.is_alphanumeric() || *c == '.')
        .flat_map(char::to_lowercase)
        .collect()
}

impl App {
    pub fn new(name: &str, bundle_id: &str, bundle_names: &[&str]) -> Self {
        let id = squeeze(bundle_id);
        let labels: Vec<&str> = id.split('.').collect();
        let vendor = if labels.len() >= 3 {
            labels[1].to_string()
        } else {
            String::new()
        };
        let mut keys: Vec<String> = [name, bundle_id]
            .iter()
            .chain(bundle_names)
            .map(|k| squeeze(k))
            .filter(|k| !k.is_empty())
            .collect();
        keys.sort();
        keys.dedup();
        App {
            name: name.to_string(),
            id,
            vendor,
            keys,
        }
    }

    /// `c1/c2`: the first two folder names under a ~/Library area, squeezed.
    fn owns(&self, c1: &str, c2: Option<&str>) -> bool {
        // `com.microsoft.VSCode.ShipIt` is VS Code's too.
        let named = |c: &str| {
            self.keys.iter().any(|k| c == k)
                || (!self.id.is_empty()
                    && c.strip_prefix(&self.id).is_some_and(|r| r.starts_with('.')))
        };
        if named(c1) {
            return true;
        }
        // A company's folder holding the app's: Google/Chrome, BraveSoftware/Brave-Browser,
        // JetBrains/IntelliJIdea2024.1. The whole company folder holds it too. Names under four
        // letters are too common to match by.
        let vendor = self.vendor.len() >= 4
            && (c1 == self.vendor || c1.strip_prefix(&self.vendor) == Some("software"));
        vendor
            && c2.is_none_or(|c2| {
                named(c2)
                    || self
                        .keys
                        .iter()
                        .any(|k| k.len() >= 4 && c2.starts_with(k.as_str()))
            })
    }
}

/// Where apps keep what they use while running. Not Logs, nor saved window state: rewritten, but
/// nothing breaks.
const APP_AREAS: &[&str] = &[
    "Library/Caches",
    "Library/Application Support",
    "Library/Containers",
    "Library/HTTPStorages",
    "Library/WebKit",
    "Library/Developer",
];

fn owner<'a>(apps: &'a [App], home: &Path, p: &Path) -> Option<&'a App> {
    let rest = APP_AREAS
        .iter()
        .find_map(|a| p.strip_prefix(home.join(a)).ok())?;
    let mut names = rest
        .components()
        .filter_map(|c| c.as_os_str().to_str())
        .map(squeeze);
    let c1 = names.next()?;
    let c2 = names.next();
    apps.iter().find(|a| a.owns(&c1, c2.as_deref()))
}

/// The innermost `.app` holding each (a helper's own, beside its main app's process).
fn apps_of<'a>(exes: impl Iterator<Item = &'a Path>) -> Vec<App> {
    let mut bundles: Vec<PathBuf> = exes
        .filter_map(|e| {
            e.ancestors()
                .find(|a| a.extension().is_some_and(|x| x == "app"))
                .map(Path::to_path_buf)
        })
        .collect();
    bundles.sort();
    bundles.dedup();
    bundles.iter().filter_map(|b| app_at(b)).collect()
}

fn app_at(bundle: &Path) -> Option<App> {
    let stem = bundle.file_stem()?.to_str()?;
    let info: Option<plist::Dictionary> = plist::from_file(bundle.join("Contents/Info.plist")).ok();
    let get = |k: &str| {
        info.as_ref()
            .and_then(|d| d.get(k))
            .and_then(plist::Value::as_string)
            .unwrap_or_default()
    };
    Some(App::new(
        stem,
        get("CFBundleIdentifier"),
        &[get("CFBundleName"), get("CFBundleDisplayName")],
    ))
}

fn exec_paths() -> Option<Vec<(i32, PathBuf)>> {
    let mut pids = all_pids()?;
    pids.retain(|&p| p > 0);
    let mut out = Vec::new();
    let mut buf = vec![0u8; libc::PROC_PIDPATHINFO_MAXSIZE as usize];
    for pid in pids {
        // SAFETY: the buffer is valid for its length.
        let len = unsafe {
            libc::proc_pidpath(
                pid,
                buf.as_mut_ptr().cast(),
                u32::try_from(buf.len()).unwrap_or(0),
            )
        };
        if let Ok(len) = usize::try_from(len)
            && len > 0
        {
            let s = String::from_utf8_lossy(&buf[..len.min(buf.len())]).into_owned();
            out.push((pid, PathBuf::from(s)));
        }
    }
    Some(out)
}

/// A full buffer may mean some were cut off: asked again with more room, never taken as the whole
/// list.
fn all_pids() -> Option<Vec<i32>> {
    let mut cap = 4096usize;
    while cap <= 1 << 20 {
        let mut pids = vec![0i32; cap];
        let bytes = libc::c_int::try_from(cap * size_of::<i32>()).ok()?;
        // SAFETY: the buffer is valid for `bytes` bytes.
        let n = unsafe { libc::proc_listallpids(pids.as_mut_ptr().cast(), bytes) };
        let n = usize::try_from(n).ok()?; // -1: failed
        if n < cap {
            pids.truncate(n);
            return Some(pids);
        }
        cap *= 2;
    }
    None
}

pub fn command_lines() -> Option<Vec<(i32, String)>> {
    // `ww`: lines whole, not cut at a terminal's width.
    let o = crate::util::run(
        "/bin/ps",
        &["-axww", "-o", "pid=,args="],
        Duration::from_secs(10),
    )?;
    if !o.ok {
        return None;
    }
    let lines = o
        .stdout
        .lines()
        .filter_map(|l| {
            let l = l.trim_start();
            let (pid, rest) = l.split_once(' ')?;
            Some((pid.parse().ok()?, rest.trim().to_string()))
        })
        .collect();
    Some(lines)
}

fn arg_paths() -> Option<Vec<(i32, PathBuf)>> {
    let all = command_lines()?
        .into_iter()
        .flat_map(|(pid, c)| {
            // `ps` joins the arguments with spaces, so an argument path that holds a space is cut
            // there, and what lies past it is not seen as in use.
            c.split_whitespace()
                .filter(|t| t.starts_with('/'))
                .map(|t| (pid, PathBuf::from(t)))
                .collect::<Vec<_>>()
        })
        .collect();
    Some(all)
}

#[cfg(test)]
mod tests {
    use super::{App, apps_of, owner};
    use std::path::Path;

    fn apps() -> Vec<App> {
        vec![
            App::new("Google Chrome", "com.google.Chrome", &["Chrome"]),
            App::new("Visual Studio Code", "com.microsoft.VSCode", &["Code"]),
            App::new("Brave Browser", "com.brave.Browser", &["Brave Browser"]),
            App::new(
                "IntelliJ IDEA",
                "com.jetbrains.intellij",
                &["IntelliJ IDEA"],
            ),
        ]
    }

    #[test]
    fn an_apps_folders_are_its_own_wherever_it_keeps_them() {
        let (apps, home) = (apps(), Path::new("/Users/u"));
        let who = |rel: &str| owner(&apps, home, &home.join(rel)).map(|a| a.name.as_str());
        for (rel, app) in [
            ("Library/Caches/Google/Chrome", "Google Chrome"),
            ("Library/Caches/Google", "Google Chrome"),
            (
                "Library/Application Support/Google/Chrome/Default/GPUCache",
                "Google Chrome",
            ),
            ("Library/Caches/com.google.Chrome", "Google Chrome"),
            (
                "Library/Application Support/Code/CachedData",
                "Visual Studio Code",
            ),
            (
                "Library/Caches/com.microsoft.VSCode.ShipIt",
                "Visual Studio Code",
            ),
            ("Library/Caches/BraveSoftware", "Brave Browser"),
            (
                "Library/Application Support/BraveSoftware/Brave-Browser/Default/GPUCache",
                "Brave Browser",
            ),
            (
                "Library/Caches/JetBrains/IntelliJIdea2024.1/caches",
                "IntelliJ IDEA",
            ),
        ] {
            assert_eq!(who(rel), Some(app), "{rel}");
        }
        for rel in [
            // Another app of the same company, or another IDE.
            "Library/Application Support/Google/AndroidStudio2024.1",
            "Library/Caches/JetBrains/PyCharm2024.1",
            // Electron's downloads, though VS Code runs on Electron.
            "Library/Caches/electron",
            "Library/Caches/com.microsoft.VSCodeInsiders",
            // Outside the places apps keep what they use.
            "Library/Logs/Google/Chrome",
            ".cache/google-chrome",
        ] {
            assert_eq!(who(rel), None, "{rel}");
        }
    }

    #[test]
    fn a_process_belongs_to_the_app_it_runs_from() {
        let t = crate::testutil::TempDir::new("apps");
        let app = t.0.join("Fake Browser.app");
        let helper = app.join("Contents/Frameworks/Fake Browser Helper.app");
        std::fs::create_dir_all(helper.join("Contents/MacOS")).unwrap();
        std::fs::create_dir_all(app.join("Contents/MacOS")).unwrap();
        let mut d = plist::Dictionary::new();
        d.insert("CFBundleIdentifier".into(), "com.fake.Browser".into());
        d.insert("CFBundleName".into(), "Fake".into());
        plist::Value::Dictionary(d)
            .to_file_xml(app.join("Contents/Info.plist"))
            .unwrap();
        let exes = [
            app.join("Contents/MacOS/Fake Browser"),
            helper.join("Contents/MacOS/Fake Browser Helper"),
            app.join("Contents/MacOS/other"),
            t.0.join("bin/tool"),
        ];
        let apps = apps_of(exes.iter().map(|p| p.as_path()));
        let names: Vec<&str> = apps.iter().map(|a| a.name.as_str()).collect();
        assert_eq!(names, ["Fake Browser", "Fake Browser Helper"]);
        let home = Path::new("/Users/u");
        let at = home.join("Library/Caches/com.fake.Browser");
        assert_eq!(
            owner(&apps, home, &at).map(|a| a.name.as_str()),
            Some("Fake Browser")
        );
        let at = home.join("Library/Application Support/Fake/Cache");
        assert_eq!(
            owner(&apps, home, &at).map(|a| a.name.as_str()),
            Some("Fake Browser")
        );
    }

    use super::*;
    use std::fs;
    use std::process::Command;

    #[test]
    fn matches_the_path_and_everything_inside() {
        let r = Running::from_paths(&[(7, "/x/versions/1.2/bin/tool")]);
        assert_eq!(r.using(Path::new("/x/versions/1.2")).map(|u| u.0), Some(7));
        assert!(r.using(Path::new("/x/versions/1.2/bin/tool")).is_some());
        assert!(r.using(Path::new("/x/versions/1.1")).is_none());
        assert!(r.using(Path::new("/x/versions/1.2/bin/other")).is_none());
        // Component-wise: 1.2 does not contain 1.20.
        let r = Running::from_paths(&[(7, "/x/versions/1.20/tool")]);
        assert!(r.using(Path::new("/x/versions/1.2")).is_none());
    }

    #[test]
    fn sees_a_real_running_process_by_executable_and_argument() {
        let _tmp_d = crate::testutil::TempDir::new("procs");
        let d = _tmp_d.0.clone();
        fs::create_dir_all(d.join("v1")).unwrap();
        fs::create_dir_all(d.join("v2")).unwrap();
        fs::create_dir_all(d.join("v3")).unwrap();
        let d = fs::canonicalize(&d).unwrap();
        let exe = d.join("v1/sleeper");
        fs::copy("/bin/sleep", &exe).unwrap();
        // A copied system binary is killed on launch unless it is re-signed.
        let signed = Command::new("/usr/bin/codesign")
            .args(["--force", "--sign", "-"])
            .arg(&exe)
            .output()
            .unwrap();
        assert!(signed.status.success(), "{signed:?}");
        fs::write(d.join("v2/script.sh"), "sleep 30\n").unwrap();
        let mut a = Command::new(&exe).arg("30").spawn().unwrap();
        let mut b = Command::new("/bin/sh")
            .arg(d.join("v2/script.sh"))
            .spawn()
            .unwrap();
        std::thread::sleep(Duration::from_millis(200));
        let r = Running::snapshot();
        let by_exe = r.using(&d.join("v1")).map(|u| u.0);
        let by_arg = r.using(&d.join("v2")).map(|u| u.0);
        let unused = r.using(&d.join("v3")).is_none();
        let _ = a.kill();
        let _ = b.kill();
        let _ = a.wait();
        let _ = b.wait();
        assert_eq!(by_exe, Some(a.id() as i32));
        assert_eq!(by_arg, Some(b.id() as i32));
        assert!(unused);
    }
}
