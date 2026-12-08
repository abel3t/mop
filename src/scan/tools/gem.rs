use super::usage::Usage;
use super::{Tool, cands_for};
use crate::model::Action;
use crate::scan::Cand;
use crate::util::tilde;
use std::fs;
use std::path::{Path, PathBuf};

/// Gems installed with `--user-install` that brought commands (the ones asked for: their
/// dependencies bring none). Each is removed by the `gem` of the Ruby that installed it, which its
/// command's first line names.
pub(super) fn gem(user_dirs: &[PathBuf], u: &Usage) -> Vec<Cand> {
    let mut out = Vec::new();
    for dir in user_dirs {
        // gem -> its commands, and the Ruby that runs them.
        let mut gems: std::collections::BTreeMap<String, (Vec<String>, Option<PathBuf>)> =
            Default::default();
        for e in fs::read_dir(dir.join("bin"))
            .into_iter()
            .flatten()
            .flatten()
        {
            let exe = e.file_name().to_string_lossy().to_string();
            let Some(text) = crate::util::read_text_capped(&e.path(), crate::util::SMALL_FILE)
            else {
                continue;
            };
            let Some(name) = wrapped_gem(&text) else {
                continue;
            };
            let entry = gems.entry(name).or_default();
            entry.0.push(exe);
            entry.1 = entry.1.take().or_else(|| ruby_of(&text));
        }
        for (name, (mut exes, ruby)) in gems {
            // Without the Ruby that installed it, any other `gem` would act on its own gems.
            let Some(program) = ruby
                .and_then(|r| Some(r.parent()?.join("gem")))
                .filter(|g| g.is_file())
            else {
                continue;
            };
            let Some(path) = newest_install(dir, &name) else {
                continue;
            };
            exes.sort();
            exes.push(name.clone());
            exes.dedup();
            let t = Tool {
                label: path
                    .file_name()
                    .map_or(name.clone(), |n| n.to_string_lossy().into()),
                path,
                // Without -I, gem refuses (asks, and reads no) when another gem needs this one.
                action: Some(Action::Command {
                    program: program.to_string_lossy().into(),
                    args: ["uninstall", "-a", "-x", "--user-install", &name]
                        .map(String::from)
                        .to_vec(),
                }),
                names: exes,
                note: format!("gem install --user-install, Ruby {}", tilde(dir)),
            };
            out.extend(cands_for(u, t, true, true));
        }
    }
    out
}

/// The gem a command wrapper loads: `Gem.activate_bin_path('rails', 'rails', version)`.
pub(super) fn wrapped_gem(text: &str) -> Option<String> {
    let at = text
        .find("Gem.activate_bin_path(")
        .or_else(|| text.find("Gem.bin_path("))?;
    let rest = &text[at..];
    let open = rest.find(['\'', '"'])?;
    let quote = rest[open..].chars().next()?;
    let name = rest[open + 1..].split(quote).next()?;
    (!name.is_empty()).then(|| name.to_string())
}

fn ruby_of(text: &str) -> Option<PathBuf> {
    let first = text.lines().next()?.strip_prefix("#!")?.trim();
    let ruby = first.split_whitespace().next()?;
    // `#!/usr/bin/env ruby` names no particular Ruby.
    (ruby.ends_with("/ruby") || ruby.ends_with("/ruby.exe")).then(|| PathBuf::from(ruby))
}

/// `gems/xcodeproj-1.27.0`: its newest version stands for it, as cargo's program does.
fn newest_install(dir: &Path, name: &str) -> Option<PathBuf> {
    let prefix = format!("{name}-");
    fs::read_dir(dir.join("gems"))
        .ok()?
        .flatten()
        .filter(|e| {
            e.file_name()
                .to_string_lossy()
                .strip_prefix(&prefix)
                .is_some_and(|v| v.starts_with(|c: char| c.is_ascii_digit()))
        })
        .max_by_key(|e| crate::scan::versions::version_key(&e.file_name().to_string_lossy()))
        .map(|e| e.path())
}
