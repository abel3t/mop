use super::versions::version_key;
use crate::model::{Action, Item};
use crate::rules::RuleDef;
use crate::size;
use crate::util::{age_days, fmt_age, parse_rfc3339, run};
use serde_json::Value;
use std::collections::HashMap;
use std::path::Path;
use std::time::Duration;

fn simctl_json(args: &[&str]) -> Option<Value> {
    let out = run("xcrun", args, Duration::from_secs(60))?;
    if !out.ok {
        return None;
    }
    serde_json::from_str(&out.stdout).ok()
}

/// "com.apple.CoreSimulator.SimRuntime.iOS-26-5" -> "iOS 26.5"
fn pretty_runtime(id: &str) -> String {
    let tail = id.rsplit('.').next().unwrap_or(id);
    match tail.split_once('-') {
        Some((os, ver)) => format!("{os} {}", ver.replace('-', ".")),
        None => tail.to_string(),
    }
}

fn cmd(args: &[&str]) -> Action {
    Action::Command {
        program: "xcrun".into(),
        args: args.iter().map(|s| s.to_string()).collect(),
    }
}

pub fn simulators(rule: &RuleDef) -> Vec<Item> {
    let Some(v) = simctl_json(&["simctl", "list", "devices", "-j"]) else {
        return vec![];
    };
    let Some(devices) = v.get("devices").and_then(|d| d.as_object()) else {
        return vec![];
    };
    let min_age = rule.older_than_days.unwrap_or(30);
    let mut out = Vec::new();
    for (runtime, list) in devices {
        for d in list.as_array().into_iter().flatten() {
            let s = |k: &str| d.get(k).and_then(|x| x.as_str()).unwrap_or("");
            // A booted simulator is in use.
            if s("state") == "Booted" || s("udid").is_empty() {
                continue;
            }
            let available = d
                .get("isAvailable")
                .and_then(|x| x.as_bool())
                .unwrap_or(true);
            let last = parse_rfc3339(s("lastUsedAt"));
            let reason = if !available {
                "unavailable: its runtime is not installed".to_string()
            } else if let Some(t) = last {
                if age_days(t) < min_age {
                    continue;
                }
                format!("last used {}", fmt_age(Some(t)))
            } else {
                "never used".to_string()
            };
            // `dataPath` is `<device>/data`: the device folder holds it all.
            let data = Path::new(s("dataPath"));
            let dir = data.parent().unwrap_or(data);
            out.push(Item {
                label: format!("{} · {}", s("name"), pretty_runtime(runtime)),
                measured: Some(dir.to_path_buf()),
                size: size::size_of(dir),
                modified: last,
                detail: reason,
                action: cmd(&["simctl", "delete", s("udid")]),
                safety: rule.safety,
            });
        }
    }
    out
}

pub fn runtimes(rule: &RuleDef) -> Vec<Item> {
    let Some(v) = simctl_json(&["simctl", "runtime", "list", "-j"]) else {
        return vec![];
    };
    let Some(map) = v.as_object() else {
        return vec![];
    };
    let mut users: HashMap<String, usize> = HashMap::new();
    if let Some(devs) = simctl_json(&["simctl", "list", "devices", "-j"])
        && let Some(obj) = devs.get("devices").and_then(|d| d.as_object())
    {
        for (rt, list) in obj {
            users.insert(rt.clone(), list.as_array().map_or(0, |a| a.len()));
        }
    }
    let mut by_platform: HashMap<String, Vec<&Value>> = HashMap::new();
    for rt in map.values() {
        let p = rt
            .get("platformIdentifier")
            .and_then(|x| x.as_str())
            .unwrap_or("?");
        by_platform.entry(p.to_string()).or_default().push(rt);
    }
    let mut out = Vec::new();
    for (_, mut rts) in by_platform {
        let ver = |r: &Value| version_key(r.get("version").and_then(|x| x.as_str()).unwrap_or(""));
        rts.sort_by_key(|r| std::cmp::Reverse(ver(r)));
        // The newest runtime of each platform is never offered.
        for rt in rts.into_iter().skip(1) {
            let s = |k: &str| rt.get(k).and_then(|x| x.as_str()).unwrap_or("");
            if rt.get("deletable").and_then(|x| x.as_bool()) == Some(false)
                || s("identifier").is_empty()
            {
                continue;
            }
            let n = users.get(s("runtimeIdentifier")).copied().unwrap_or(0);
            let last = parse_rfc3339(s("lastUsedAt"));
            // Still in use recently: not a candidate even if a newer one exists.
            if let (Some(days), Some(t)) = (rule.older_than_days, last)
                && age_days(t) < days
            {
                continue;
            }
            out.push(Item {
                label: format!(
                    "{} ({})",
                    pretty_runtime(s("runtimeIdentifier")),
                    s("build")
                ),
                measured: None,
                size: rt.get("sizeBytes").and_then(|x| x.as_u64()).unwrap_or(0),
                modified: last,
                detail: format!(
                    "{n} simulator(s) use it (they become unavailable) · last used {}",
                    fmt_age(last)
                ),
                action: cmd(&["simctl", "runtime", "delete", s("identifier")]),
                safety: rule.safety,
            });
        }
    }
    out
}

#[cfg(test)]
mod tests {
    #[test]
    fn runtime_names() {
        assert_eq!(
            super::pretty_runtime("com.apple.CoreSimulator.SimRuntime.iOS-26-5"),
            "iOS 26.5"
        );
        assert_eq!(
            super::pretty_runtime("com.apple.CoreSimulator.SimRuntime.watchOS-11-0"),
            "watchOS 11.0"
        );
    }
}
