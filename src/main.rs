// It reads macOS's process table, APFS clone sizes, app bundles and ~/Library: elsewhere it would
// build, if at all, to guard the wrong paths.
#[cfg(not(target_os = "macos"))]
compile_error!("mop runs on macOS only");

mod apps;
mod cli;
mod delete;
mod guard;
mod homebrew;
mod model;
mod procs;
mod rules;
mod scan;
mod size;
#[cfg(test)]
mod testutil;
mod tui;
mod util;

const HELP: &str = "\
mop — space back, nothing broken

  mop                    menu
  mop scan               browse what can go
  mop uninstall          remove an app and its leftovers
  mop list [RULE…]       what takes space, biggest first; deletes nothing
  mop delete RULE… --path PATH…
                         delete those items, after y/N

Nothing is picked for you. Deletes are permanent, logged in
~/.local/state/mop/history.log. More: mop COMMAND --help

AI agents: mop list, ask the user, then mop delete --path. Never rm.
Details: mop delete --help
";

const SCAN_HELP: &str = "\
mop scan — everything that can go, grouped, biggest first

Each item says why it can go and how sure that is:
  safe     rebuilt by itself (caches, build output); nothing of yours is lost
  caution  comes back, but costs a download or rebuild, or holds history
  risky    may hold your data, or is a guess: look before deleting

Open a group, then a rule, to see its items. Only items you can see are
selected: never a whole group or rule at once.

Keys
  ↑↓ jk           move              space   select an item; elsewhere, open
  → l enter       open              s       select the safe items shown
  ← h             back              a / n   select all shown / none
  d               delete what is selected (asks first)
  r               scan again        esc     back       q   menu
";

const UNINSTALL_HELP: &str = "\
mop uninstall — remove an app with everything it left in ~/Library

Pick an app (type / to filter), see its files, why each belongs to it and
how safe it is to delete, select what goes, confirm. Only caches, logs and
saved window state are safe: its data and settings go for good. An app
installed with Homebrew also gets a `brew uninstall --cask` row. Files of
other installed apps are never taken.
";

const LIST_HELP: &str = "\
mop list [RULE…] [--only NAME…] — what takes space; deletes nothing

With no RULE: every rule that found something, biggest first, with its size,
item count and how safe it is to delete, then the total by safety.
With RULE: each item it finds, biggest first, with its size, how safe it is
to delete, and why it is offered. --only keeps the items whose label (or its
first word) is NAME; several names are comma-separated.

  mop list                         what takes space, by rule
  mop list xcode-derived-data      old Xcode build data, item by item
  mop list tools:npm --only gitnexus
";

const DELETE_HELP: &str = "\
mop delete RULE… [--path PATH…] [--only NAME…] — delete what rules find

With --path: exactly the items at those paths, as `mop list` shows them. If
one is no longer offered, nothing is deleted. Without it: asks which to
delete (`1,3-5`, `all`, Enter cancels); numbers only at a terminal, since
piped in they may name other items than the ones meant. Either way, it then
shows them and asks y/N. Deletion is permanent and logged to
~/.local/state/mop/history.log.

  mop delete xcode-derived-data --path ~/Library/Developer/Xcode/DerivedData/App
  mop delete tools:npm --only gitnexus

For AI agents and scripts
  1. mop list              what takes space, by rule, biggest first
     mop list RULE…        each item of the rules the user wants to look into
  2. Ask the user which items go. Never choose for them, and say plainly
     that `caution` and `risky` items may cost a download or their data.
  3. printf 'y\\n' | mop delete RULE… --path PATH…
     Name items by path, never by number: a path is one item, whatever
     else changed since step 1. Items that run a command (`run: …`) have no
     path: name them with --only NAME, check that `mop list RULE --only NAME`
     shows exactly them, then printf 'all\\ny\\n' | mop delete RULE --only NAME.
  Never delete with rm what mop offers: mop checks again, right before
  deleting, that nothing running uses it.
";

fn main() {
    keep_absolute_path_entries();
    // Not std::env::args, which panics on an argument that is not UTF-8. A scan PATH is taken as it
    // is; everything else is read as text, so such a --path matches nothing offered and nothing is
    // deleted.
    let raw: Vec<std::ffi::OsString> = std::env::args_os().skip(1).collect();
    let args: Vec<String> = raw
        .iter()
        .map(|a| a.to_string_lossy().into_owned())
        .collect();
    let cmd = args.first().map(String::as_str).unwrap_or("");
    if args.iter().skip(1).any(|a| a == "-h" || a == "--help") {
        print!(
            "{}",
            match cmd {
                "scan" => SCAN_HELP,
                "uninstall" => UNINSTALL_HELP,
                "list" => LIST_HELP,
                "delete" => DELETE_HELP,
                _ => HELP,
            }
        );
        return;
    }
    // Help and version work with any HOME (Homebrew's formula test runs `mop --version` with its
    // own): only what scans or deletes needs it.
    if !matches!(cmd, "-h" | "--help" | "help" | "-V" | "--version")
        && let Err(e) = util::check_user_and_home()
    {
        eprintln!("mop: {e}");
        std::process::exit(2);
    }
    let start = match cmd {
        "" => tui::Start::Home,
        "scan" => match args.get(1) {
            None => tui::Start::Scan,
            Some(a) => {
                eprintln!("mop: scan takes no arguments, not `{a}` (see mop scan --help)");
                std::process::exit(2);
            }
        },
        "uninstall" => tui::Start::Uninstall,
        "list" => return cli::list_or_delete(&args[1..], cli::Mode::List),
        "delete" => return cli::list_or_delete(&args[1..], cli::Mode::Delete),
        "-h" | "--help" | "help" => {
            print!("{HELP}");
            return;
        }
        "-V" | "--version" => {
            println!("mop {}", env!("CARGO_PKG_VERSION"));
            return;
        }
        other => {
            eprintln!("mop: unknown command `{other}`\n\n{HELP}");
            std::process::exit(2);
        }
    };
    if !std::io::IsTerminal::is_terminal(&std::io::stdout()) {
        eprintln!(
            "mop: this needs a terminal. Without one (a script, an AI agent): `mop list RULE…`, \
             then `mop delete RULE… --path PATH…` (see mop --help)"
        );
        std::process::exit(2);
    }
    if let Err(e) = tui::run(start) {
        eprintln!("mop: {e}");
        std::process::exit(1);
    }
}

/// Drop relative folders (`.`, `bin`, an empty entry) from PATH, which would make `brew` or `git`
/// whatever file of that name is in the folder mop runs commands from.
fn keep_absolute_path_entries() {
    let Some(path) = std::env::var_os("PATH") else {
        return;
    };
    let kept: Vec<std::path::PathBuf> = std::env::split_paths(&path)
        .filter(|p| p.is_absolute())
        .collect();
    if let Ok(joined) = std::env::join_paths(kept)
        && joined != path
    {
        // SAFETY: first thing in main, before any thread exists that could
        // read the environment at the same time.
        unsafe { std::env::set_var("PATH", joined) };
    }
}
