//! Versions that projects and version managers ask for. An old release of a language is offered
//! only when nothing names it: deleting one a project pins breaks that project's next build, and
//! deleting a manager's default breaks every shell.

use super::glob_paths;
use std::collections::HashMap;
use std::path::PathBuf;

/// Files in a project that name the version it wants. Found by the walk of home.
pub const PROJECT_FILES: &[&str] = &[
    "rust-toolchain",
    "rust-toolchain.toml",
    "Cargo.toml",
    ".python-version",
    ".ruby-version",
    ".nvmrc",
    ".node-version",
    ".java-version",
    ".go-version",
    ".sdkmanrc",
    ".tool-versions",
    "mise.toml",
    ".mise.toml",
    "go.mod",
];

/// The managers' own defaults (what a new shell runs), each read like the project file named.
const DEFAULTS: &[(&str, &str)] = &[
    ("${PYENV_ROOT:-~/.pyenv}/version", ".python-version"),
    ("${RBENV_ROOT:-~/.rbenv}/version", ".ruby-version"),
    ("${RUSTUP_HOME:-~/.rustup}/settings.toml", "rustup settings"),
    (
        "${MISE_CONFIG_DIR:-~/.config/mise}/config.toml",
        "mise.toml",
    ),
    ("~/.tool-versions", ".tool-versions"),
];

/// Language -> (version as written, the file naming it).
#[derive(Default)]
pub struct Pins(HashMap<String, Vec<(String, PathBuf)>>);

impl Pins {
    /// The project files the walk found, and the managers' defaults.
    pub fn read(project_files: &[PathBuf]) -> Pins {
        let mut files: Vec<(PathBuf, String)> = DEFAULTS
            .iter()
            .flat_map(|(pat, shape)| {
                glob_paths(&[pat.to_string()])
                    .into_iter()
                    .map(|f| (f, shape.to_string()))
            })
            .collect();
        for f in project_files {
            let shape = f
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default();
            if !files.iter().any(|(g, _)| g == f) {
                files.push((f.clone(), shape));
            }
        }
        let mut pins = Pins::default();
        for (f, shape) in files {
            let Some(text) = crate::util::read_text_capped(&f, crate::util::SMALL_FILE) else {
                continue;
            };
            for (lang, ver) in parse(&shape, &text) {
                pins.0.entry(lang).or_default().push((ver, f.clone()));
            }
        }
        pins
    }

    #[cfg(test)]
    pub fn of(list: &[(&str, &str, &str)]) -> Pins {
        let mut pins = Pins::default();
        for (lang, ver, file) in list {
            pins.0
                .entry((*lang).into())
                .or_default()
                .push(((*ver).into(), PathBuf::from(file)));
        }
        pins
    }

    pub fn of_lang(&self, lang: &str) -> &[(String, PathBuf)] {
        self.0.get(&lang_name(lang)).map_or(&[], Vec::as_slice)
    }
}

/// One name per language, whatever the file calls it.
pub fn lang_name(tool: &str) -> String {
    match tool.to_ascii_lowercase().as_str() {
        "nodejs" => "node".into(),
        "golang" => "go".into(),
        "rustup" => "rust".into(),
        t => t.into(),
    }
}

/// Does a version folder (`3.12.1`, `1.88-aarch64-apple-darwin`, `ruby-3.3.0`, `go1.22.1`) hold
/// what a pin asks for? A pin may be partial (`3.12`, `20`, `1.88`): the managers take the newest
/// installed match, so the caller keeps the newest folder that matches.
pub fn matches(pin: &str, folder: &str) -> bool {
    let core = |s: &str| -> String {
        let s = s.trim();
        for p in ["ruby-", "cpython-", "python-", "go", "v"] {
            if let Some(rest) = s.strip_prefix(p)
                && rest.starts_with(|c: char| c.is_ascii_digit())
            {
                return rest.to_string();
            }
        }
        s.to_string()
    };
    let (pin, folder) = (core(pin), core(folder));
    !pin.is_empty()
        && folder
            .strip_prefix(&pin)
            .is_some_and(|rest| rest.is_empty() || rest.starts_with(['.', '-', '+', '_']))
}

/// (language, version) pairs a file of this shape (its name, as in `PROJECT_FILES`) names.
fn parse(shape: &str, text: &str) -> Vec<(String, String)> {
    let quoted = |line: &str| -> Vec<String> {
        line.split('"')
            .skip(1)
            .step_by(2)
            .map(str::to_string)
            .collect()
    };
    let words = |lang: &str| -> Vec<(String, String)> {
        text.split_whitespace()
            .filter(|w| !w.starts_with('#'))
            .map(|w| (lang.to_string(), w.to_string()))
            .collect()
    };
    let value_of = |key: &str| -> Vec<String> {
        text.lines()
            .filter_map(|l| {
                let (k, v) = l.split_once('=')?;
                (k.trim() == key)
                    .then(|| quoted(v))
                    .filter(|q| !q.is_empty())
            })
            .flatten()
            .collect()
    };
    match shape {
        "rust-toolchain" if !text.contains("channel") => {
            words("rust").into_iter().take(1).collect()
        }
        "rust-toolchain" | "rust-toolchain.toml" => value_of("channel")
            .into_iter()
            .map(|v| ("rust".into(), v))
            .collect(),
        // rust-version is the oldest Rust the crate builds with: kept for checking that it does.
        "Cargo.toml" => value_of("rust-version")
            .into_iter()
            .map(|v| ("rust".into(), v))
            .collect(),
        "rustup settings" => {
            // default_toolchain, and every folder's override below [overrides].
            let mut out: Vec<String> = value_of("default_toolchain");
            if let Some((_, overrides)) = text.split_once("[overrides]") {
                let section = overrides.split("\n[").next().unwrap_or("");
                out.extend(
                    section
                        .lines()
                        .filter_map(|l| quoted(l.split_once('=')?.1).pop()),
                );
            }
            out.into_iter().map(|v| ("rust".into(), v)).collect()
        }
        ".python-version" => words("python"),
        ".ruby-version" => words("ruby"),
        ".nvmrc" | ".node-version" => words("node").into_iter().take(1).collect(),
        ".java-version" => words("java").into_iter().take(1).collect(),
        ".go-version" => words("go").into_iter().take(1).collect(),
        "go.mod" => text
            .lines()
            .filter_map(|l| l.trim().strip_prefix("toolchain "))
            .map(|v| ("go".into(), v.trim().to_string()))
            .collect(),
        // java=21.0.2-tem
        ".sdkmanrc" => text
            .lines()
            .filter(|l| !l.trim_start().starts_with('#'))
            .filter_map(|l| l.split_once('='))
            .map(|(k, v)| (lang_name(k.trim()), v.trim().to_string()))
            .collect(),
        // nodejs 20.11.1 18.19.0
        ".tool-versions" => text
            .lines()
            .map(|l| l.split('#').next().unwrap_or(""))
            .flat_map(|l| {
                let mut it = l.split_whitespace();
                let lang = it.next().map(lang_name).unwrap_or_default();
                it.map(move |v| (lang.clone(), v.to_string()))
            })
            .collect(),
        // [tools] node = "20", python = ["3.12", "3.11"]
        "mise.toml" | ".mise.toml" => {
            let Some((_, tools)) = text.split_once("[tools]") else {
                return Vec::new();
            };
            tools
                .split("\n[")
                .next()
                .unwrap_or("")
                .lines()
                .filter_map(|l| l.split_once('='))
                .flat_map(|(k, v)| {
                    let lang = lang_name(k.trim().trim_matches('"'));
                    quoted(v).into_iter().map(move |q| (lang.clone(), q))
                })
                .collect()
        }
        _ => Vec::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    /// Read as the walk would: shaped by the file's name.
    fn got(file: &str, text: &str) -> Vec<(String, String)> {
        parse(Path::new(file).file_name().unwrap().to_str().unwrap(), text)
    }

    fn pairs(v: &[(&str, &str)]) -> Vec<(String, String)> {
        v.iter().map(|(a, b)| ((*a).into(), (*b).into())).collect()
    }

    #[test]
    fn every_way_a_project_names_its_version_is_read() {
        assert_eq!(
            got("/p/rust-toolchain", "1.85.0\n"),
            pairs(&[("rust", "1.85.0")])
        );
        assert_eq!(
            got(
                "/p/rust-toolchain.toml",
                "[toolchain]\nchannel = \"nightly-2025-01-02\"\n"
            ),
            pairs(&[("rust", "nightly-2025-01-02")])
        );
        assert_eq!(
            got(
                "/p/Cargo.toml",
                "[package]\nname = \"x\"\nrust-version = \"1.88\"\n"
            ),
            pairs(&[("rust", "1.88")])
        );
        assert_eq!(
            got("/p/.python-version", "3.12.1\n3.11\n"),
            pairs(&[("python", "3.12.1"), ("python", "3.11")])
        );
        assert_eq!(
            got("/p/.ruby-version", "ruby-3.3.0\n"),
            pairs(&[("ruby", "ruby-3.3.0")])
        );
        assert_eq!(
            got("/p/.nvmrc", "v20.11.1\n"),
            pairs(&[("node", "v20.11.1")])
        );
        assert_eq!(
            got("/p/go.mod", "module x\n\ngo 1.22\ntoolchain go1.22.3\n"),
            pairs(&[("go", "go1.22.3")])
        );
        assert_eq!(
            got("/p/.sdkmanrc", "# made by sdk env init\njava=21.0.2-tem\n"),
            pairs(&[("java", "21.0.2-tem")])
        );
        assert_eq!(
            got(
                "/p/.tool-versions",
                "nodejs 20.1.0 18.0.0\ngolang 1.22.1 # pinned\n"
            ),
            pairs(&[("node", "20.1.0"), ("node", "18.0.0"), ("go", "1.22.1")])
        );
        assert_eq!(
            got(
                "/p/mise.toml",
                "[env]\nA = \"b\"\n[tools]\nnode = \"20\"\npython = [\"3.12\", \"3.11\"]\n[tasks]\nx = \"y\"\n"
            ),
            pairs(&[("node", "20"), ("python", "3.12"), ("python", "3.11")])
        );
        // A rust-version only says which Rust the crate supports, not one to keep, in a manifest
        // that has none.
        assert_eq!(got("/p/Cargo.toml", "[package]\nname = \"x\"\n"), vec![]);
    }

    #[test]
    fn the_managers_defaults_are_read() {
        assert_eq!(
            parse(
                "rustup settings",
                "default_toolchain = \"stable-aarch64-apple-darwin\"\n[overrides]\n\"/u/p\" = \"1.80-aarch64-apple-darwin\"\n"
            ),
            pairs(&[
                ("rust", "stable-aarch64-apple-darwin"),
                ("rust", "1.80-aarch64-apple-darwin")
            ])
        );
        let shape = |f: &str| DEFAULTS.iter().find(|(p, _)| p.ends_with(f)).unwrap().1;
        assert_eq!(
            parse(shape(".pyenv}/version"), "3.12.1\n"),
            pairs(&[("python", "3.12.1")])
        );
        assert_eq!(
            parse(shape(".rbenv}/version"), "3.3.0\n"),
            pairs(&[("ruby", "3.3.0")])
        );
    }

    #[test]
    fn a_pin_holds_the_folders_it_could_mean() {
        for (pin, folder) in [
            ("1.88", "1.88-aarch64-apple-darwin"),
            ("1.88", "1.88.0-aarch64-apple-darwin"),
            ("3.12", "3.12.1"),
            ("ruby-3.3.0", "3.3.0"),
            ("3.3.0", "ruby-3.3.0"),
            ("v20.11.1", "v20.11.1"),
            ("20", "20.11.1"),
            ("go1.22.3", "go1.22.3"),
            ("1.22.3", "go1.22.3"),
            ("3.12.1", "cpython-3.12.1-macos-aarch64-none"),
            ("21.0.2-tem", "21.0.2-tem"),
            (
                "nightly-2025-01-02",
                "nightly-2025-01-02-aarch64-apple-darwin",
            ),
        ] {
            assert!(matches(pin, folder), "{pin} should hold {folder}");
        }
        for (pin, folder) in [
            ("1.8", "1.88-aarch64-apple-darwin"),
            ("3.1", "3.12.1"),
            ("2", "20.11.1"),
            ("", "3.12.1"),
            ("21.0.2-tem", "21.0.2-zulu"),
        ] {
            assert!(!matches(pin, folder), "{pin} should not hold {folder}");
        }
    }
}
