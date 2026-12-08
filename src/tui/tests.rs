/// Renders real screens into a buffer for eyeballing layout. Reads the real disk, deletes nothing:
/// `cargo test snapshot -- --ignored --nocapture`
mod snapshot {
    use crate::tui::*;
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;

    fn dump(term: &Terminal<TestBackend>, title: &str) {
        let buf = term.backend().buffer();
        let w = buf.area.width as usize;
        println!("\n===== {title} =====");
        for row in buf.content.chunks(w) {
            let line: String = row.iter().map(|c| c.symbol()).collect();
            println!("{}", line.trim_end());
        }
    }

    fn key(c: KeyCode) -> KeyEvent {
        KeyEvent::new(c, KeyModifiers::NONE)
    }

    #[test]
    #[ignore = "scans this machine (reads ~/.claude) to print a screen: run by hand with --ignored --nocapture"]
    fn snapshot() {
        let mut term = Terminal::new(TestBackend::new(130, 36)).unwrap();
        let home = home::HomeView::default();
        term.draw(|f| home.draw(f)).unwrap();
        dump(&term, "home");

        let mut scan = findings::FindingsView::new();
        for _ in 0..600 {
            scan.update();
            std::thread::sleep(Duration::from_millis(50));
        }
        term.draw(|f| scan.draw(f, 0)).unwrap();
        dump(&term, "scan");
        for k in [KeyCode::Enter, KeyCode::Enter, KeyCode::Down] {
            scan.on_key(key(k));
        }
        term.draw(|f| scan.draw(f, 0)).unwrap();
        dump(&term, "scan: expanded first finding, cursor on item");
        scan.on_key(key(KeyCode::Up));
        scan.on_key(key(KeyCode::Up));
        scan.on_key(key(KeyCode::Up));
        scan.on_key(key(KeyCode::Up));
        scan.on_key(key(KeyCode::Up));
        term.draw(|f| scan.draw(f, 0)).unwrap();
        dump(&term, "scan: up past the top wraps to the bottom");
        scan.on_key(key(KeyCode::Char('d')));
        term.draw(|f| scan.draw(f, 0)).unwrap();
        dump(&term, "scan: delete confirm (cancelled next)");
        scan.on_key(key(KeyCode::Char('n')));

        let mut un = uninstall::UninstallView::new();
        for _ in 0..60 {
            un.update();
            std::thread::sleep(Duration::from_millis(50));
        }
        for c in "/code".chars() {
            un.on_key(key(KeyCode::Char(c)));
        }
        un.on_key(key(KeyCode::Enter));
        term.draw(|f| un.draw(f, 0)).unwrap();
        dump(&term, "uninstall filtered");
        un.on_key(key(KeyCode::Enter));
        term.draw(|f| un.draw(f, 0)).unwrap();
        dump(&term, "uninstall review (nothing deleted)");
    }
}

/// The confirm modal is the only way into `delete::execute`: nothing may run until the user presses
/// `y`.
mod confirm {
    use crate::tui::*;
    use std::path::PathBuf;

    fn key(c: KeyCode) -> KeyEvent {
        KeyEvent::new(c, KeyModifiers::NONE)
    }

    #[test]
    fn a_deletion_that_stops_without_a_report_keeps_every_item() {
        let (d, _) = tripwire("stopped");
        let mut d = d;
        let (tx, rx) = mpsc::channel::<ExecMsg>();
        drop(tx); // the deleting thread died
        d.state = DState::Running {
            rx,
            i: 0,
            n: d.items.len(),
            label: String::new(),
        };
        d.update();
        match &d.state {
            DState::Done(r) => {
                assert_eq!(r.failures.len(), d.items.len());
                assert!(r.failures[0].error.contains("stopped while deleting"));
            }
            _ => panic!("expected a report"),
        }
    }

    /// A deleter whose only item creates `marker` when it runs.
    fn tripwire(tag: &str) -> (Deleter, PathBuf) {
        let marker =
            std::env::temp_dir().join(format!("mop-test-confirm-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_file(&marker);
        let item = Item {
            label: "tripwire".into(),
            measured: None,
            size: 1,
            modified: None,
            detail: String::new(),
            action: crate::model::Action::Command {
                program: "/usr/bin/touch".into(),
                args: vec![marker.to_string_lossy().into()],
            },
            safety: Safety::Safe,
        };
        (Deleter::new(vec![item], None), marker)
    }

    fn wait_done(d: &mut Deleter) {
        for _ in 0..200 {
            d.update();
            if matches!(d.state, DState::Done(_)) {
                return;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        panic!("deletion did not finish");
    }

    #[test]
    fn other_keys_do_nothing() {
        let (mut d, marker) = tripwire("other");
        for k in [
            KeyCode::Enter,
            KeyCode::Char(' '),
            KeyCode::Char('d'),
            KeyCode::Char('a'),
            KeyCode::Char('s'),
            KeyCode::Tab,
            KeyCode::Up,
            KeyCode::Down,
            KeyCode::Backspace,
        ] {
            assert!(matches!(d.on_key(key(k)), DeleterOut::Pending), "{k:?}");
            assert!(matches!(d.state, DState::Confirm), "{k:?} left the confirm");
        }
        std::thread::sleep(Duration::from_millis(100));
        assert!(!marker.exists(), "nothing may run before `y`");
    }

    #[test]
    fn n_esc_and_q_cancel_without_running() {
        for k in [
            KeyCode::Char('n'),
            KeyCode::Char('N'),
            KeyCode::Esc,
            KeyCode::Char('q'),
        ] {
            let (mut d, marker) = tripwire("cancel");
            assert!(matches!(d.on_key(key(k)), DeleterOut::Cancelled), "{k:?}");
            std::thread::sleep(Duration::from_millis(50));
            assert!(!marker.exists(), "{k:?} must not run anything");
        }
    }

    #[test]
    fn y_runs_then_reports() {
        for k in [KeyCode::Char('y'), KeyCode::Char('Y')] {
            let (mut d, marker) = tripwire("yes");
            assert!(matches!(d.on_key(key(k)), DeleterOut::Pending));
            // Keys pressed while it runs are ignored, never a second run.
            assert!(matches!(
                d.on_key(key(KeyCode::Char('y'))),
                DeleterOut::Pending
            ));
            wait_done(&mut d);
            assert!(marker.exists());
            match d.on_key(key(KeyCode::Enter)) {
                DeleterOut::Finished(r) => {
                    assert_eq!(r.done, 1);
                    assert!(r.failures.is_empty());
                }
                _ => panic!("expected the report"),
            }
            std::fs::remove_file(marker).unwrap();
        }
    }

    #[test]
    fn confirm_fits_its_content() {
        use ratatui::Terminal;
        use ratatui::backend::TestBackend;
        let items: Vec<Item> = [
            ("/Applications/OrcaSlicer.app", 783_000_000),
            ("~/Library/Application Support/OrcaSlicer", 5_000_000),
            (
                "~/Library/Preferences/com.orcaslicer.OrcaSlicer.plist",
                4_100,
            ),
            ("~/Library/WebKit/com.orcaslicer.OrcaSlicer", 291_000),
        ]
        .into_iter()
        .map(|(l, size)| Item {
            label: l.into(),
            measured: None,
            size,
            modified: None,
            detail: String::new(),
            action: crate::model::Action::Delete(l.into()),
            safety: Safety::Caution,
        })
        .collect();
        let d = Deleter::new(items, None);
        let mut term = Terminal::new(TestBackend::new(160, 30)).unwrap();
        term.draw(|f| d.draw(f, 0)).unwrap();
        let rows: Vec<String> = term
            .backend()
            .buffer()
            .content
            .chunks(160)
            .map(|r| {
                r.iter()
                    .map(|c| c.symbol())
                    .collect::<String>()
                    .trim()
                    .to_string()
            })
            .filter(|l| !l.is_empty())
            .collect();
        println!("{}", rows.join("\n"));
        assert!(rows[0].starts_with("╭ Delete 4 items · 788 MB?"));
        // The size sits right after the longest path, not across the screen.
        let plist = rows.iter().find(|l| l.contains(".plist")).unwrap();
        assert!(plist.contains(".plist  "), "{plist}");
        assert!(rows.iter().all(|l| l.chars().count() < 80), "too wide");
    }

    #[test]
    fn confirm_lists_items_and_warns_about_risky_ones() {
        use ratatui::Terminal;
        use ratatui::backend::TestBackend;
        let mut items = Vec::new();
        for (i, s) in [Safety::Safe, Safety::Risky, Safety::Risky]
            .into_iter()
            .enumerate()
        {
            items.push(Item {
                label: format!("item-{i}"),
                measured: None,
                size: 1_000_000,
                modified: None,
                detail: String::new(),
                action: crate::model::Action::Delete(format!("/nonexistent/{i}").into()),
                safety: s,
            });
        }
        let d = Deleter::new(items, Some("Foo is running".into()));
        let mut term = Terminal::new(TestBackend::new(120, 30)).unwrap();
        term.draw(|f| d.draw(f, 0)).unwrap();
        let buf = term.backend().buffer();
        let text: String = buf.content.iter().map(|c| c.symbol()).collect();
        for want in [
            "Delete 3 items · 3.0 MB?",
            "item-0",
            "item-2",
            "2 risky items may hold your data",
            "Foo is running",
            "Cannot be undone",
        ] {
            assert!(text.contains(want), "missing {want:?}");
        }
    }
}
