use super::RECENT_DAYS;
use crate::scan::glob_paths;
use crate::util::{age_days, fmt_age, home, run, tilde};
use std::collections::HashMap;
use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

pub(super) fn env_dir(var: &str) -> Option<PathBuf> {
    std::env::var(var)
        .ok()
        .filter(|v| !v.is_empty())
        .map(|v| crate::util::expand_tilde(&v))
}

pub struct Usage {
    /// Command name -> last run (unix seconds; 0 = in history without a date).
    pub(super) runs: HashMap<String, u64>,
    /// Oldest dated history entry.
    pub(super) since: Option<u64>,
    /// Lines of history that carry no dates at all (stock zsh and bash).
    pub(super) undated: usize,
    /// With none, "never run" would be a guess, not a finding.
    pub(super) histories: usize,
    pub(super) agent_cfgs: Vec<(String, String)>,
    /// (file, text) of shell startup files, git, ssh and tmux configs, and the crontab: a command
    /// used as a word there runs.
    pub(super) shell_rc: Vec<(String, String)>,
    pub(super) home: PathBuf,
}

pub(super) struct Verdict {
    pub(super) last: Option<SystemTime>,
    /// Run recently, used by a config, or the history cannot tell.
    pub(super) maybe_used: bool,
    pub(super) text: String,
}

/// A shell history past this is read only this far (zsh's default keeps a few MB): a history
/// pointing at /dev/zero must not fill memory.
pub(super) const HISTORY_LIMIT: u64 = 256 << 20;
pub(super) const CONFIG_LIMIT: u64 = 16 << 20;

impl Usage {
    /// What your histories and configs say, read once: every tools rule asks, and they are the same
    /// for all of them.
    pub(super) fn get() -> &'static Self {
        static USAGE: std::sync::OnceLock<Usage> = std::sync::OnceLock::new();
        USAGE.get_or_init(Usage::load)
    }

    fn load() -> Self {
        let h = home();
        let mut runs = HashMap::new();
        let mut since = None;
        let mut undated = 0;
        let mut read_any = 0;
        // zsh reads its files from ZDOTDIR when set; HISTFILE moves the history.
        let zdot = env_dir("ZDOTDIR").unwrap_or_else(|| h.to_path_buf());
        let mut histories = vec![
            zdot.join(".zsh_history"),
            h.join(".bash_history"),
            h.join(".local/share/fish/fish_history"),
        ];
        histories.extend(env_dir("HISTFILE"));
        histories.sort();
        histories.dedup();
        for f in histories {
            let f = f.to_string_lossy().into_owned();
            if let Some(b) = crate::util::read_capped(Path::new(&f), HISTORY_LIMIT) {
                read_any += 1;
                let mut text = String::from_utf8_lossy(&b).into_owned();
                if f.ends_with("fish_history") {
                    text = fish_to_zsh(&text);
                }
                let s = parse_history(&text, &mut runs);
                if s.is_none() {
                    undated += text.lines().count();
                }
                since = match (since, s) {
                    (Some(a), Some(b)) => Some(u64::min(a, b)),
                    (a, b) => a.or(b),
                };
            }
        }
        let read = |files: Vec<PathBuf>| -> Vec<(String, String)> {
            files
                .into_iter()
                .filter_map(|p| {
                    let b = crate::util::read_capped(&p, CONFIG_LIMIT)?;
                    Some((tilde(&p), String::from_utf8_lossy(&b).into_owned()))
                })
                .collect()
        };
        // Agents', editors' and services' configs: a command named there runs.
        let mut agent = glob_paths(
            &[
                "~/.claude.json",
                "${CLAUDE_CONFIG_DIR:-~/.claude}/settings.json",
                "${CODEX_HOME:-~/.codex}/config.toml",
                "~/.gemini/settings.json",
                "~/.cursor/mcp.json",
                "~/.config/opencode/opencode.json",
                "~/Library/Application Support/Claude/claude_desktop_config.json",
                "~/Library/Application Support/{Code,Code - Insiders,Cursor,Windsurf,VSCodium,Kiro,Trae,Antigravity,Positron}/User/{settings,mcp}.json",
                "~/.codeium/windsurf/mcp_config.json",
                "~/.config/zed/settings.json",
                "~/.continue/config.{json,yaml}",
                "~/.kiro/settings/mcp.json",
                "~/Library/LaunchAgents/*.plist",
                "/Library/LaunchAgents/*.plist",
                "/Library/LaunchDaemons/*.plist",
            ]
            .map(String::from),
        );
        agent.sort();
        agent.dedup();
        // Startup and tool configs where a command is used as a word: shells, git (a pager or diff
        // tool), ssh (ProxyCommand), tmux.
        let mut rc: Vec<PathBuf> = [".zshrc", ".zprofile", ".zshenv", ".zlogin"]
            .iter()
            .map(|f| zdot.join(f))
            .collect();
        rc.extend(glob_paths(
            &[
                "~/.bashrc",
                "~/.bash_profile",
                "~/.profile",
                "~/.config/fish/config.fish",
                "~/.config/fish/conf.d/*.fish",
                "~/.gitconfig",
                "${XDG_CONFIG_HOME:-~/.config}/git/config",
                "~/.ssh/config",
                "~/.tmux.conf",
                "${XDG_CONFIG_HOME:-~/.config}/tmux/tmux.conf",
            ]
            .map(String::from),
        ));
        rc.sort();
        rc.dedup();
        let mut shell_rc = read(rc);
        if let Some(o) = run("crontab", &["-l"], Duration::from_secs(5)).filter(|o| o.ok) {
            shell_rc.push(("crontab".into(), o.stdout));
        }
        Usage {
            runs,
            since,
            undated,
            histories: read_any,
            agent_cfgs: read(agent),
            shell_rc,
            home: h.to_path_buf(),
        }
    }

    /// `rc`: also look for the names in shell startup files.
    pub(super) fn judge(&self, names: &[String], rc: bool) -> Verdict {
        let mut parts = Vec::new();
        let mut maybe_used = false;
        let last = names.iter().filter_map(|n| self.runs.get(n)).max().copied();
        match last {
            // When is unknown, so it may well be in use.
            Some(0) => {
                maybe_used = true;
                parts.push("in your shell history (no date, so maybe in use)".to_string())
            }
            Some(t) => {
                let st = UNIX_EPOCH + Duration::from_secs(t);
                maybe_used |= age_days(st) < RECENT_DAYS;
                parts.push(format!("last run from your shell {}", fmt_age(Some(st))));
            }
            // Nothing to go by (another shell, or history turned off): say so, and judge it as
            // maybe in use.
            None if self.histories == 0 => {
                maybe_used = true;
                parts.push("no shell history found to tell whether it is used".into());
            }
            None => parts.push(match (self.since, self.undated) {
                (Some(s), _) => format!(
                    "never run from your shell (history covers {} days)",
                    age_days(UNIX_EPOCH + Duration::from_secs(s))
                ),
                (None, n) if n > 0 => {
                    format!("not in your last {n} shell commands (history has no dates)")
                }
                (None, _) => "never run from your shell".into(),
            }),
        }
        let in_cfg = |cfgs: &[(String, String)], hit: &dyn Fn(&str, &str) -> bool| {
            names
                .iter()
                .find_map(|n| cfgs.iter().find(|(_, t)| hit(t, n)).map(|(f, _)| f.clone()))
        };
        if let Some(f) = in_cfg(&self.agent_cfgs, &mentions) {
            maybe_used = true;
            parts.push(format!("set up in {f}"));
        }
        if rc && let Some(f) = in_cfg(&self.shell_rc, &rc_uses) {
            maybe_used = true;
            parts.push(format!("used by {f}"));
        }
        Verdict {
            last: last
                .filter(|t| *t > 0)
                .map(|t| UNIX_EPOCH + Duration::from_secs(t)),
            maybe_used,
            text: parts.join(" · "),
        }
    }

    pub(super) fn rc_mentioning(&self, p: &Path) -> Option<String> {
        let full = p.to_string_lossy().to_string();
        let short = tilde(p).replacen('~', "$HOME", 1);
        self.shell_rc
            .iter()
            .find(|(_, t)| t.contains(&full) || t.contains(&short))
            .map(|(f, _)| f.clone())
    }
}

/// zsh extended history lines look like `: 1772631350:0;cmd args`; lines without that prefix
/// continue the previous command (or are bash history).
pub(super) fn parse_history(text: &str, runs: &mut HashMap<String, u64>) -> Option<u64> {
    let mut ts = 0u64;
    let mut oldest: Option<u64> = None;
    for line in text.lines() {
        // bash with HISTTIMEFORMAT writes `#1772631350` before each command.
        if let Some(t) = line.strip_prefix('#').and_then(|d| d.parse::<u64>().ok()) {
            ts = t;
            oldest = Some(oldest.map_or(ts, |o| o.min(ts)));
            continue;
        }
        let cmd = match line.strip_prefix(": ").and_then(|r| r.split_once(';')) {
            Some((meta, cmd)) => {
                ts = meta
                    .split(':')
                    .next()
                    .and_then(|s| s.trim().parse().ok())
                    .unwrap_or(ts);
                if ts > 0 {
                    oldest = Some(oldest.map_or(ts, |o| o.min(ts)));
                }
                cmd
            }
            None => line,
        };
        for seg in cmd.split([';', '|', '&', '(', ')', '`', '{', '}']) {
            let mut words = seg.split_whitespace().map(|w| w.trim_matches(['"', '\'']));
            let mut w = words.next();
            let mut launchers = Vec::new();
            while let Some(x) = w {
                // `uvx ruff` ran ruff, and uv's own uvx.
                if matches!(x, "npx" | "bunx" | "pnpx" | "uvx") {
                    launchers.push(x.to_string());
                }
                // Words that only lead into the command: `sudo`, `FOO=1`, options, a launcher,
                // `then`.
                let prefix = matches!(
                    x,
                    "sudo"
                        | "exec"
                        | "time"
                        | "nohup"
                        | "env"
                        | "command"
                        | "npx"
                        | "bunx"
                        | "pnpx"
                        | "uvx"
                        | "then"
                        | "do"
                        | "!"
                ) || x.starts_with('-')
                    || (x.contains('=') && !x.starts_with('='));
                if !prefix {
                    break;
                }
                w = words.next();
            }
            let Some(x) = w else { continue };
            let name = x.rsplit('/').next().unwrap_or(x);
            // `npx pkg@1.2` ran pkg.
            let name = name.split('@').next().unwrap_or(name);
            if name.is_empty()
                || !name
                    .chars()
                    .all(|c| c.is_alphanumeric() || "-_.+".contains(c))
            {
                continue;
            }
            let mut record = |n: String| {
                let e = runs.entry(n).or_insert(ts);
                *e = (*e).max(ts);
            };
            for l in launchers {
                record(l);
            }
            // `cargo llvm-cov` runs the cargo-llvm-cov binary; git and gh run their extensions the
            // same way.
            if (name == "cargo" || name == "git" || name == "gh")
                && let Some(sub) = words.next()
                && !sub.starts_with('-')
            {
                record(format!("{name}-{sub}"));
            }
            record(name.to_string());
        }
    }
    oldest
}

/// fish keeps `- cmd: ls -la` followed by `  when: 1772631350`: rewrite it as zsh extended history.
pub(super) fn fish_to_zsh(text: &str) -> String {
    let mut out = String::new();
    let mut cmd: Option<&str> = None;
    for line in text.lines() {
        if let Some(c) = line.strip_prefix("- cmd: ") {
            if let Some(prev) = cmd.replace(c) {
                let _ = writeln!(out, ": 0:0;{prev}");
            }
        } else if let Some(t) = line.trim_start().strip_prefix("when: ")
            && let Some(c) = cmd.take()
        {
            let _ = writeln!(out, ": {}:0;{c}", t.trim());
        }
    }
    if let Some(c) = cmd {
        let _ = writeln!(out, ": 0:0;{c}");
    }
    out
}

/// `name` appears as a whole value in a config: `"gitnexus"`, `"gitnexus@latest"`,
/// `".../bin/gitnexus"`, `<string>/opt/homebrew/bin/ollama</string>`.
pub(super) fn mentions(text: &str, name: &str) -> bool {
    if name.len() < 2 {
        return false;
    }
    text.match_indices(name).any(|(i, _)| {
        let before = text[..i].chars().next_back();
        let after = text[i + name.len()..].chars().next();
        // `".../bin/zig"` is the program; `"~/open-sources/zig"` is a folder.
        let start = matches!(before, Some('"' | '\'' | '>' | ' ')) || text[..i].ends_with("bin/");
        start && matches!(after, Some('"' | '\'' | '<' | '@'))
    })
}

/// `name` is used as a word on an uncommented line of a shell startup file (`eval "$(fnm env)"`,
/// `export PATH=/opt/homebrew/opt/libpq/bin:$PATH`).
pub(super) fn rc_uses(text: &str, name: &str) -> bool {
    let word = |c: Option<char>| c.is_some_and(|c| c.is_alphanumeric() || "_-.".contains(c));
    text.lines()
        .filter(|l| !l.trim_start().starts_with('#'))
        .any(|l| {
            l.match_indices(name).any(|(i, _)| {
                !word(l[..i].chars().next_back()) && !word(l[i + name.len()..].chars().next())
            })
        })
}
