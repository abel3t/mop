use crate::model::Safety;
use serde::Deserialize;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Kind {
    Path,
    Versions,
    EditorExtensions,
    Simulators,
    SimRuntimes,
    Docker,
    Homebrew,
    Orphans,
    /// Finds nothing itself: marks where the rules made in code go (the tools, one `ProjectBuilds`
    /// per project found in home, the pnpm store).
    Projects,
    ProjectBuilds,
    /// `pnpm store prune`, offered beside the node_modules that share its files.
    PnpmStore,
    /// Skipped while the app's updater runs.
    Sparkle,
    Ollama,
    Tools,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RuleDef {
    pub id: String,
    pub group: String,
    #[serde(default)]
    pub app: String,
    pub name: String,
    pub kind: Kind,
    #[serde(default)]
    pub note: String,
    /// Required in TOML (checked in `parse`): a rule that forgot it must not become `safe`.
    #[serde(default = "risky")]
    pub safety: Safety,
    #[serde(default)]
    pub paths: Vec<String>,
    #[serde(default)]
    pub exclude: Vec<String>,
    pub older_than_days: Option<u64>,
    /// Versions: how many to keep per name (1 when unset).
    pub keep: Option<usize>,
    /// Versions: a regex whose `name` capture groups the children (one group per JetBrains IDE) and
    /// whose `ver` capture, if any, is what they are sorted by. A child it does not match is left
    /// alone.
    pub version_regex: Option<String>,
    /// Versions: symlinks whose targets must never be removed (e.g. ~/.local/bin/claude).
    #[serde(default)]
    pub protect_links: Vec<String>,
    /// Versions: files whose text names a version to keep (nvm's `alias/default`: `20.10.0`, or an
    /// alias like `lts/iron` naming another file there, which is followed).
    #[serde(default)]
    pub keep_named_in: Vec<String>,
    /// Versions: the language whose versions projects pin (`.python-version`, `.tool-versions`…):
    /// one a project or the manager's default names is kept. `*`: the folder holding the versions
    /// names it (mise's `installs/node`).
    pub keep_pinned: Option<String>,
    pub min_size_mb: Option<u64>,
    #[serde(default)]
    pub disabled: bool,
    /// Takes what no other rule took or kept (`~/Library/Caches/*`): goes last whatever its place
    /// in the file.
    #[serde(default)]
    pub catch_all: bool,
    /// ProjectBuilds: the build folders found in the project.
    #[serde(skip)]
    pub found: Vec<crate::model::Build>,
}

fn risky() -> Safety {
    Safety::Risky
}

#[derive(Deserialize)]
struct RuleFile {
    #[serde(default)]
    rule: Vec<RuleDef>,
}

impl RuleDef {
    pub fn new(id: String, group: String, name: String, kind: Kind) -> Self {
        RuleDef {
            id,
            group,
            app: String::new(),
            name,
            kind,
            note: String::new(),
            safety: Safety::Caution,
            paths: Vec::new(),
            exclude: Vec::new(),
            older_than_days: None,
            keep: None,
            version_regex: None,
            protect_links: Vec::new(),
            keep_named_in: Vec::new(),
            keep_pinned: None,
            min_size_mb: None,
            disabled: false,
            catch_all: false,
            found: Vec::new(),
        }
    }
}

/// `a/{b,c}/d` -> [`a/b/d`, `a/c/d`]. Groups may repeat; nesting is not supported. Environment
/// variables (`${CARGO_HOME:-~/.cargo}`) are read first: one unset without a default leaves no path
/// at all. A path in `~/.cache` is also looked for in `$XDG_CACHE_HOME` when that is set: some
/// tools follow it, some (Puppeteer) do not.
pub fn expand_pattern(s: &str) -> Vec<String> {
    let Some(s) = crate::util::expand_env(s) else {
        return Vec::new();
    };
    let mut out = braces(&s);
    if let Some(rest) = s.strip_prefix("~/.cache/")
        && let Some(xdg) = std::env::var("XDG_CACHE_HOME")
            .ok()
            .filter(|v| !v.is_empty())
    {
        out.extend(braces(&format!("{}/{rest}", xdg.trim_end_matches('/'))));
    }
    out
}

fn braces(s: &str) -> Vec<String> {
    let Some(open) = s.find('{') else {
        return vec![s.to_string()];
    };
    let Some(close_rel) = s[open..].find('}') else {
        return vec![s.to_string()];
    };
    let close = open + close_rel;
    let (head, body, tail) = (&s[..open], &s[open + 1..close], &s[close + 1..]);
    body.split(',')
        .flat_map(|alt| braces(&format!("{head}{alt}{tail}")))
        .collect()
}

const DEFAULT_RULES: &str = include_str!("../rules.toml");

/// It is compiled in, and its tests parse it: a mistake in it fails `cargo test`, never a user's
/// scan.
pub(crate) fn parse_builtin() -> Vec<RuleDef> {
    parse(DEFAULT_RULES).unwrap_or_else(|e| panic!("rules.toml: {e}"))
}

/// A field set where it does nothing is an error, not silently ignored.
const FIELD_KINDS: &[(&str, &[Kind])] = &[
    (
        "paths",
        &[
            Kind::Path,
            Kind::Versions,
            Kind::EditorExtensions,
            Kind::Sparkle,
            Kind::Ollama,
        ],
    ),
    ("exclude", &[Kind::Path]),
    (
        "older_than_days",
        &[
            Kind::Path,
            Kind::Orphans,
            Kind::Simulators,
            Kind::SimRuntimes,
        ],
    ),
    ("keep", &[Kind::Versions]),
    ("version_regex", &[Kind::Versions]),
    ("protect_links", &[Kind::Versions]),
    ("keep_named_in", &[Kind::Versions]),
    ("keep_pinned", &[Kind::Versions]),
    (
        "min_size_mb",
        &[
            Kind::Path,
            Kind::Versions,
            Kind::EditorExtensions,
            Kind::Orphans,
            Kind::Sparkle,
            Kind::Ollama,
        ],
    ),
    ("catch_all", &[Kind::Path, Kind::Orphans]),
];

/// What `scan::pins` reads pins for.
const PINNED_LANGS: &[&str] = &["rust", "python", "ruby", "node", "java", "go", "*"];

const CODE_ONLY: &[Kind] = &[Kind::ProjectBuilds, Kind::PnpmStore, Kind::Tools];

fn parse(text: &str) -> Result<Vec<RuleDef>, String> {
    let f: RuleFile = toml::from_str(text).map_err(|e| e.to_string())?;
    // The same text as tables: which fields were written, defaults aside.
    let raw: toml::Table = toml::from_str(text).map_err(|e| e.to_string())?;
    let tables: Vec<&toml::Table> = raw
        .get("rule")
        .and_then(|r| r.as_array())
        .map(|a| a.iter().filter_map(|t| t.as_table()).collect())
        .unwrap_or_default();
    let mut ids = std::collections::HashSet::new();
    let mut projects = 0;
    for (r, t) in f.rule.iter().zip(tables) {
        let fail = |m: String| Err(format!("rule {}: {m}", r.id));
        let kind = t.get("kind").and_then(|k| k.as_str()).unwrap_or("");
        if !ids.insert(r.id.as_str()) {
            return fail("the id is used twice".into());
        }
        if CODE_ONLY.contains(&r.kind) {
            return fail(format!("kind {kind} is made in code, not written here"));
        }
        if r.kind == Kind::Projects {
            projects += 1;
            if let Some(k) = t.keys().find(|k| {
                !matches!(
                    k.as_str(),
                    "id" | "group" | "app" | "name" | "kind" | "note" | "disabled"
                )
            }) {
                return fail(format!("{k} does nothing for kind projects"));
            }
        } else if !t.contains_key("safety") {
            return fail("safety is required: safe, caution or risky".into());
        }
        for (field, kinds) in FIELD_KINDS {
            let wanted = kinds.contains(&r.kind);
            if t.contains_key(*field) && !wanted {
                return fail(format!("{field} does nothing for kind {kind}"));
            }
            if *field == "paths" && wanted && r.paths.is_empty() {
                return fail("paths is required for this kind".into());
            }
        }
        if let Some(l) = &r.keep_pinned
            && !PINNED_LANGS.contains(&l.as_str())
        {
            return fail(format!("keep_pinned is one of {}", PINNED_LANGS.join(", ")));
        }
        if let Some(re) = &r.version_regex {
            regex::Regex::new(re).map_err(|e| format!("rule {}: bad version_regex: {e}", r.id))?;
        }
    }
    if projects > 1 {
        return Err("only one rule may have kind projects".into());
    }
    Ok(f.rule)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_rules_parse() {
        let rules = parse(DEFAULT_RULES).unwrap();
        assert!(rules.len() > 30);
    }

    fn rule(body: &str) -> Result<Vec<RuleDef>, String> {
        parse(&format!(
            "[[rule]]\nid = \"r\"\ngroup = \"g\"\nname = \"n\"\n{body}"
        ))
    }

    #[test]
    fn a_rule_must_say_how_safe_it_is() {
        let e = rule("kind = \"path\"\npaths = [\"~/x\"]").unwrap_err();
        assert!(e.contains("safety is required"), "{e}");
        assert!(rule("kind = \"path\"\npaths = [\"~/x\"]\nsafety = \"safe\"").is_ok());
    }

    #[test]
    fn a_field_its_kind_ignores_is_an_error() {
        for body in [
            "kind = \"versions\"\npaths = [\"~/x\"]\nexclude = [\"~/x/y\"]",
            "kind = \"sparkle\"\npaths = [\"~/x\"]\nolder_than_days = 3",
            "kind = \"path\"\npaths = [\"~/x\"]\nkeep = 2",
            "kind = \"docker\"\npaths = [\"~/x\"]",
            "kind = \"homebrew\"\nmin_size_mb = 3",
        ] {
            let e = rule(&format!("{body}\nsafety = \"safe\"")).unwrap_err();
            assert!(e.contains("does nothing for kind"), "{body}: {e}");
        }
        let e = rule("kind = \"path\"\nsafety = \"safe\"").unwrap_err();
        assert!(e.contains("paths is required"), "{e}");
        let e = rule("kind = \"projects\"\nsafety = \"safe\"").unwrap_err();
        assert!(e.contains("safety does nothing for kind projects"), "{e}");
    }

    #[test]
    fn kinds_made_in_code_and_repeated_ids_are_refused() {
        for k in ["tools", "pnpm-store", "project-builds"] {
            let e = rule(&format!("kind = \"{k}\"\nsafety = \"safe\"")).unwrap_err();
            assert!(e.contains("made in code"), "{k}: {e}");
        }
        let one = "[[rule]]\nid = \"a\"\ngroup = \"g\"\nname = \"n\"\nkind = \"docker\"\nsafety = \"safe\"\n";
        let e = parse(&format!("{one}{one}")).unwrap_err();
        assert!(e.contains("used twice"), "{e}");
    }

    fn may_meet(a: &str, b: &str) -> bool {
        let (a, b) = (a.to_lowercase(), b.to_lowercase());
        let glob = |s: &str| s.contains(['*', '?', '[']);
        match (glob(&a), glob(&b)) {
            (false, false) => a == b,
            (true, false) => glob::Pattern::new(&a).is_ok_and(|p| p.matches(&b)),
            (false, true) => glob::Pattern::new(&b).is_ok_and(|p| p.matches(&a)),
            (true, true) => {
                let head = |s: &str| s.split(['*', '?', '[']).next().unwrap_or("").to_string();
                let tail = |s: &str| s.rsplit(['*', '?', ']']).next().unwrap_or("").to_string();
                let (ha, hb, ta, tb) = (head(&a), head(&b), tail(&a), tail(&b));
                (ha.starts_with(&hb) || hb.starts_with(&ha))
                    && (ta.ends_with(&tb) || tb.ends_with(&ta))
            }
        }
    }

    /// Settling overlaps does not depend on the rules' order, except when two rules offer the very
    /// same path: then the first wins. Make sure no two rules can.
    #[test]
    fn no_two_rules_can_offer_the_same_path() {
        // Catch-alls take only what is left. A versions rule's paths are the folders holding the
        // versions, not what it offers.
        let rules: Vec<RuleDef> = parse(DEFAULT_RULES)
            .unwrap()
            .into_iter()
            .filter(|r| !r.catch_all && r.kind != Kind::Versions)
            .collect();
        let pats = |r: &RuleDef| -> Vec<Vec<String>> {
            r.paths
                .iter()
                .flat_map(|p| expand_pattern(p))
                .map(|p| p.split('/').map(String::from).collect())
                .collect()
        };
        const NEVER_MEET: &[(&str, &str, &str)] = &[
            (
                "claude-code-scratch",
                "sparkle-updates",
                "Claude Code's CLI cache holds no Sparkle updates: it does not use Sparkle",
            ),
            (
                "jetbrains-caches",
                "sparkle-updates",
                "JetBrains IDEs update through their own updater or Toolbox, not Sparkle",
            ),
        ];
        let mut clashes = Vec::new();
        for (i, a) in rules.iter().enumerate() {
            for b in &rules[i + 1..] {
                if NEVER_MEET.iter().any(|(x, y, _)| a.id == *x && b.id == *y) {
                    continue;
                }
                for x in pats(a) {
                    for y in pats(b) {
                        if x.len() == y.len() && x.iter().zip(&y).all(|(p, q)| may_meet(p, q)) {
                            clashes.push(format!(
                                "{} {} <> {} {}",
                                a.id,
                                x.join("/"),
                                b.id,
                                y.join("/")
                            ));
                        }
                    }
                }
            }
        }
        assert!(clashes.is_empty(), "{clashes:#?}");
    }
}
