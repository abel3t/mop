use super::*;
use ratatui::crossterm::event::KeyModifiers;

fn key(c: KeyCode) -> KeyEvent {
    KeyEvent::new(c, KeyModifiers::NONE)
}

fn finding(rule: &str, group: &str, size: u64) -> Finding {
    Finding {
        rule_id: rule.into(),
        group: group.into(),
        app: String::new(),
        name: rule.into(),
        note: String::new(),
        safety: Safety::Safe,
        items: vec![Item {
            label: rule.into(),
            measured: None,
            size,
            modified: None,
            detail: String::new(),
            action: Action::Command {
                program: "/usr/bin/true".into(),
                args: vec![rule.into()],
            },
            safety: Safety::Safe,
        }],
    }
}

#[test]
fn findings_arriving_while_confirming_do_not_shift_what_is_deleted() {
    let (tx, rx) = mpsc::channel();
    let mut v = FindingsView::blank(rx, vec!["First".into(), "G".into()], None);
    tx.send(Msg::Finding(finding("small", "G", 10))).unwrap();
    v.update();
    v.on_key(key(KeyCode::Enter)); // into the group, onto its finding
    v.on_key(key(KeyCode::Enter)); // into the finding, onto its item
    v.on_key(key(KeyCode::Char(' ')));
    v.on_key(key(KeyCode::Char('d')));
    assert!(v.deleter.is_some(), "the confirm is open");
    // While the dialog is open: a bigger finding sorts ahead in the same group, and a new group
    // is inserted ahead of it.
    tx.send(Msg::Finding(finding("big", "G", 1000))).unwrap();
    tx.send(Msg::Finding(finding("other", "First", 5))).unwrap();
    tx.send(Msg::Done).unwrap();
    v.update();
    v.on_key(key(KeyCode::Char('y')));
    for _ in 0..100 {
        v.update();
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    v.on_key(key(KeyCode::Char('x'))); // dismiss the report
    let left: Vec<&str> = v
        .groups
        .iter()
        .flat_map(|g| &g.findings)
        .map(|f| f.f.rule_id.as_str())
        .collect();
    assert_eq!(left, ["big", "other"]);
}

#[test]
fn nothing_is_picked_that_is_not_on_screen() {
    let mut v = FindingsView::from_findings(vec![two("a", "G"), two("b", "H")]);
    let picked = |v: &FindingsView| -> usize {
        v.groups
            .iter()
            .flat_map(|g| &g.findings)
            .map(|f| f.checked.iter().filter(|c| **c).count())
            .sum()
    };
    // On groups and on rules, every way to pick picks nothing: space opens instead.
    for k in ['a', 's'] {
        v.on_key(key(KeyCode::Char(k)));
    }
    assert_eq!(picked(&v), 0);
    v.on_key(key(KeyCode::Char(' ')));
    assert_eq!(v.breadcrumb(), "Scan › G");
    v.on_key(key(KeyCode::Char('a')));
    v.on_key(key(KeyCode::Char(' ')));
    assert_eq!(picked(&v), 0);
    assert_eq!(v.breadcrumb(), "Scan › G › a");
    // Among items on screen: space picks one, `a` the ones shown, and only them.
    v.on_key(key(KeyCode::Char(' ')));
    assert_eq!(picked(&v), 1);
    v.on_key(key(KeyCode::Char('a')));
    assert_eq!(picked(&v), 2);
    v.on_key(key(KeyCode::Char('n')));
    assert_eq!(picked(&v), 0);
}

fn two(rule: &str, group: &str) -> Finding {
    let mut f = finding(rule, group, 50);
    let mut b = f.items[0].clone();
    b.label = format!("{rule}-b");
    b.size = 20;
    f.items.push(b);
    f
}

#[test]
fn one_level_at_a_time_and_back_to_where_you_were() {
    let mut v = FindingsView::from_findings(vec![
        finding("alone", "Small", 10),
        two("x", "Big"),
        two("y", "Big"),
    ]);
    assert_eq!(v.rows, [Row::Group(0), Row::Group(1)]);
    assert_eq!(v.groups[0].name, "Big");
    assert_eq!(v.breadcrumb(), "Scan");
    v.on_key(key(KeyCode::Right));
    assert_eq!(v.breadcrumb(), "Scan › Big");
    assert_eq!(v.rows.len(), 2, "Big's two findings");
    v.on_key(key(KeyCode::Down));
    v.on_key(key(KeyCode::Enter));
    assert_eq!(v.breadcrumb(), "Scan › Big › y");
    assert!(matches!(v.rows[..], [Row::Item(..), Row::Item(..)]));
    // Selecting an item marks its finding and group as partly chosen.
    v.on_key(key(KeyCode::Char(' ')));
    v.on_key(key(KeyCode::Left));
    assert_eq!(v.breadcrumb(), "Scan › Big");
    assert_eq!(v.nav.cursor, 1, "back on the finding that was opened");
    v.on_key(key(KeyCode::Esc));
    assert_eq!(v.breadcrumb(), "Scan");
    assert_eq!(v.nav.cursor, 0, "back on Big");
    assert_eq!(v.selected().1, 1);
    assert!(matches!(v.on_key(key(KeyCode::Esc)), Nav::Home));
}

#[test]
fn a_project_row_names_the_folders_it_offers() {
    let mut f = two("build:~/code/shop", "Projects");
    f.name = "shop".into();
    f.app = "~/code".into();
    f.items[0].label = "build".into();
    f.items[1].label = ".dart_tool".into();
    let mut v = FindingsView::from_findings(vec![f]);
    v.on_key(key(KeyCode::Enter));
    let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(110, 12)).unwrap();
    term.draw(|fr| v.draw(fr, 0)).unwrap();
    let text: String = term
        .backend()
        .buffer()
        .content
        .iter()
        .map(|c| c.symbol())
        .collect();
    assert!(text.contains("▸ shop  build · .dart_tool"), "{text}");
}

#[test]
fn a_level_emptied_by_deleting_gives_way_to_the_one_above() {
    let mut v = FindingsView::from_findings(vec![finding("a", "G", 10), finding("b", "H", 5)]);
    v.on_key(key(KeyCode::Enter));
    v.on_key(key(KeyCode::Enter));
    assert_eq!(v.breadcrumb(), "Scan › G › a");
    v.groups.retain(|g| g.name != "G");
    v.rebuild();
    assert_eq!(v.breadcrumb(), "Scan");
    assert_eq!(v.rows, [Row::Group(0)]);
}

/// The screen shown in the README, drawn from sample findings:
/// `cargo test readme_screen -- --ignored --nocapture`
mod readme {
    use super::*;
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;
    use ratatui::crossterm::event::KeyModifiers;
    use std::path::PathBuf;

    fn item(path: &str, gb: f64, detail: &str, safety: Safety) -> Item {
        let p = PathBuf::from(path.replacen('~', "/Users/you", 1));
        Item {
            label: path.into(),
            measured: None,
            #[expect(
                clippy::cast_possible_truncation,
                clippy::cast_sign_loss,
                reason = "test sizes in GB"
            )]
            size: (gb * 1e9) as u64,
            modified: None,
            detail: detail.into(),
            action: Action::Delete(p),
            safety,
        }
    }

    fn finding(group: &str, name: &str, safety: Safety, items: Vec<Item>) -> Finding {
        Finding {
            rule_id: name.into(),
            group: group.into(),
            app: String::new(),
            name: name.into(),
            note: String::new(),
            safety,
            items,
        }
    }

    #[test]
    #[ignore = "prints the screen shown in README.md: cargo test readme_screen -- --ignored --nocapture"]
    fn readme_screen() {
        use Safety::*;
        let v = vec![
            finding(
                "Xcode & mobile",
                "DerivedData (Xcode build output)",
                Safe,
                vec![
                    item(
                        "~/Library/Developer/Xcode/DerivedData/App-abc",
                        9.8,
                        "",
                        Safe,
                    ),
                    item(
                        "~/Library/Developer/Xcode/DerivedData/Old-def",
                        4.1,
                        "",
                        Safe,
                    ),
                ],
            ),
            finding(
                "Xcode & mobile",
                "Simulators not used in 90 days",
                Caution,
                vec![item(
                    "~/Library/Developer/CoreSimulator/Devices/iPhone 13",
                    6.2,
                    "",
                    Caution,
                )],
            ),
            finding(
                "Projects",
                "Build output in ~/Projects",
                Safe,
                vec![
                    item(
                        "~/Projects/shop/node_modules",
                        2.4,
                        "not touched for 4 months",
                        Safe,
                    ),
                    item(
                        "~/Projects/api/target",
                        7.9,
                        "not touched for 2 months",
                        Safe,
                    ),
                ],
            ),
            finding(
                "AI tools",
                "Old Claude Code versions",
                Safe,
                vec![item("~/.local/share/claude/versions/2.1.80", 0.2, "", Safe)],
            ),
            finding(
                "CLI tools",
                "Installed by hand (curl | sh, downloads)",
                Caution,
                vec![item(
                    "~/.oldtool",
                    1.3,
                    "never run from your shell (history covers 210 days)",
                    Caution,
                )],
            ),
        ];
        let mut s = FindingsView::from_findings(v);
        let mut term = Terminal::new(TestBackend::new(100, 16)).unwrap();
        for keys in [
            &[][..],
            &[KeyCode::Enter],
            &[KeyCode::Enter, KeyCode::Char(' ')],
        ] {
            for k in keys {
                s.on_key(KeyEvent::new(*k, KeyModifiers::NONE));
            }
            term.draw(|f| s.draw(f, 0)).unwrap();
            let buf = term.backend().buffer();
            for row in buf.content.chunks(buf.area.width as usize) {
                let line: String = row.iter().map(|c| c.symbol()).collect();
                println!("{}", line.trim_end());
            }
        }
    }
}
