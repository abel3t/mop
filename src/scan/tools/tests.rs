use super::gem::wrapped_gem;
use super::go::parse_version_m;
use super::manual::{bin_dir, tool_dirs};
use super::node::{node_label, npm, read_pkg};
use super::usage::{Usage, fish_to_zsh, mentions, parse_history, rc_uses};
use super::*;
use crate::testutil::TempDir as Tmp;
use std::collections::HashMap;
use std::time::{SystemTime, UNIX_EPOCH};

fn usage(history: &str) -> Usage {
    let mut runs = HashMap::new();
    let since = parse_history(history, &mut runs);
    Usage {
        runs,
        since,
        undated: 0,
        histories: 1,
        agent_cfgs: Vec::new(),
        shell_rc: Vec::new(),
        home: PathBuf::from("/nonexistent"),
    }
}

fn names(v: &[&str]) -> Vec<String> {
    v.iter().map(|s| s.to_string()).collect()
}

#[test]
fn history_records_the_command_word_of_every_segment() {
    let mut runs = HashMap::new();
    let since = parse_history(
        ": 100:0;cd x && gitnexus analyze | tee log\n\
         : 300:0;sudo FOO=1 /opt/homebrew/bin/ollama serve\n\
         : 200:0;npx -y agent-browser@latest open\n\
         : 400:0;cargo llvm-cov --html; git status\n\
         : 500:0;echo one \\\n\
         lightpanda fetch\n\
         plain-bash-line\n",
        &mut runs,
    );
    assert_eq!(since, Some(100));
    assert_eq!(runs["gitnexus"], 100);
    assert_eq!(runs["tee"], 100);
    assert_eq!(runs["ollama"], 300);
    assert!(!runs.contains_key("sudo") && !runs.contains_key("FOO=1"));
    assert_eq!(runs["agent-browser"], 200);
    assert_eq!(runs["npx"], 200, "the launcher ran too");
    assert_eq!(runs["cargo-llvm-cov"], 400);
    assert_eq!(runs["git-status"], 400);
    // A continuation line keeps the date of the line it continues.
    assert_eq!(runs["lightpanda"], 500);
    assert_eq!(runs["plain-bash-line"], 500);
}

#[test]
fn bash_timestamps_and_fish_history_are_dated() {
    let mut runs = HashMap::new();
    let since = parse_history("#700\nhtop\n#800\nuvx ruff check\n", &mut runs);
    assert_eq!(since, Some(700));
    assert_eq!(runs["htop"], 700);
    assert_eq!((runs["ruff"], runs["uvx"]), (800, 800));
    let fish = "- cmd: zig build\n  when: 900\n  paths:\n    - x\n- cmd: btop\n  when: 950\n";
    let mut runs = HashMap::new();
    assert_eq!(parse_history(&fish_to_zsh(fish), &mut runs), Some(900));
    assert_eq!((runs["zig"], runs["btop"]), (900, 950));
}

#[test]
fn with_no_history_read_never_run_is_not_claimed() {
    let mut u = usage("");
    u.histories = 0;
    let v = u.judge(&names(&["htop"]), false);
    assert!(v.maybe_used, "unknown counts as maybe in use");
    assert!(v.text.contains("no shell history found"), "{}", v.text);
    assert!(!v.text.contains("never run"), "{}", v.text);
}

#[test]
fn an_undated_history_entry_counts_as_maybe_in_use() {
    let mut u = usage("nvim notes.md\n");
    u.undated = 1;
    let v = u.judge(&names(&["nvim"]), false);
    assert!(v.maybe_used, "{}", v.text);
    let v = u.judge(&names(&["htop"]), false);
    assert!(!v.maybe_used);
    assert!(
        v.text.contains("not in your last 1 shell commands"),
        "{}",
        v.text
    );
}

#[test]
fn the_latest_run_wins() {
    let u = usage(": 100:0;amp\n: 900:0;amp x\n: 500:0;amp\n");
    assert_eq!(u.runs["amp"], 900);
}

#[test]
fn config_mentions_need_a_whole_value() {
    let j = r#"{"mcpServers":{"g":{"command":"gitnexus","args":["mcp"]},
        "b":{"command":"npx","args":["-y","agent-browser@latest"]}},
        "tip":"native rendering is fast"}"#;
    assert!(mentions(j, "gitnexus"));
    assert!(mentions(j, "agent-browser"));
    assert!(!mentions(j, "native"), "prose must not count");
    assert!(!mentions(j, "git"));
    assert!(mentions(
        "<string>/opt/homebrew/bin/ollama</string>",
        "ollama"
    ));
    assert!(!mentions(r#""pi""#, "p"), "one letter is too vague");
    assert!(mentions(r#""command":"/Users/x/.local/bin/zig""#, "zig"));
    assert!(
        !mentions(r#""/Users/x/open-sources/zig": {}"#, "zig"),
        "a project folder named like the tool"
    );
}

#[test]
fn shell_config_use_needs_a_word_on_a_live_line() {
    let rc = "# fnm was here\neval \"$(fnm env --use-on-cd)\"\nexport PATH=\"/opt/homebrew/opt/libpq/bin:$PATH\"\nalias rg=ripgrep-all\n";
    assert!(rc_uses(rc, "fnm"));
    assert!(rc_uses(rc, "libpq"));
    assert!(!rc_uses(rc, "ripgrep"), "part of a longer word");
    assert!(!rc_uses("# ollama serve\n", "ollama"), "commented out");
}

#[test]
fn verdict_flags_recent_and_configured_tools() {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs();
    let mut u = usage(&format!(
        ": {}:0;old\n: {}:0;fresh\n",
        now - 200 * 86_400,
        now - 86_400
    ));
    let v = u.judge(&names(&["old"]), true);
    assert!(!v.maybe_used);
    assert!(
        v.text.contains("last run from your shell 6mo ago"),
        "{}",
        v.text
    );
    assert!(u.judge(&names(&["fresh"]), true).maybe_used);
    let v = u.judge(&names(&["never"]), true);
    assert!(!v.maybe_used && v.last.is_none());
    assert!(
        v.text
            .starts_with("never run from your shell (history covers 200 days)")
    );

    u.agent_cfgs = vec![("~/.claude.json".into(), r#""command":"old""#.into())];
    let v = u.judge(&names(&["old"]), true);
    assert!(v.maybe_used && v.text.contains("set up in ~/.claude.json"));

    u.agent_cfgs.clear();
    u.shell_rc = vec![("~/.zshrc".into(), "eval \"$(old init)\"".into())];
    assert!(u.judge(&names(&["old"]), true).maybe_used);
    assert!(
        !u.judge(&names(&["old"]), false).maybe_used,
        "rc not consulted"
    );
}

#[test]
fn node_installs_are_named_by_version_or_place() {
    assert_eq!(
        node_label(Path::new("/u/.nvm/versions/node/v20.11.1")),
        "Node 20"
    );
    assert_eq!(
        node_label(Path::new("/u/.local/share/mise/installs/node/22.3.0")),
        "Node 22"
    );
    assert_eq!(
        node_label(Path::new(
            "/u/.local/share/fnm/node-versions/v18.0.0/installation"
        )),
        "Node 18"
    );
    assert_eq!(
        node_label(Path::new("/opt/homebrew")),
        "Node in /opt/homebrew"
    );
}

#[test]
fn folders_inside_a_checkout_are_not_hand_installs() {
    let t = Tmp::new("checkout");
    let h = &t.0;
    t.exe("work/mono/tools/bin/gen");
    fs::create_dir_all(h.join("work/mono/.git")).unwrap();
    t.exe("bin/dotscripts/run");
    fs::create_dir_all(h.join("bin/dotscripts/.git")).unwrap();
    let dirs = vec![(h.join("work/mono/tools/bin"), true)];
    assert!(tool_dirs(h, &dirs, &usage("")).is_empty());
    assert!(bin_dir(h, &h.join("bin"), &usage("")).is_empty());
}

#[test]
fn npm_globals_use_their_own_node_and_skip_npm_itself() {
    let t = Tmp::new("npm");
    let inst = t.0.join("node-versions/v22.22.0/installation");
    let lib = "node-versions/v22.22.0/installation/lib/node_modules";
    t.exe("node-versions/v22.22.0/installation/bin/node");
    t.write(&format!("{lib}/npm/bin/npm-cli.js"), "");
    t.write(
        &format!("{lib}/npm/package.json"),
        r#"{"version":"10.0.0"}"#,
    );
    t.write(
        &format!("{lib}/gitnexus/package.json"),
        r#"{"version":"1.5.3","bin":{"gitnexus":"x.js","gnx":"y.js"}}"#,
    );
    t.write(
        &format!("{lib}/@earendil-works/pi-coding-agent/package.json"),
        r#"{"version":"0.84.1","bin":{"pi":"cli.js"}}"#,
    );
    fs::create_dir_all(inst.join("lib/node_modules/tree-sitter-dart")).unwrap();

    let cs = npm(&inst, &usage(""));
    let labels: Vec<&str> = cs.iter().map(|c| c.label.as_str()).collect();
    assert_eq!(
        labels,
        [
            "@earendil-works/pi-coding-agent 0.84.1 (Node 22)",
            "gitnexus 1.5.3 (Node 22)",
            "tree-sitter-dart (broken, Node 22)",
        ]
    );
    match &cs[1].action {
        Some(Action::Command { program, args }) => {
            assert_eq!(Path::new(program), inst.join("bin/node"));
            assert!(args[0].ends_with("npm/bin/npm-cli.js"));
            assert_eq!(&args[1..], ["uninstall", "-g", "gitnexus"]);
        }
        a => panic!("{a:?}"),
    }
    assert_eq!(cs[2].action, None, "a broken package is deleted directly");
    assert_eq!(cs[2].safety, Some(Safety::Safe));
    assert_eq!(cs[1].safety, Some(Safety::Caution));
}

#[test]
fn npm_commands_come_from_bin_and_the_package_name() {
    let t = Tmp::new("pkg");
    t.write("a/package.json", r#"{"version":"1","bin":"cli.js"}"#);
    t.write(
        "b/package.json",
        r#"{"version":"2","bin":{"x":"1","y":"2"}}"#,
    );
    let a = read_pkg(&t.0.join("a"), "@scope/tool").unwrap();
    assert_eq!(a.bins, ["tool"]);
    let mut b = read_pkg(&t.0.join("b"), "b").unwrap().bins;
    b.sort();
    assert_eq!(b, ["b", "x", "y"]);
    assert!(read_pkg(&t.0.join("missing"), "m").is_none());
}

#[test]
fn hand_installs_in_a_bin_folder() {
    let t = Tmp::new("bin");
    let h = &t.0;
    let bin = h.join(".local/bin");
    t.exe(".local/bin/lightpanda");
    t.write(".local/bin/notes.txt", "not a program");
    fs::create_dir_all(bin.join("muse-bin-1.4")).unwrap();
    t.exe(".amp/bin/amp");
    std::os::unix::fs::symlink(h.join(".amp/bin/amp"), bin.join("amp")).unwrap();
    std::os::unix::fs::symlink(h.join("gone/zed"), bin.join("zed")).unwrap();
    // Not built yet (after cargo clean): the project is still there.
    t.write("Projects/tool/Cargo.toml", "");
    std::os::unix::fs::symlink(h.join("Projects/tool/target/debug/tool"), bin.join("tool"))
        .unwrap();
    // Managed elsewhere: Claude Code's versions, a project build.
    t.exe(".local/share/claude/versions/2.1/claude");
    std::os::unix::fs::symlink(
        h.join(".local/share/claude/versions/2.1/claude"),
        bin.join("claude"),
    )
    .unwrap();
    t.exe("Projects/aih/target/debug/aih");
    std::os::unix::fs::symlink(h.join("Projects/aih/target/debug/aih"), bin.join("aih")).unwrap();
    fs::create_dir_all(h.join(".lightpanda")).unwrap();

    let mut u = usage(": 100:0;muse\n");
    u.home = h.clone();
    let cs = bin_dir(h, &bin, &u);
    let got: Vec<(String, PathBuf)> = cs
        .iter()
        .map(|c| (c.label.clone(), c.path.clone()))
        .collect();
    let want: Vec<(String, PathBuf)> = vec![
        ("amp".into(), bin.join("amp")),
        (
            format!("amp — its folder {}", tilde(&h.join(".amp"))),
            h.join(".amp"),
        ),
        ("lightpanda".into(), bin.join("lightpanda")),
        (
            format!("lightpanda — data {}", tilde(&h.join(".lightpanda"))),
            h.join(".lightpanda"),
        ),
        ("muse-bin-1.4 (folder)".into(), bin.join("muse-bin-1.4")),
        ("zed (broken link)".into(), bin.join("zed")),
    ];
    assert_eq!(got, want);
    assert!(
        cs.iter().all(|c| c.action.is_none()),
        "hand installs are deleted"
    );
    let zed = cs.iter().find(|c| c.label.starts_with("zed")).unwrap();
    assert_eq!(zed.safety, Some(Safety::Safe));
    let muse = cs.iter().find(|c| c.label.starts_with("muse")).unwrap();
    assert!(muse.detail.contains("payload of `muse`"));
    assert!(muse.modified.is_some(), "dated by the run of `muse`");
}

#[test]
fn a_program_folder_holding_data_offers_the_install_alone() {
    let t = Tmp::new("codexlike");
    let h = &t.0;
    let bin = h.join(".local/bin");
    t.exe(".codex/packages/standalone/releases/1.0/codex");
    t.write(".codex/config.toml", "model = 'x'");
    t.write(".codex/sessions/2026/a.jsonl", "{}");
    t.write(".codex/state_5.sqlite", "");
    t.write(".codex/.codex-global-state.json", "{}");
    fs::create_dir_all(&bin).unwrap();
    std::os::unix::fs::symlink(
        h.join(".codex/packages/standalone/releases/1.0/codex"),
        bin.join("codex"),
    )
    .unwrap();
    // Installed with npm into its own folder: nothing else there.
    t.exe(".opencode/bin/opencode");
    t.write(".opencode/package.json", "{}");
    fs::create_dir_all(h.join(".opencode/node_modules/x")).unwrap();
    std::os::unix::fs::symlink(h.join(".opencode/bin/opencode"), bin.join("opencode")).unwrap();
    let mut u = usage("");
    u.home = h.clone();
    let cs = bin_dir(h, &bin, &u);
    let got: Vec<(&str, &Path, bool)> = cs
        .iter()
        .map(|c| (c.label.as_str(), c.path.as_path(), c.whole))
        .collect();
    let codex_install = format!("codex — its install {}", tilde(&h.join(".codex/packages")));
    let codex_data = format!("codex — data {}", tilde(&h.join(".codex")));
    let oc = format!("opencode — its folder {}", tilde(&h.join(".opencode")));
    assert_eq!(
        got,
        vec![
            ("codex", bin.join("codex").as_path(), false),
            (
                codex_install.as_str(),
                h.join(".codex/packages").as_path(),
                true
            ),
            (codex_data.as_str(), h.join(".codex").as_path(), true),
            ("opencode", bin.join("opencode").as_path(), false),
            (oc.as_str(), h.join(".opencode").as_path(), true),
        ]
    );
    let data = &cs[2];
    assert!(cs[0].keep_empty, "the link goes with its program");
    assert_eq!(data.safety, Some(Safety::Risky));
    assert!(
        data.detail
            .contains("config.toml, sessions, state_5.sqlite"),
        "{}",
        data.detail
    );
}

#[test]
fn tool_folders_on_path() {
    let t = Tmp::new("path");
    let h = &t.0;
    t.exe(".opencode/bin/opencode");
    t.exe(".antigravity/antigravity/bin/agy");
    t.exe("CLIs/zig/zig");
    t.exe("CLIs/nvim/bin/nvim");
    t.exe(".cargo/bin/rg");
    t.exe("Library/pnpm/pnpm");
    t.exe("bin/tool");
    let dirs: Vec<(PathBuf, bool)> = [
        ".opencode/bin",
        ".antigravity/antigravity/bin",
        "CLIs/zig",
        "CLIs/nvim/bin",
        ".cargo/bin",
        "Library/pnpm",
        "bin",
        ".opencode/bin",
    ]
    .iter()
    .map(|d| (h.join(d), true))
    .chain([(PathBuf::from("/usr/bin"), true)])
    .collect();
    let mut u = usage("");
    u.shell_rc = vec![(
        "~/.zshrc".into(),
        format!("export PATH={}/.opencode/bin:$PATH", h.display()),
    )];
    let cs = tool_dirs(h, &dirs, &u);
    let got: Vec<(&str, PathBuf)> = cs
        .iter()
        .map(|c| (c.label.as_str(), c.path.clone()))
        .collect();
    assert_eq!(
        got,
        [
            ("opencode", h.join(".opencode")),
            ("antigravity", h.join(".antigravity")),
            ("zig", h.join("CLIs/zig")),
            ("nvim", h.join("CLIs/nvim")),
        ]
    );
    assert!(cs[0].detail.contains("commands: opencode"));
    assert!(cs[0].detail.contains("added to PATH in ~/.zshrc"));
}

#[test]
fn repos_are_skipped_and_folders_holding_more_are_risky() {
    let t = Tmp::new("hold");
    let h = &t.0;
    t.exe(".dotfiles/bin/tidy-up");
    fs::create_dir_all(h.join(".dotfiles/.git")).unwrap();
    t.exe(".lmstudio/bin/lms");
    fs::create_dir_all(h.join(".lmstudio/models/qwen")).unwrap();
    t.exe(".amp/bin/amp");
    t.write(".amp/README.md", "x");
    let dirs: Vec<(PathBuf, bool)> = [".dotfiles/bin", ".lmstudio/bin", ".amp/bin"]
        .iter()
        .map(|d| (h.join(d), false))
        .collect();
    let cs = tool_dirs(h, &dirs, &usage(""));
    let got: Vec<(&str, Option<Safety>)> =
        cs.iter().map(|c| (c.label.as_str(), c.safety)).collect();
    assert_eq!(
        got,
        [
            ("lmstudio", Some(Safety::Risky)),
            ("amp", Some(Safety::Caution))
        ]
    );
    assert!(
        cs[0].detail.contains("also holds models"),
        "{}",
        cs[0].detail
    );
    assert!(
        cs[1].detail.contains("not on your PATH"),
        "{}",
        cs[1].detail
    );
}

#[test]
fn data_folders_are_found_by_command_name() {
    let t = Tmp::new("data");
    let h = &t.0;
    for d in [
        ".gitnexus",
        ".cache/gitnexus",
        "Library/Application Support/gitnexus",
    ] {
        fs::create_dir_all(h.join(d)).unwrap();
    }
    t.write(".config/gitnexus", "a file, not a folder");
    let got = data_dirs(h, &names(&["gitnexus", "x"]));
    assert_eq!(
        got,
        [
            h.join(".gitnexus"),
            h.join(".cache/gitnexus"),
            h.join("Library/Application Support/gitnexus"),
        ]
    );
}

#[test]
fn python_envs_pin_the_formula_they_were_built_on() {
    let t = Tmp::new("venv");
    let h = &t.0;
    t.write(
        ".local/share/uv/tools/muse-cli/pyvenv.cfg",
        "home = /opt/homebrew/opt/python@3.14/bin\nversion = 3.14.7\n",
    );
    t.write(
        "Code/app/.venv/pyvenv.cfg",
        "home = /opt/homebrew/opt/python@3.14/bin\n",
    );
    t.write(
        ".ytdlp/pyvenv.cfg",
        "home = /Library/Frameworks/Python.framework/Versions/3.13/bin\n",
    );
    let envs = python_envs(h);
    assert_eq!(envs.len(), 3, "{envs:?}");
    let mut on = envs_built_on(&envs, "python@3.14");
    on.sort();
    assert_eq!(
        on,
        [
            h.join(".local/share/uv/tools/muse-cli"),
            h.join("Code/app/.venv")
        ]
    );
    assert!(envs_built_on(&envs, "python@3.1").is_empty());
    assert!(envs_built_on(&envs, "python@3.15").is_empty());
}

#[test]
fn app_command_folders_are_left_to_uninstall() {
    let t = Tmp::new("appcli");
    let h = &t.0;
    fs::create_dir_all(h.join(".orbstack/bin")).unwrap();
    std::os::unix::fs::symlink(
        "/Applications/OrbStack.app/Contents/MacOS/xbin/docker",
        h.join(".orbstack/bin/docker"),
    )
    .unwrap();
    assert!(tool_dirs(h, &[(h.join(".orbstack/bin"), true)], &usage("")).is_empty());
}

#[test]
fn a_payload_is_dated_by_the_program_next_to_it() {
    let t = Tmp::new("payload");
    let bin = t.0.join("bin");
    t.exe("bin/muse");
    t.exe("bin/muse-bin-1.4");
    let cs = bin_dir(&t.0, &bin, &usage(": 100:0;muse\n"));
    let payload = cs.iter().find(|c| c.label == "muse-bin-1.4").unwrap();
    assert!(
        payload.detail.contains("part of `muse`"),
        "{}",
        payload.detail
    );
    assert!(payload.modified.is_some());
}

#[test]
fn one_rule_per_source_in_the_tools_group() {
    let rules = tool_rules();
    assert_eq!(rules.len(), Source::ALL.len());
    assert!(
        rules
            .iter()
            .all(|r| r.group == "CLI tools" && r.kind == Kind::Tools)
    );
    assert!(rules.iter().any(|r| r.id == "tools:brew"));
}

#[test]
fn go_programs_are_named_by_the_package_they_were_built_from() {
    let out = "/u/go/bin/gopls: go1.22.1\n\tpath\tgolang.org/x/tools/gopls\n\tmod\tgolang.org/x/tools/gopls\tv0.15.2\th1:x=\n/u/go/bin/stringer: go1.22.1\n\tpath\tgolang.org/x/tools/cmd/stringer\n";
    let m = parse_version_m(out);
    assert_eq!(m["gopls"], "golang.org/x/tools/gopls");
    assert_eq!(m["stringer"], "golang.org/x/tools/cmd/stringer");
}

#[test]
fn a_gem_command_names_its_gem() {
    let wrapper = "#!/System/Library/Frameworks/Ruby.framework/Versions/2.6/usr/bin/ruby\n\
        require 'rubygems'\nversion = \">= 0.a\"\n\
        if Gem.respond_to?(:activate_bin_path)\n\
        load Gem.activate_bin_path('xcodeproj', 'xcodeproj', version)\nelse\n\
        load Gem.bin_path(\"xcodeproj\", \"xcodeproj\", version)\nend\n";
    assert_eq!(wrapped_gem(wrapper).as_deref(), Some("xcodeproj"));
    assert_eq!(wrapped_gem("#!/bin/sh\nexec foo\n"), None);
}

#[test]
fn mop_is_never_offered_as_an_unused_tool() {
    for label in [
        "mop",
        "mop — its folder ~/.mop",
        "mop (broken link)",
        "mop@0.1.0",
    ] {
        assert!(is_mop(label), "{label}");
    }
    for label in ["mopidy", "moped", "gh", "go-mop"] {
        assert!(!is_mop(label), "{label}");
    }
}
