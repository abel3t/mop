use crate::guard::{guard, guard_in, holds_precious, real_location};
use crate::model::{Action, Item};
use crate::util::{fmt_size, home, run, tilde};
use std::fs;
use std::io::{ErrorKind, Write};
use std::path::{Path, PathBuf};
use std::time::Duration;

#[derive(Default)]
pub struct Report {
    pub freed: u64,
    pub done: usize,
    pub failures: Vec<Failure>,
}

#[derive(Debug, Clone)]
pub struct Failure {
    pub index: usize,
    pub label: String,
    pub error: String,
}

pub fn execute(items: &[Item], progress: &dyn Fn(usize, usize, &str)) -> Report {
    let running = crate::procs::Running::snapshot();
    let history = if cfg!(test) {
        History::off()
    } else {
        History::open(&log_path())
    };
    execute_with(items, progress, &running, history)
}

struct Run {
    report: Report,
    history: History,
}

fn execute_with(
    items: &[Item],
    progress: &dyn Fn(usize, usize, &str),
    running: &crate::procs::Running,
    history: History,
) -> Report {
    let mut run = Run {
        report: Report::default(),
        history,
    };
    let mut needs_admin: Vec<(usize, &Item)> = Vec::new();
    let total = items.len();
    for (i, item) in items.iter().enumerate() {
        progress(i, total, &item.label);
        match &item.action {
            // What runs is checked again here, not trusted from the scan: a program may have
            // started since. Only for paths the guard allows, so a refused one gets the guard's
            // reason from delete_path. Not knowing what runs fails closed, and an app's own data
            // waits until it is quit, since it rewrites that data while it runs.
            Action::Delete(p) => {
                if guard(p).is_ok() && !running.complete() {
                    let msg = "could not list running programs, so cannot tell if it is in use"
                        .to_string();
                    fail(&mut run, i, item, msg);
                    continue;
                }
                if guard(p).is_ok()
                    && let Some((pid, exe)) = running.using(p)
                {
                    let msg = format!("in use by a running program (pid {pid}: {})", exe.display());
                    fail(&mut run, i, item, msg);
                    continue;
                }
                if guard(p).is_ok()
                    && let Some(app) = running.app_owning(p)
                {
                    fail(
                        &mut run,
                        i,
                        item,
                        format!("{app} is running: quit it first"),
                    );
                    continue;
                }
                match delete_path(p) {
                    Ok(true) => ok(&mut run, item),
                    Ok(false) => {
                        gone(&mut run, item);
                    }
                    Err(e) if admin_may_help(&e, p) => needs_admin.push((i, item)),
                    Err(e) => fail(&mut run, i, item, explain(&e)),
                }
            }
            Action::BrewUninstall { cask, names } => {
                let names = crate::homebrew::still_installed(names);
                if names.is_empty() {
                    gone(&mut run, item);
                    continue;
                }
                let (program, args) = crate::homebrew::uninstall_command(*cask, &names);
                run_for(&mut run, i, item, &program, &args);
            }
            Action::Command { program, args } => run_for(&mut run, i, item, program, args),
        }
    }
    if !needs_admin.is_empty() {
        progress(total, total, "asking for administrator password…");
        let paths: Vec<PathBuf> = needs_admin
            .iter()
            .filter_map(|(_, i)| match &i.action {
                Action::Delete(p) => Some(p.clone()),
                Action::Command { .. } | Action::BrewUninstall { .. } => None,
            })
            .collect();
        if admin_remove(&paths) {
            for (_, item) in needs_admin {
                ok(&mut run, item);
            }
        } else {
            for (i, item) in needs_admin {
                fail(
                    &mut run,
                    i,
                    item,
                    "permission denied (administrator access refused)".into(),
                );
            }
        }
    }
    run.report
}

fn run_for(job: &mut Run, i: usize, item: &Item, program: &str, args: &[String]) {
    let a: Vec<&str> = args.iter().map(String::as_str).collect();
    // Half an hour: an uninstall or a tool's own cleanup may take minutes; the limit is only for
    // one that hangs.
    match run(program, &a, Duration::from_secs(1800)) {
        Some(o) if o.ok => ok(job, item),
        Some(o) => {
            let msg = o
                .stderr
                .lines()
                .chain(o.stdout.lines())
                .last()
                .unwrap_or("failed")
                .to_string();
            fail(job, i, item, msg)
        }
        None => fail(
            job,
            i,
            item,
            format!("could not run {program} (or it timed out)"),
        ),
    }
}

fn ok(run: &mut Run, item: &Item) {
    run.report.freed += item.size;
    run.report.done += 1;
    run.history.record("ok", item, "");
}

/// Gone already (by hand, or inside something deleted just before): not freed twice.
fn gone(run: &mut Run, item: &Item) {
    run.report.done += 1;
    run.history.record("gone", item, "");
}

fn fail(run: &mut Run, idx: usize, item: &Item, err: String) {
    run.history.record("FAIL", item, &err);
    run.report.failures.push(Failure {
        index: idx,
        label: item.label.clone(),
        error: err,
    });
}

/// std reports EPERM and EACCES alike. In home, EPERM is macOS privacy protection (or a locked
/// file), which an administrator password does not lift either: asking for one would only fail
/// again. Outside home it is also a folder only root may change.
fn admin_may_help(e: &std::io::Error, p: &Path) -> bool {
    e.kind() == ErrorKind::PermissionDenied
        && !(e.raw_os_error() == Some(libc::EPERM) && p.starts_with(home()))
}

fn explain(e: &std::io::Error) -> String {
    if e.raw_os_error() == Some(libc::EPERM) {
        "operation not permitted: give your terminal Full Disk Access (System Settings → Privacy & Security)".into()
    } else {
        e.to_string()
    }
}

/// Ok(false): it was already gone (nothing freed).
fn delete_path(p: &Path) -> std::io::Result<bool> {
    delete_path_in(p, home())
}

fn delete_path_in(p: &Path, home: &Path) -> std::io::Result<bool> {
    guard_in(p, home).map_err(std::io::Error::other)?;
    // A symlinked parent (e.g. ~/.npm -> /) would make the deletion land somewhere the guard never
    // saw, and another spelling of a protected name would slip past it: check the real location
    // too.
    let real = match real_location(p) {
        Ok(r) => r,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(false),
        Err(e) => return Err(e),
    };
    if real != p {
        guard_in(&real, home).map_err(|e| {
            std::io::Error::other(format!("{e} (real location {})", real.display()))
        })?;
    }
    let md = match fs::symlink_metadata(&real) {
        Ok(md) => md,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(false),
        Err(e) => return Err(e),
    };
    if md.is_dir() {
        if let Some(why) = holds_precious(&real, home) {
            return Err(std::io::Error::other(why));
        }
        fs::remove_dir_all(&real)?;
    } else {
        fs::remove_file(&real)?;
    }
    Ok(true)
}

fn sh_quote(s: &std::ffi::OsStr) -> String {
    format!("'{}'", s.to_string_lossy().replace('\'', r"'\''"))
}

/// Each path is removed by name from inside its real parent, entered with `cd -P` and confirmed
/// with `pwd -P`: the password dialog may stay open a long time, and a parent swapped for a link
/// meanwhile must not send root elsewhere.
fn admin_command(paths: &[PathBuf], home: &Path) -> Option<String> {
    let steps = paths.iter().map(|p| {
        guard_in(p, home).ok()?;
        let real = real_location(p).ok()?;
        guard_in(&real, home).ok()?;
        if fs::symlink_metadata(&real).is_ok_and(|m| m.is_dir())
            && holds_precious(&real, home).is_some()
        {
            return None;
        }
        let (dir, name) = (
            sh_quote(real.parent()?.as_os_str()),
            sh_quote(real.file_name()?),
        );
        Some(format!(
            "cd -P -- {dir} && [ \"$(pwd -P)\" = {dir} ] && /bin/rm -rf -- ./{name}"
        ))
    });
    let steps: Option<Vec<String>> = steps.collect();
    Some(steps?.join(" && "))
}

fn admin_remove(paths: &[PathBuf]) -> bool {
    // With root, one path failing its checks (its real location unknown, guarded, holding something
    // precious) means none is removed.
    let Some(cmd) = admin_command(paths, home()) else {
        return false;
    };
    let script = format!(
        "do shell script \"{}\" with administrator privileges",
        cmd.replace('\\', "\\\\").replace('"', "\\\"")
    );
    // Ten minutes: the time includes the password dialog waiting for you.
    run(
        "/usr/bin/osascript",
        &["-e", &script],
        Duration::from_secs(600),
    )
    .is_some_and(|o| o.ok)
}

/// Kept with state, not in ~/Library/Logs, which other cleaners empty.
pub fn log_path() -> PathBuf {
    state_dir(std::env::var_os("XDG_STATE_HOME")).join("mop/history.log")
}

fn state_dir(xdg: Option<std::ffi::OsString>) -> PathBuf {
    match xdg.map(PathBuf::from) {
        // The spec ignores relative paths.
        Some(p) if p.is_absolute() => p,
        _ => home().join(".local/state"),
    }
}

/// One older file is kept: at most about twice this on disk.
const LOG_LIMIT: u64 = 1_000_000;

fn rotate(path: &Path, limit: u64) {
    if fs::metadata(path).is_ok_and(|m| m.len() >= limit) {
        let mut old = path.as_os_str().to_owned();
        old.push(".1");
        let _ = fs::rename(path, old);
    }
}

/// Tabs and line breaks in a name are written escaped, so no name can make a line of its own.
pub(crate) struct History(Option<std::io::BufWriter<fs::File>>);

impl History {
    fn off() -> Self {
        History(None)
    }

    fn open(path: &Path) -> Self {
        use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
        if let Some(dir) = path.parent() {
            let _ = fs::DirBuilder::new()
                .recursive(true)
                .mode(0o700)
                .create(dir);
        }
        rotate(path, LOG_LIMIT);
        let file = fs::OpenOptions::new()
            .create(true)
            .append(true)
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW)
            .open(path);
        History(file.ok().map(std::io::BufWriter::new))
    }

    fn record(&mut self, status: &str, item: &Item, err: &str) {
        let Some(out) = &mut self.0 else { return };
        let target = match &item.action {
            Action::Delete(p) => tilde(p),
            a @ (Action::Command { .. } | Action::BrewUninstall { .. }) => a.describe(),
        };
        let _ = writeln!(
            out,
            "{}\t{status}\t{}\t{}\t{}",
            chrono::Local::now().format("%Y-%m-%d %H:%M:%S"),
            fmt_size(item.size),
            crate::util::printable(&target),
            crate::util::printable(err)
        );
        // Each line on disk as soon as its item is done: if mop stops, the log still says what
        // went.
        let _ = out.flush();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::Safety;
    use crate::testutil::TempDir as FakeHome;
    use std::os::unix::fs::symlink;
    use std::sync::Mutex;

    #[test]
    fn another_spelling_of_a_protected_name_is_judged_as_on_disk() {
        let h = FakeHome::new("spelling");
        let key = h.write(".ssh/id_ed25519", "data");
        // APFS opens .ssh for ".ſſh" (long s): the guard must see .ssh.
        let alias = h.0.join(".\u{17f}\u{17f}h");
        assert!(alias.exists(), "APFS should find .ssh by this name");
        assert!(guard_in(&alias, &h.0).is_ok(), "the spelling alone passes");
        assert!(delete_path_in(&alias, &h.0).is_err());
        assert!(delete_path_in(&alias.join("id_ed25519"), &h.0).is_err());
        assert!(key.exists());
    }

    #[test]
    fn a_folder_holding_photos_or_checkouts_is_not_deleted_whole() {
        let h = FakeHome::new("precious");
        h.write(
            "Old/2019/Photos Library.photoslibrary/database/Photos.sqlite",
            "data",
        );
        h.write("work/app/.git/HEAD", "data");
        h.write("work/app/src/main.rs", "data");
        assert!(delete_path_in(&h.0.join("Old"), &h.0).is_err());
        assert!(delete_path_in(&h.0.join("work"), &h.0).is_err());
        assert!(h.0.join("work/app/src/main.rs").exists());
        // A checkout itself may go.
        assert!(delete_path_in(&h.0.join("work/app"), &h.0).unwrap());
    }

    #[test]
    fn the_root_command_removes_by_name_from_the_checked_real_parent() {
        let h = FakeHome::new("admin");
        h.write("real/it's here/file", "data");
        std::os::unix::fs::symlink(h.0.join("real"), h.0.join("link")).unwrap();
        let cmd = admin_command(&[h.0.join("link/it's here")], &h.0).unwrap();
        let dir = sh_quote(h.0.join("real").as_os_str());
        assert_eq!(
            cmd,
            format!(
                "cd -P -- {dir} && [ \"$(pwd -P)\" = {dir} ] && /bin/rm -rf -- ./'it'\\''s here'"
            )
        );
        assert!(admin_command(&[h.0.join(".ssh")], &h.0).is_none());
        // Run it (as yourself: no root needed here) to see the shell agrees.
        let out = std::process::Command::new("/bin/sh")
            .args(["-c", &cmd])
            .status()
            .unwrap();
        assert!(out.success());
        assert!(!h.0.join("real/it's here").exists());
        assert!(h.0.join("real").is_dir() && h.0.join("link").exists());
    }

    #[test]
    fn deletes_files_and_folders() {
        let h = FakeHome::new("rm");
        let f = h.write("Library/Caches/foo/file.bin", "data");
        h.write("Library/Caches/foo/sub/deep.bin", "data");
        let lone = h.write("Library/Caches/lone.log", "data");
        delete_path_in(&lone, &h.0).unwrap();
        assert!(!lone.exists());
        delete_path_in(f.parent().unwrap(), &h.0).unwrap();
        assert!(!f.parent().unwrap().exists());
        assert!(h.0.join("Library/Caches").is_dir(), "the parent stays");
    }

    #[test]
    fn missing_path_is_not_an_error() {
        let h = FakeHome::new("missing");
        assert!(delete_path_in(&h.0.join("Library/Caches/nope"), &h.0).is_ok());
        assert!(delete_path_in(&h.0.join("Library/Caches/no/such/parent"), &h.0).is_ok());
    }

    #[test]
    fn refused_paths_are_left_alone() {
        let h = FakeHome::new("refused");
        let doc = h.write("Documents/keep.txt", "data");
        assert!(delete_path_in(doc.parent().unwrap(), &h.0).is_err());
        assert!(delete_path_in(&h.0.join("documents"), &h.0).is_err());
        assert!(delete_path_in(&h.0, &h.0).is_err());
        assert!(doc.exists());
    }

    #[test]
    fn removes_a_symlink_not_its_target() {
        let h = FakeHome::new("link");
        let target = h.write("Documents/precious/file.txt", "data");
        let link = h.0.join("Library/Caches/link");
        fs::create_dir_all(link.parent().unwrap()).unwrap();
        symlink(target.parent().unwrap(), &link).unwrap();
        delete_path_in(&link, &h.0).unwrap();
        assert!(fs::symlink_metadata(&link).is_err(), "the link is gone");
        assert!(target.exists(), "the target is untouched");
    }

    #[test]
    fn refuses_to_reach_through_a_symlinked_parent() {
        let h = FakeHome::new("escape");
        let keep = h.write("Library/Preferences/keep.plist", "data");
        // ~/.npm -> ~/Library: "~/.npm/Preferences" looks harmless, but it is the protected
        // ~/Library/Preferences.
        symlink(h.0.join("Library"), h.0.join(".npm")).unwrap();
        let sneaky = h.0.join(".npm/Preferences");
        assert!(
            guard_in(&sneaky, &h.0).is_ok(),
            "the literal path looks fine"
        );
        let err = delete_path_in(&sneaky, &h.0).unwrap_err();
        assert!(err.to_string().contains("real location"), "{err}");
        assert!(keep.exists());

        // ~/.cache -> a folder outside home and outside every allowed location.
        let outside =
            h.0.parent()
                .unwrap()
                .join(format!("mop-test-outside-{}", std::process::id()));
        fs::create_dir_all(&outside).unwrap();
        fs::write(outside.join("x"), b"x").unwrap();
        symlink(&outside, h.0.join(".cache")).unwrap();
        assert!(delete_path_in(&h.0.join(".cache/x"), &h.0).is_err());
        assert!(outside.join("x").exists());
        fs::remove_dir_all(outside).unwrap();
    }

    fn item(action: Action) -> Item {
        Item {
            label: action.describe(),
            measured: None,
            size: 10,
            modified: None,
            detail: String::new(),
            action,
            safety: Safety::Safe,
        }
    }

    fn cmd(program: &str) -> Action {
        Action::Command {
            program: program.into(),
            args: vec![],
        }
    }

    #[test]
    fn execute_reports_each_item_and_never_touches_refused_paths() {
        let seen = Mutex::new(Vec::new());
        let items = vec![
            item(Action::Delete("/".into())),
            item(Action::Delete(home().join("Documents"))),
            item(Action::Delete("relative/path".into())),
            item(Action::Delete(home().join(format!(
                "Library/Caches/mop-test-missing-{}",
                std::process::id()
            )))),
            item(cmd("/usr/bin/true")),
            item(cmd("/usr/bin/false")),
            item(cmd("/no/such/program")),
        ];
        let docs_before = home().join("Documents").is_dir();
        let r = execute(&items, &|i, n, l| {
            seen.lock().unwrap().push((i, n, l.to_string()))
        });
        assert_eq!(r.done, 2);
        // The missing cache was already gone: done, but nothing freed.
        assert_eq!(r.freed, 10);
        let failed: Vec<usize> = r.failures.iter().map(|f| f.index).collect();
        assert_eq!(failed, vec![0, 1, 2, 5, 6]);
        assert!(
            r.failures[0].error.contains("home"),
            "{}",
            r.failures[0].error
        );
        assert!(
            r.failures[1].error.contains("protected"),
            "{}",
            r.failures[1].error
        );
        assert!(r.failures[4].error.contains("could not run"));
        let seen = seen.into_inner().unwrap();
        assert_eq!(seen.len(), items.len());
        assert!(
            seen.iter()
                .enumerate()
                .all(|(k, (i, n, _))| *i == k && *n == 7)
        );
        assert_eq!(home().join("Documents").is_dir(), docs_before);
    }

    #[test]
    fn execute_refuses_paths_a_running_program_uses() {
        let running = crate::procs::Running::from_paths(&[(
            42,
            "/Applications/Fake.app/Contents/MacOS/Fake",
        )]);
        let items = vec![
            item(Action::Delete("/Applications/Fake.app".into())),
            item(Action::Delete("/Applications/Fake.app/Contents".into())),
        ];
        let r = execute_with(&items, &|_, _, _| {}, &running, History::off());
        assert_eq!(r.done, 0);
        assert_eq!(r.failures.len(), 2);
        assert!(
            r.failures[0].error.contains("pid 42"),
            "{}",
            r.failures[0].error
        );
    }

    #[test]
    fn nothing_is_deleted_while_running_programs_are_unknown() {
        // A path the guard allows (it is refused before anything else otherwise); it does not
        // exist, so nothing real is at stake.
        let items = vec![item(Action::Delete(
            "/Applications/Mop Test Missing.app".into(),
        ))];
        let r = execute_with(
            &items,
            &|_, _, _| {},
            &crate::procs::Running::unknown(),
            History::off(),
        );
        assert_eq!(r.done, 0);
        assert!(
            r.failures[0].error.contains("running programs"),
            "{}",
            r.failures[0].error
        );
    }

    #[test]
    fn an_apps_cache_waits_until_the_app_is_quit() {
        // Missing, so nothing real is at stake if the check were gone.
        let p = crate::util::home().join("Library/Caches/com.moptest.Missing");
        assert!(!p.exists());
        let items = vec![item(Action::Delete(p))];
        let running = crate::procs::Running::from_apps(vec![crate::procs::App::new(
            "Mop Test",
            "com.moptest.Missing",
            &[],
        )]);
        let r = execute_with(&items, &|_, _, _| {}, &running, History::off());
        assert_eq!((r.done, r.failures.len()), (0, 1));
        assert_eq!(r.failures[0].error, "Mop Test is running: quit it first");
    }

    #[test]
    fn privacy_refusals_in_home_are_explained_not_sent_to_the_password_dialog() {
        let in_home = home().join("Library/Mail/x");
        let eperm = std::io::Error::from_raw_os_error(libc::EPERM);
        let eacces = std::io::Error::from_raw_os_error(libc::EACCES);
        assert!(!admin_may_help(&eperm, &in_home));
        assert!(explain(&eperm).contains("Full Disk Access"));
        assert!(admin_may_help(&eacces, &in_home));
        assert!(admin_may_help(&eperm, Path::new("/Library/Caches/x")));
    }

    #[test]
    fn admin_fallback_refuses_guarded_paths_before_asking() {
        // Must return before osascript ever shows a password dialog.
        assert!(!admin_remove(&[
            PathBuf::from("/Applications/Foo.app"),
            PathBuf::from("/")
        ]));
        assert!(!admin_remove(&[PathBuf::from("/System")]));
    }

    #[test]
    fn history_lives_in_the_state_folder() {
        assert_eq!(super::state_dir(None), home().join(".local/state"));
        assert_eq!(
            super::state_dir(Some("/tmp/st".into())),
            PathBuf::from("/tmp/st")
        );
        assert_eq!(
            super::state_dir(Some("relative".into())),
            home().join(".local/state")
        );
        assert!(super::log_path().ends_with("mop/history.log"));
    }

    #[test]
    fn history_is_private_one_line_per_item_and_never_through_a_link() {
        use std::os::unix::fs::PermissionsExt;
        let h = FakeHome::new("history");
        let log = h.0.join("state/mop/history.log");
        let mut hist = History::open(&log);
        let mut it = item(Action::Delete(PathBuf::from(
            "/Users/you/evil\n2026-01-01\tok\tname",
        )));
        it.size = 0;
        hist.record("ok", &it, "");
        drop(hist);
        let text = fs::read_to_string(&log).unwrap();
        assert_eq!(text.lines().count(), 1, "{text}");
        assert!(text.contains("evil\\n2026"), "{text}");
        let mode = |p: &Path| fs::metadata(p).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(&log), 0o600);
        assert_eq!(mode(log.parent().unwrap()), 0o700);
        // A link put in its place is not followed.
        let elsewhere = h.write("elsewhere", "");
        fs::remove_file(&log).unwrap();
        symlink(&elsewhere, &log).unwrap();
        History::open(&log).record("ok", &it, "");
        assert_eq!(fs::read_to_string(&elsewhere).unwrap(), "");
    }

    #[test]
    fn history_rotates_past_the_limit_keeping_one_old_file() {
        let h = FakeHome::new("rotate");
        let log = h.0.join("history.log");
        fs::write(&log, "a\n").unwrap();
        super::rotate(&log, 10);
        assert!(log.exists(), "under the limit: untouched");
        fs::write(&log, "0123456789").unwrap();
        fs::write(h.0.join("history.log.1"), "older").unwrap();
        super::rotate(&log, 10);
        assert!(!log.exists());
        assert_eq!(
            fs::read_to_string(h.0.join("history.log.1")).unwrap(),
            "0123456789"
        );
        super::rotate(&log, 10); // nothing to rotate: no error
    }
}
