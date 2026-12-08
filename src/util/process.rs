use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::OnceLock;
use std::time::Duration;

pub struct CmdOutput {
    pub ok: bool,
    pub code: Option<i32>,
    pub stdout: String,
    pub stderr: String,
}

/// None if it could not start or timed out.
pub fn run(program: &str, args: &[&str], timeout: Duration) -> Option<CmdOutput> {
    let mut cmd = Command::new(program);
    // In home, not whatever folder mop was started from (a repository just cloned): npm, pnpm and
    // others read config files (.npmrc, package.json) from where they run. Not `/` either: pnpm
    // refuses to run there.
    cmd.args(args).current_dir(super::home());
    run_cmd(cmd, timeout)
}

/// The repository must not run anything: a repo's `core.fsmonitor` names a program git starts even
/// for `ls-files`, and a repo unzipped into Downloads could name any. `GIT_*` variables of the
/// user's shell (GIT_DIR, GIT_INDEX_FILE…) would make git answer about another repository.
pub fn git(dir: &Path, args: &[&str]) -> Option<CmdOutput> {
    let program = git_program()?;
    let mut cmd = Command::new(program);
    for (k, _) in std::env::vars_os() {
        if k.to_string_lossy().starts_with("GIT_") {
            cmd.env_remove(k);
        }
    }
    // No untracked cache either, which git would write into the index, and names as they are rather
    // than octal-escaped.
    cmd.args([
        "-c",
        "core.fsmonitor=false",
        "-c",
        "core.untrackedCache=false",
        "-c",
        "core.quotePath=false",
    ])
    .arg("-C")
    .arg(dir)
    .args(args);
    run_cmd(cmd, Duration::from_secs(60))
}

/// `/usr/bin/git` is only a stub until the Command Line Tools are installed, and running the stub
/// opens their installer.
fn git_program() -> Option<&'static Path> {
    static GIT: OnceLock<Option<PathBuf>> = OnceLock::new();
    GIT.get_or_init(|| {
        let paths = std::env::var_os("PATH")?;
        std::env::split_paths(&paths)
            .map(|d| d.join("git"))
            .find(|g| {
                g.is_file()
                    && (g != Path::new("/usr/bin/git")
                        || run("xcode-select", &["-p"], Duration::from_secs(10))
                            .is_some_and(|o| o.ok && Path::new(o.stdout.trim()).is_dir()))
            })
    })
    .as_deref()
}

fn run_cmd(mut cmd: Command, timeout: Duration) -> Option<CmdOutput> {
    let mut child = cmd
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .ok()?;
    // Drain pipes on threads so a chatty child cannot block on a full pipe.
    let mut out = child.stdout.take()?;
    let mut err = child.stderr.take()?;
    let t_out = std::thread::spawn(move || {
        // Bytes, then lossy: one name that is not UTF-8 must not lose the rest.
        let mut v = Vec::new();
        let _ = out.read_to_end(&mut v);
        String::from_utf8_lossy(&v).into_owned()
    });
    let t_err = std::thread::spawn(move || {
        let mut v = Vec::new();
        let _ = err.read_to_end(&mut v);
        String::from_utf8_lossy(&v).into_owned()
    });
    // Waited for on its own thread, so the answer comes the moment the child exits (no polling:
    // many scans run dozens of short commands).
    let pid = child.id();
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let _ = tx.send(child.wait());
    });
    let status = match rx.recv_timeout(timeout) {
        Ok(Ok(st)) => st,
        Ok(Err(_)) => return None,
        Err(_) => {
            // Still running (not yet reaped, so the pid is still its own): the waiting thread reaps
            // it once killed.
            if let Ok(pid) = libc::pid_t::try_from(pid) {
                // SAFETY: kill has no memory preconditions.
                unsafe { libc::kill(pid, libc::SIGKILL) };
            }
            return None;
        }
    };
    Some(CmdOutput {
        ok: status.success(),
        code: status.code(),
        stdout: t_out.join().unwrap_or_default(),
        stderr: t_err.join().unwrap_or_default(),
    })
}

pub fn which(program: &str) -> bool {
    std::env::var_os("PATH")
        .map(|paths| std::env::split_paths(&paths).any(|d| d.join(program).is_file()))
        .unwrap_or(false)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_command_past_its_time_is_stopped() {
        let t = std::time::Instant::now();
        assert!(run("/bin/sleep", &["30"], Duration::from_millis(200)).is_none());
        assert!(t.elapsed() < Duration::from_secs(5));
        let o = run("/bin/echo", &["hi"], Duration::from_secs(10)).unwrap();
        assert!(o.ok && o.stdout == "hi\n");
    }

    #[test]
    fn output_that_is_not_utf8_is_kept() {
        let o = run("/usr/bin/printf", &["a\\377b"], Duration::from_secs(10)).unwrap();
        assert_eq!(o.stdout, "a\u{fffd}b");
    }
}
