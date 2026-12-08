//! `mop list` and `mop delete`: the scan without the TUI, for scripts and AI agents.

use crate::{delete, model, rules, scan, util};

/// Plan every rule, so what other rules keep or shield is still kept from the named ones.
fn collect_findings(rules: Vec<rules::RuleDef>, only: Vec<String>) -> Vec<model::Finding> {
    let (tx, rx) = std::sync::mpsc::channel();
    let scan = std::thread::spawn(move || scan::run_only(rules, Some(&only), tx));
    let mut findings = Vec::new();
    let (mut total, mut done) = (0usize, 0usize);
    for m in rx {
        match m {
            scan::Msg::Finding(f) => findings.push(f),
            scan::Msg::Done => {
                progress(None);
                return findings;
            }
            scan::Msg::Total(n) => {
                total = n;
                progress(Some(&format!("Scanning… 0/{total} rules")));
            }
            scan::Msg::RuleDone => {
                done += 1;
                progress(Some(&format!("Scanning… {done}/{total} rules")));
            }
            scan::Msg::Groups(_) => {}
        }
    }
    progress(None);
    // The channel closed without Done: the scan thread stopped (its panic message is above). Its
    // findings would be partial: offer none.
    let _ = scan.join();
    eprintln!("mop: the scan stopped unexpectedly");
    std::process::exit(1)
}

fn progress(msg: Option<&str>) {
    use std::io::{IsTerminal, Write};
    let mut e = std::io::stderr();
    if !e.is_terminal() {
        return;
    }
    let _ = match msg {
        Some(m) => write!(e, "\r\x1b[2K{m}"),
        None => write!(e, "\r\x1b[2K"),
    };
    let _ = e.flush();
}

fn ask(prompt: &str) -> String {
    use std::io::Write;
    print!("{prompt}");
    let _ = std::io::stdout().flush();
    let mut answer = String::new();
    let _ = std::io::stdin().read_line(&mut answer);
    answer
}

/// One bad token (out of range, not a number) means no selection at all.
fn parse_selection(answer: &str, n: usize) -> Option<Vec<usize>> {
    let a = answer.trim().to_lowercase();
    if a == "all" || a == "a" {
        return (n > 0).then(|| (0..n).collect());
    }
    let mut out = Vec::new();
    for tok in a.split([',', ' ']).filter(|t| !t.is_empty()) {
        let (lo, hi) = match tok.split_once('-') {
            Some((l, h)) => (
                l.trim().parse::<usize>().ok()?,
                h.trim().parse::<usize>().ok()?,
            ),
            None => {
                let v = tok.parse::<usize>().ok()?;
                (v, v)
            }
        };
        if lo == 0 || hi > n || lo > hi {
            return None;
        }
        for i in lo - 1..hi {
            if !out.contains(&i) {
                out.push(i);
            }
        }
    }
    (!out.is_empty()).then_some(out)
}

/// Numbers pick from the list on screen. Piped in (a script, an AI agent), they were read from some
/// earlier list: only `all`, or a cancel, is taken.
fn numbers_allowed(answer: &str, at_terminal: bool) -> bool {
    let a = answer.trim();
    at_terminal || a.is_empty() || a.eq_ignore_ascii_case("all")
}

fn confirmed(answer: &str) -> bool {
    matches!(answer.trim().to_lowercase().as_str(), "y" | "yes")
}

#[derive(Clone, Copy, PartialEq)]
pub enum Mode {
    List,
    Delete,
}

#[derive(Debug, Default, PartialEq)]
struct RuleArgs {
    ids: Vec<String>,
    only: Vec<String>,
    paths: Vec<std::path::PathBuf>,
}

fn parse_rule_args(args: &[String]) -> Result<RuleArgs, String> {
    enum In {
        Ids,
        Only,
        Paths,
    }
    let mut c = RuleArgs::default();
    let mut into = In::Ids;
    for a in args {
        match a.as_str() {
            "--only" => into = In::Only,
            "--path" => into = In::Paths,
            f if f.starts_with("--") => return Err(format!("unknown option `{f}`")),
            _ => match into {
                In::Ids => c.ids.push(a.clone()),
                In::Only => c.only.extend(
                    a.split(',')
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(String::from),
                ),
                // Whole: a path may hold a comma.
                In::Paths => c.paths.push(util::expand_tilde(a)),
            },
        }
    }
    Ok(c)
}

/// In the rules' order, whatever order the scan finished them in, so numbers name the same items
/// every run.
fn rule_items(
    mut findings: Vec<model::Finding>,
    rule_order: &[String],
    c: &RuleArgs,
) -> Result<Vec<(String, model::Item)>, Vec<std::path::PathBuf>> {
    let place = |id: &str| {
        rule_order
            .iter()
            .position(|r| r == id)
            .unwrap_or(usize::MAX)
    };
    findings.sort_by_key(|f| place(&f.rule_id));
    let mut items: Vec<(String, model::Item)> = Vec::new();
    for mut f in findings {
        f.items
            .sort_by_key(|i| (std::cmp::Reverse(i.size), i.action.describe()));
        items.extend(f.items.into_iter().map(|i| (f.rule_id.clone(), i)));
    }
    items.retain(|(_, i)| named(&i.label, &c.only));
    if c.paths.is_empty() {
        return Ok(items);
    }
    let missing: Vec<std::path::PathBuf> = c
        .paths
        .iter()
        .filter(|p| !items.iter().any(|(_, i)| i.path() == Some(p.as_path())))
        .cloned()
        .collect();
    if !missing.is_empty() {
        return Err(missing);
    }
    items.retain(|(_, i)| i.path().is_some_and(|p| c.paths.iter().any(|w| w == p)));
    Ok(items)
}

/// How output looks at a terminal: colors (as in the TUI) and rows cut to its width. Piped to a
/// script or an AI agent, it is plain text, every line whole.
struct Look {
    color: bool,
    width: Option<usize>,
}

impl Look {
    fn detect() -> Self {
        use std::io::IsTerminal;
        let tty = std::io::stdout().is_terminal();
        // https://no-color.org: set and not empty.
        let no_color = std::env::var_os("NO_COLOR").is_some_and(|v| !v.is_empty())
            || std::env::var_os("TERM").is_some_and(|t| t == "dumb");
        Look {
            color: tty && !no_color,
            width: tty
                .then(|| ratatui::crossterm::terminal::size().ok())
                .flatten()
                .map(|(w, _)| usize::from(w)),
        }
    }

    #[cfg(test)]
    fn plain() -> Self {
        Look {
            color: false,
            width: None,
        }
    }

    fn paint(&self, code: &str, s: &str) -> String {
        if self.color {
            format!("\x1b[{code}m{s}\x1b[0m")
        } else {
            s.to_string()
        }
    }

    fn dim(&self, s: &str) -> String {
        self.paint("2", s)
    }

    fn bold(&self, s: &str) -> String {
        self.paint("1", s)
    }

    fn safety(&self, s: Option<model::Safety>, padded: &str) -> String {
        match s {
            Some(model::Safety::Safe) => self.paint("32", padded),
            Some(model::Safety::Caution) => self.paint("33", padded),
            Some(model::Safety::Risky) => self.paint("31", padded),
            // Mixed: each item says.
            None => padded.to_string(),
        }
    }

    /// As the TUI: gigabytes stand out, small things fade.
    fn size(&self, bytes: u64, padded: &str) -> String {
        if bytes >= 1_000_000_000 {
            self.paint("1;35", padded)
        } else if bytes >= 100_000_000 {
            padded.to_string()
        } else {
            self.dim(padded)
        }
    }

    /// The rest of a row after `used` columns, cut to fit rather than wrapped.
    fn fit(&self, s: &str, used: usize) -> String {
        match self.width {
            Some(w) => util::truncate(s, w.saturating_sub(used).max(10)),
            None => s.to_string(),
        }
    }
}

fn total_line(items: &[&model::Item]) -> String {
    let mut parts = Vec::new();
    for s in [
        model::Safety::Safe,
        model::Safety::Caution,
        model::Safety::Risky,
    ] {
        let these: Vec<&model::Item> = items.iter().copied().filter(|i| i.safety == s).collect();
        if !these.is_empty() {
            parts.push(format!(
                "{} {}",
                s.label(),
                util::fmt_size(model::distinct_size(these))
            ));
        }
    }
    format!(
        "{} in {} item(s) ({})",
        util::fmt_size(model::distinct_size(items.iter().copied())),
        items.len(),
        parts.join(" · ")
    )
}

fn list_summary(rules: Vec<rules::RuleDef>) {
    let look = Look::detect();
    let ids: Vec<String> = rules.iter().map(|r| r.id.clone()).collect();
    let mut found: Vec<model::Finding> = collect_findings(rules, ids)
        .into_iter()
        .filter(|f| !f.items.is_empty())
        .collect();
    found.sort_by_key(|f| std::cmp::Reverse(model::distinct_size(&f.items)));
    if found.is_empty() {
        println!("Nothing to delete.");
        return;
    }
    let w = found
        .iter()
        .map(|f| f.rule_id.chars().count())
        .max()
        .unwrap_or(4);
    println!(
        "{}",
        look.dim(&format!(
            "  {:>10}  {:>5}  {:<7}  {:<w$}  WHAT",
            "SIZE", "ITEMS", "SAFETY", "RULE"
        ))
    );
    for f in &found {
        let first = f.items[0].safety;
        let safety = f.items.iter().all(|i| i.safety == first).then_some(first);
        let size = model::distinct_size(&f.items);
        println!(
            "  {}  {:>5}  {}  {}  {}",
            look.size(size, &format!("{:>10}", util::fmt_size(size))),
            f.items.len(),
            look.safety(
                safety,
                &format!("{:<7}", safety.map_or("mixed", |s| s.label()))
            ),
            look.dim(&format!("{:<w$}", f.rule_id)),
            look.fit(
                &util::printable(&f.name),
                2 + 10 + 2 + 5 + 2 + 7 + 2 + w + 2
            )
        );
    }
    let all: Vec<&model::Item> = found.iter().flat_map(|f| &f.items).collect();
    println!("\n{}", look.bold(&format!("Total: {}", total_line(&all))));
    println!(
        "\n{}",
        look.dim(
            "Each item, with why it can go: mop list RULE…\n\
             AI agents: show the user this, then ask which rules to look into."
        )
    );
}

fn named(label: &str, only: &[String]) -> bool {
    only.is_empty()
        || only
            .iter()
            .any(|n| label == n || label.split(' ').next() == Some(n.as_str()))
}

pub fn list_or_delete(args: &[String], mode: Mode) {
    use std::fmt::Write as _;
    let cmd = if mode == Mode::List { "list" } else { "delete" };
    let c = match parse_rule_args(args) {
        Ok(c) => c,
        Err(e) => {
            eprintln!("mop: {e} (see mop {cmd} --help)");
            std::process::exit(2);
        }
    };
    if mode == Mode::List && !c.paths.is_empty() {
        eprintln!("mop: --path picks what to delete: use it with mop delete");
        std::process::exit(2);
    }
    progress(Some("Finding your projects…"));
    let rules = scan::load_all();
    progress(None);
    let bad = c.ids.iter().find(|id| !rules.iter().any(|r| &r.id == *id));
    if c.ids.is_empty() || bad.is_some() {
        let mut out = String::new();
        let mut group = "";
        for r in &rules {
            if r.group != group {
                group = &r.group;
                let _ = writeln!(out, "{group}");
            }
            let _ = writeln!(out, "  {:<40} {}", r.id, r.name);
        }
        if bad.is_none() && mode == Mode::List {
            list_summary(rules);
            return;
        }
        match bad {
            Some(b) => eprintln!("mop: unknown rule `{b}`. Rules:\n"),
            None => eprintln!("mop: name at least one rule. Rules:\n"),
        }
        eprint!("{out}");
        std::process::exit(2);
    }
    let rule_order: Vec<String> = rules.iter().map(|r| r.id.clone()).collect();
    let names: std::collections::HashMap<String, String> = rules
        .iter()
        .map(|r| (r.id.clone(), r.name.clone()))
        .collect();
    let items = match rule_items(collect_findings(rules, c.ids.clone()), &rule_order, &c) {
        Ok(items) => items,
        Err(missing) => {
            // Never something else in its place: the run stops whole.
            for p in &missing {
                eprintln!(
                    "mop: not offered (any more): {}",
                    util::printable(&util::tilde(p))
                );
            }
            eprintln!("mop: nothing was deleted");
            std::process::exit(1);
        }
    };
    if items.is_empty() {
        println!("Nothing to delete.");
        return;
    }
    let look = Look::detect();
    let mut rule = "";
    for (n, (id, it)) in items.iter().enumerate() {
        if id != rule {
            rule = id;
            let these: Vec<&model::Item> = items
                .iter()
                .filter(|(r, _)| r == id)
                .map(|(_, i)| i)
                .collect();
            let name = names.get(id).map_or("", String::as_str);
            println!(
                "\n{} {}: {}",
                look.bold(&util::printable(name)),
                look.dim(&format!("({id})")),
                total_line(&these)
            );
        }
        // The path is what `--path` takes: shown whole, never cut to the terminal.
        println!(
            "  {}  {}  {}  {}",
            look.dim(&format!("{:>3})", n + 1)),
            look.size(it.size, &format!("{:>10}", util::fmt_size(it.size))),
            look.safety(Some(it.safety), &format!("{:<7}", it.safety.label())),
            util::printable(&it.action.describe())
        );
        let why: Vec<&str> = [it.label.as_str(), it.detail.as_str()]
            .into_iter()
            .filter(|s| !s.is_empty())
            .collect();
        println!(
            "                              {}",
            look.dim(&util::printable(&why.join(" · ")))
        );
    }
    if mode == Mode::List {
        let all: Vec<&model::Item> = items.iter().map(|(_, i)| i).collect();
        println!("\n{}", look.bold(&format!("Total: {}", total_line(&all))));
        println!(
            "\n{}",
            look.dim(&format!(
                "To delete some: mop delete {} --path PATH… (paths as shown above).\n\
                 AI agents: ask the user which ones first; never choose for them.",
                c.ids.join(" ")
            ))
        );
        return;
    }
    let items: Vec<model::Item> = if c.paths.is_empty() {
        let answer = ask("\nWhich to delete? Numbers like 1,3-5, or `all`. Enter cancels: ");
        let at_terminal = std::io::IsTerminal::is_terminal(&std::io::stdin());
        if !numbers_allowed(&answer, at_terminal) {
            eprintln!(
                "\nmop: numbers are for someone reading this list. Piped in, they may \
                 name other items than the ones meant: name items with --path \
                 (see mop delete --help). Nothing was deleted."
            );
            std::process::exit(2);
        }
        let Some(picked) = parse_selection(&answer, items.len()) else {
            if !answer.trim().is_empty() {
                println!("Not a selection: {}", answer.trim());
            }
            println!("Cancelled. Nothing was deleted.");
            return;
        };
        picked.into_iter().map(|i| items[i].1.clone()).collect()
    } else {
        items.into_iter().map(|(_, i)| i).collect()
    };
    let total = model::distinct_size(&items);
    println!();
    for it in &items {
        println!(
            "  {:>10}  {}",
            util::fmt_size(it.size),
            util::printable(&it.action.describe())
        );
    }
    let answer = ask(&format!(
        "\nPermanently delete these {} item(s), {}? This cannot be undone. [y/N] ",
        items.len(),
        util::fmt_size(total)
    ));
    if !confirmed(&answer) {
        println!("\nCancelled. Nothing was deleted.");
        return;
    }
    let report = delete::execute(&items, &|i, n, l| {
        eprintln!("[{}/{n}] {}", i + 1, util::printable(l))
    });
    println!(
        "\nFreed {} · {} done · {} failed",
        util::fmt_size(report.freed),
        report.done,
        report.failures.len()
    );
    for crate::delete::Failure {
        label, error: err, ..
    } in &report.failures
    {
        println!("  ✗ {}: {}", util::printable(label), util::printable(err));
    }
    println!("Log: {}", util::tilde(&delete::log_path()));
    if !report.failures.is_empty() {
        std::process::exit(1);
    }
}

#[cfg(test)]
mod tests {
    fn s(v: &[&str]) -> Vec<String> {
        v.iter().map(|x| x.to_string()).collect()
    }

    #[test]
    fn a_pipe_gets_plain_whole_lines_and_a_terminal_gets_color_that_fits() {
        use super::Look;
        use crate::model::Safety;
        let name = "Homebrew old versions, downloads and unused dependencies";
        // What scripts and agents read: no escape codes, nothing cut.
        let pipe = Look::plain();
        assert_eq!(pipe.safety(Some(Safety::Risky), "risky  "), "risky  ");
        assert_eq!(pipe.size(5_000_000_000, "5.0 GB"), "5.0 GB");
        assert_eq!(pipe.fit(name, 70), name);
        let tty = Look {
            color: true,
            width: Some(100),
        };
        assert_eq!(
            tty.safety(Some(Safety::Risky), "risky"),
            "\x1b[31mrisky\x1b[0m"
        );
        let cut = tty.fit(name, 70);
        assert_eq!(unicode_width::UnicodeWidthStr::width(cut.as_str()), 30);
        assert!(cut.ends_with('…'), "{cut}");
    }

    #[test]
    fn rule_args_split_rules_from_item_names_and_paths() {
        let c = super::parse_rule_args(&s(&[
            "tools:npm",
            "tools:bun",
            "--only",
            "gitnexus,agent-browser",
            "firebase-tools",
        ]))
        .unwrap();
        assert_eq!(c.ids, s(&["tools:npm", "tools:bun"]));
        assert_eq!(c.only, s(&["gitnexus", "agent-browser", "firebase-tools"]));
        assert!(super::parse_rule_args(&s(&["a"])).unwrap().only.is_empty());
        let c = super::parse_rule_args(&s(&["a", "--path", "/x/a,b", "~/y"])).unwrap();
        assert_eq!(
            c.paths,
            vec![
                std::path::PathBuf::from("/x/a,b"),
                crate::util::home().join("y")
            ]
        );
        assert!(super::parse_rule_args(&s(&["a", "--yes"])).is_err());
    }

    fn finding(rule: &str, paths: &[&str]) -> crate::model::Finding {
        use crate::model::{Action, Finding, Item, Safety};
        Finding {
            rule_id: rule.into(),
            group: String::new(),
            app: String::new(),
            name: String::new(),
            note: String::new(),
            safety: Safety::Safe,
            items: paths
                .iter()
                .map(|p| Item {
                    label: (*p).into(),
                    measured: None,
                    size: 1,
                    modified: None,
                    detail: String::new(),
                    action: Action::Delete((*p).into()),
                    safety: Safety::Safe,
                })
                .collect(),
        }
    }

    #[test]
    fn numbers_name_the_same_items_whatever_order_the_rules_finish_in() {
        let order = s(&["first", "second"]);
        let c = super::RuleArgs::default();
        let paths = |fs| {
            super::rule_items(fs, &order, &c)
                .unwrap()
                .iter()
                .map(|(_, i)| i.label.clone())
                .collect::<Vec<_>>()
        };
        let a = paths(vec![
            finding("second", &["/s/b", "/s/a"]),
            finding("first", &["/f/z"]),
        ]);
        let b = paths(vec![
            finding("first", &["/f/z"]),
            finding("second", &["/s/a", "/s/b"]),
        ]);
        assert_eq!(a, s(&["/f/z", "/s/a", "/s/b"]));
        assert_eq!(a, b);
    }

    #[test]
    fn paths_pick_exactly_those_items_or_nothing() {
        let order = s(&["r"]);
        let fs = || vec![finding("r", &["/a", "/b", "/c"])];
        let mut c = super::RuleArgs {
            paths: vec!["/c".into(), "/a".into()],
            ..Default::default()
        };
        let got = super::rule_items(fs(), &order, &c).unwrap();
        let got: Vec<_> = got.iter().map(|(_, i)| i.label.as_str()).collect();
        assert_eq!(got, ["/a", "/c"]);
        // One that is gone: none at all, and it is named.
        c.paths.push("/gone".into());
        assert_eq!(
            super::rule_items(fs(), &order, &c).unwrap_err(),
            vec![std::path::PathBuf::from("/gone")]
        );
    }

    #[test]
    fn only_picks_items_by_label_or_first_word() {
        let only = s(&["gitnexus", "tree-sitter-dart (broken, Node 22)"]);
        assert!(super::named("gitnexus 1.5.3 (Node 22)", &only));
        assert!(super::named("gitnexus — data ~/.gitnexus", &only));
        assert!(super::named("tree-sitter-dart (broken, Node 22)", &only));
        assert!(!super::named("gitnexus-extra 1.0", &only));
        assert!(!super::named("agent-browser 0.27.0 (Node 22)", &only));
        assert!(super::named("anything", &[]));
    }

    #[test]
    fn selection_takes_numbers_ranges_and_all() {
        use super::parse_selection as p;
        assert_eq!(p("1,3-5", 6), Some(vec![0, 2, 3, 4]));
        assert_eq!(p(" 2 1 2\n", 3), Some(vec![1, 0]), "repeats once");
        assert_eq!(p("all", 3), Some(vec![0, 1, 2]));
        assert_eq!(p("A\n", 2), Some(vec![0, 1]));
        for bad in [
            "", "\n", "y", "yes", "0", "4", "2-9", "3-1", "1,x", "-2", "1-",
        ] {
            assert_eq!(p(bad, 3), None, "{bad:?}");
        }
        assert_eq!(p("all", 0), None);
    }

    #[test]
    fn piped_numbers_are_refused_but_all_and_cancel_are_not() {
        use super::numbers_allowed as ok;
        assert!(ok("1,3", true));
        assert!(!ok("1,3\n", false));
        assert!(!ok("2-4", false));
        assert!(ok("all\n", false));
        assert!(ok("ALL", false));
        assert!(ok("\n", false));
    }

    #[test]
    fn only_an_explicit_yes_confirms() {
        for a in ["y", "Y", "yes", "YES", " y\n", "yes\r\n"] {
            assert!(super::confirmed(a), "{a:?}");
        }
        for a in [
            "",
            "\n",
            "n",
            "no",
            "N",
            "yy",
            "ye",
            "yes please",
            "ok",
            "1",
            "true",
        ] {
            assert!(!super::confirmed(a), "{a:?}");
        }
    }
}
