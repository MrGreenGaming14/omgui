use super::*;

/// Editor tabs, the transient kind the root leaves out of saved layouts.
fn editor(tab: &str) -> bool { tab.starts_with("editor:") }

fn s(tabs: &[&str]) -> Vec<String> {
    tabs.iter().map(|t| t.to_string()).collect()
}

fn stack(tabs: &[&str], active: usize) -> Tile {
    Tile::Stack { tabs: s(tabs), active }
}

fn placement_of(tiles: &Tiles, pane: Pane) -> Placement {
    placement(tiles.grid.layout(), pane).unwrap()
}
fn mk_layout(main: Tile) -> Layout {
    Layout { main, hidden: Vec::new(), windows: Vec::new() }
}

fn split_tile(axis: Axis, ratio: f32, a: Tile, b: Tile) -> Tile {
    Tile::Split { split: axis, ratio, a: Box::new(a), b: Box::new(b) }
}

fn hidden(tabs: &[&str], active: usize, beside: &str, axis: Axis, after: bool, ratio: f32) -> HiddenStack {
    HiddenStack {
        tabs: s(tabs),
        active,
        beside: beside.to_owned(),
        beside_end: None,
        axis,
        after,
        ratio,
    }
}

#[test]
fn load_sanitizes_and_reports_first_duplicate() {

    // the default layout round-trips verbatim
    assert_eq!(Tiles::from_layout(&Layout::default()).to_layout(editor), Layout::default());
    let layout = mk_layout(split_tile(
        Axis::Row,
        2.0,
        stack(&["sidebar", "sidebar"], 0),
        split_tile(Axis::Column, 0.0, stack(&["nope"], 0), stack(&[], 0)),
    ));
    let mut tiles = Tiles::from_layout(&layout);
    assert_eq!(tiles.take_duplicates(), s(&["sidebar"]));
    assert_eq!(
        tiles.to_layout(editor),
        Layout {
            main: Tile::Split {
                split: Axis::Row,
                ratio: 0.95,
                a: Box::new(stack(&["sidebar"], 0)),
                b: Box::new(stack(&["nope"], 0)),
            },
            hidden: Vec::new(),
            windows: Vec::new(),
        }
    );
    // all-empty layout falls back to a chat stack
    let layout = mk_layout(stack(&[], 0));
    let tiles = Tiles::from_layout(&layout);
    assert!(tiles.contains("chat"));
    // dedup keeps the first occurrence and clamps active to the kept tabs
    let layout = Layout {
        main: Tile::Stack { tabs: s(&["a", "b", "a"]), active: 2 },
        hidden: vec![hidden(&["c", "c", "d"], 5, "a", Axis::Row, true, 3.0)],
        windows: Vec::new(),
    };
    let mut tiles = Tiles::from_layout(&layout);
    assert_eq!(tiles.take_duplicates(), s(&["a", "c"]));
    assert_eq!(tiles.hidden.len(), 1);
    assert_eq!(tiles.hidden[0].tabs, s(&["c", "d"]));
    assert_eq!(tiles.hidden[0].active, 1);
    assert_eq!(tiles.hidden[0].ratio, 0.95);
    let pane = *tiles.grid.panes.keys().next().unwrap();
    assert_eq!(tiles.grid.get(pane).unwrap().tabs, s(&["a", "b"]));
    assert_eq!(tiles.grid.get(pane).unwrap().active, 0);
}
#[test]
fn window_rows_dedup_keep_first_and_inline_placeholder() {
    let layout = Layout {
        main: stack(&["files", "chat"], 0),
        hidden: vec![hidden(&["diff"], 0, "chat", Axis::Row, true, 0.5)],
        windows: vec![
            // duplicate rows with distinct sizes: only the first survives
            WindowTab { tab: "diff".to_owned(), width: 320.0, height: 240.0 },
            WindowTab { tab: "diff".to_owned(), width: 640.0, height: 480.0 },
            // the same tab also sits inline in the grid: an intentional placeholder window dedup must not touch
            WindowTab { tab: "files".to_owned(), width: 800.0, height: 600.0 },
            // unrelated window values survive verbatim
            WindowTab { tab: "term".to_owned(), width: 500.0, height: 400.0 },
        ],
    };
    let mut tiles = Tiles::from_layout(&layout);
    assert_eq!(tiles.take_duplicates(), s(&["diff"]));
    assert_eq!(
        tiles.to_layout(editor),
        Layout {
            main: stack(&["files", "chat"], 0),
            hidden: layout.hidden.clone(),
            windows: vec![
                WindowTab { tab: "diff".to_owned(), width: 320.0, height: 240.0 },
                WindowTab { tab: "files".to_owned(), width: 800.0, height: 600.0 },
                WindowTab { tab: "term".to_owned(), width: 500.0, height: 400.0 },
            ],
        }
    );
    // the sanitized layout round-trips idempotently
    let saved = tiles.to_layout(editor);
    let mut reloaded = Tiles::from_layout(&saved);
    assert_eq!(reloaded.take_duplicates(), Vec::<String>::new());
    assert_eq!(reloaded.to_layout(editor), saved);
}

#[test]
fn open_docks_into_focused_eligible_stack_or_splits_chat() {
    let mut tiles = Tiles::default();
    let dock = tiles.dock().unwrap();
    tiles.open("jobs", true);
    assert_eq!(tiles.find("jobs").unwrap().0, dock);
    assert_eq!(tiles.grid.get(dock).unwrap().active, 4);

    let mut tiles = Tiles::from_layout(&mk_layout(stack(&["chat"], 0)));
    tiles.open("jobs", true);
    assert!(tiles.contains("jobs"));
    let (jobs, _) = tiles.find("jobs").unwrap();
    let (chat, _) = tiles.find("chat").unwrap();
    assert_ne!(jobs, chat);
    assert_eq!(tiles.grid.len(), 2);
    let p = placement_of(&tiles, jobs);
    assert_eq!(p.axis, GridAxis::Vertical);
    assert_eq!(p.after, true);
    assert!((p.ratio - 0.70).abs() < 1e-6);
    // focusing an eligible stack makes it the dock
    tiles.add(chat, "files", Some(Direction::Down));
    let files = tiles.find("files").unwrap().0;
    tiles.focus_pane(files);
    assert_eq!(tiles.dock(), Some(files));
    tiles.open("harnesses", true);
    let (harnesses, idx) = tiles.find("harnesses").unwrap();
    assert_eq!(harnesses, files);
    assert_eq!(tiles.grid.get(files).unwrap().active, idx);
    assert_eq!(tiles.grid.len(), 3);
    // opening an already-visible tab never duplicates it
    tiles.open("harnesses", false);
    assert_eq!(tiles.find("harnesses").unwrap().0, files);
    assert_eq!(tiles.grid.len(), 3);
    // opening without activation keeps the dock's active tab
    let before = tiles.grid.get(files).unwrap().active;
    tiles.open("peers", false);
    assert!(tiles.contains("peers"));
    assert_eq!(tiles.grid.get(files).unwrap().active, before);
    assert_eq!(tiles.grid.len(), 3);
    tiles.toggle_maximize(chat);
    tiles.open("harnesses", true);
    assert_eq!(tiles.grid.maximized(), None);
    tiles.close(files, 2);
    tiles.close(files, 1);
    tiles.close(files, 0);
    assert_eq!(tiles.dock(), Some(jobs));
}

#[test]
fn toggle_dock_hides_and_restores_same_side_ratio() {
    let before = mk_layout(split_tile(Axis::Column, 0.23, stack(&["files", "tools"], 1), stack(&["chat"], 0)));
    let nested = mk_layout(split_tile(
        Axis::Row, 0.5, stack(&["chat"], 0),
        split_tile(Axis::Row, 0.45, stack(&["files", "tools"], 0),
            split_tile(Axis::Column, 0.6, stack(&["diff"], 0), stack(&["terminal"], 0))),
    ));
    for (layout, end) in [(Layout::default(), None), (before.clone(), None), (nested, Some("terminal"))] {
        let mut tiles = Tiles::from_layout(&layout);
        tiles.focus_pane(tiles.find("files").unwrap().0);
        tiles.toggle_dock();
        assert!(!tiles.contains("files"));
        let saved = tiles.to_layout(editor);
        assert_eq!(saved.hidden.len(), 1);
        assert_eq!(saved.hidden[0].beside_end.as_deref(), end);
        let mut reloaded = Tiles::from_layout(&saved);
        reloaded.toggle_dock();
        assert_eq!(reloaded.to_layout(editor), layout);
    }

    let mut tiles = Tiles::from_layout(&before);
    tiles.toggle_dock();
    tiles.open("files", true);
    tiles.toggle_dock();
    assert!(tiles.rendered("files") && tiles.rendered("tools"));
}

#[test]
fn add_splits_on_the_requested_side() {
    for (side, axis, after) in [
        (Direction::Left, GridAxis::Vertical, false),
        (Direction::Right, GridAxis::Vertical, true),
        (Direction::Up, GridAxis::Horizontal, false),
        (Direction::Down, GridAxis::Horizontal, true),
    ] {
        let mut tiles = Tiles::from_layout(&mk_layout(stack(&["chat"], 0)));
        let (chat, _) = tiles.find("chat").unwrap();
        tiles.add(chat, "files", Some(side));
        let (files, _) = tiles.find("files").unwrap();
        assert_ne!(files, chat);
        assert_eq!(tiles.focus, Some(files));
        assert_eq!(tiles.grid.adjacent(chat, side), Some(files), "{side:?}");
        let p = placement_of(&tiles, files);
        assert_eq!((p.axis, p.after), (axis, after), "{side:?}");
    }
}

#[test]
fn close_adjusts_active_and_prunes_stale_state() {
    let layout = mk_layout(stack(&["a", "b", "c"], 2));
    let mut tiles = Tiles::from_layout(&layout);
    let pane = tiles.find("a").unwrap().0;
    tiles.menu = Some((pane, Edit::Split(Direction::Right)));
    assert!(tiles.can_close(pane));
    assert_eq!(tiles.close(pane, 0), Some("a".to_owned()));
    assert_eq!(tiles.grid.get(pane).unwrap().tabs, s(&["b", "c"]));
    assert_eq!(tiles.grid.get(pane).unwrap().active, 1);
    assert_eq!(tiles.close(pane, 99), None);
    assert_eq!(tiles.close(pane, 1), Some("c".to_owned()));
    assert_eq!(tiles.grid.get(pane).unwrap().tabs, s(&["b"]));
    assert_eq!(tiles.grid.get(pane).unwrap().active, 0);
    // menu survives closing tabs while the pane stays open
    assert_eq!(tiles.menu, Some((pane, Edit::Split(Direction::Right))));
    // the last remaining pane cannot be emptied
    assert_eq!(tiles.close(pane, 0), None);
    assert!(tiles.contains("b"));

    // closing panes prunes stale focus/menu/dock state
    let layout = mk_layout(split_tile(Axis::Row, 0.5, stack(&["a"], 0), stack(&["b"], 0)));
    let mut tiles = Tiles::from_layout(&layout);
    let a = tiles.find("a").unwrap().0;
    let b = tiles.find("b").unwrap().0;
    tiles.focus_pane(a);
    tiles.menu = Some((a, Edit::Add));
    assert_eq!(tiles.close(a, 0), Some("a".to_owned()));
    assert!(!tiles.contains("a"));
    assert_eq!(tiles.focus, Some(b));
    assert!(tiles.menu.is_none());
    assert_eq!(tiles.dock(), Some(b));
    assert_eq!(tiles.close(b, 0), None);
}

#[test]
fn rendered_tracks_active_tab_and_maximize_shadowing() {
    let layout = mk_layout(split_tile(Axis::Row, 0.5, stack(&["sidebar"], 0), stack(&["chat", "jobs"], 0)));
    let mut tiles = Tiles::from_layout(&layout);
    let (chat, _) = tiles.find("chat").unwrap();
    let (sidebar, _) = tiles.find("sidebar").unwrap();
    // the active tab of an unshadowed pane is rendered
    assert!(tiles.rendered("chat"));
    // an inactive tab in the same stack is not rendered
    tiles.select(chat, 1);
    assert!(!tiles.rendered("chat"));
    tiles.select(chat, 0);
    assert!(tiles.rendered("chat"));
    // another pane's maximize shadows chat
    tiles.toggle_maximize(sidebar);
    assert!(!tiles.rendered("chat"));
    // maximizing chat itself renders it full-screen
    tiles.toggle_maximize(sidebar);
    tiles.toggle_maximize(chat);
    assert!(tiles.rendered("chat"));
    tiles.toggle_maximize(chat);
    assert!(tiles.rendered("chat"));
    // closing the chat tab hides it
    tiles.close(chat, 1);
    assert!(tiles.rendered("chat"));
    tiles.close(chat, 0);
    assert!(!tiles.rendered("chat"));
}

#[test]
fn layout_revision_tracks_serialized_changes_only() {
    let mut tiles = Tiles::from_layout(&mk_layout(stack(&["chat", "jobs"], 0)));
    let (chat, _) = tiles.find("chat").unwrap();
    assert_eq!(tiles.layout_revision(), 0);
    // selection changes bump; reselecting the active tab does not
    tiles.select(chat, 1);
    tiles.select(chat, 1);
    assert_eq!(tiles.layout_revision(), 1);
    // focus-only, maximization and opening a visible tab are not serialized
    tiles.focus_pane(chat);
    tiles.toggle_maximize(chat);
    tiles.toggle_maximize(chat);
    tiles.open("jobs", false);
    assert_eq!(tiles.layout_revision(), 1);
    // opening a missing tab splits off a new pane and bumps
    tiles.open("files", true);
    assert_eq!(tiles.layout_revision(), 2);
    let (files, _) = tiles.find("files").unwrap();
    tiles.close(files, 0);
    assert_eq!(tiles.layout_revision(), 3);
    // dock hide/restore each bump once
    tiles.open("tools", true);
    let (tools, _) = tiles.find("tools").unwrap();
    tiles.focus_pane(tools);
    let rev = tiles.layout_revision();
    tiles.toggle_dock();
    assert!(!tiles.contains("tools"));
    assert_eq!(tiles.layout_revision(), rev + 1);
    tiles.toggle_dock();
    assert!(tiles.contains("tools"));
    assert_eq!(tiles.layout_revision(), rev + 2);
    tiles.toggle_dock();
    tiles.toggle_dock();
    assert_eq!(tiles.layout_revision(), rev + 4);
    // toggling with nothing to hide does not bump
    let mut tiles = Tiles::from_layout(&mk_layout(stack(&["chat"], 0)));
    tiles.toggle_dock();
    tiles.toggle_dock();
    assert_eq!(tiles.layout_revision(), 0);
    // removing a hidden tab bumps; a miss does not
    let mut tiles = Tiles::from_layout(&Layout {
        main: stack(&["chat"], 0),
        hidden: vec![hidden(&["files", "tools"], 0, "chat", Axis::Row, true, 0.5)],
        windows: Vec::new(),
    });
    tiles.remove_hidden_tab("files");
    assert_eq!(tiles.layout_revision(), 1);
    tiles.remove_hidden_tab("nope");
    assert_eq!(tiles.layout_revision(), 1);
}

#[test]
fn to_layout_drops_editor_tabs_and_round_trips() {
    let layout = Layout {
        main: split_tile(
            Axis::Row,
            0.6,
            split_tile(
                Axis::Column,
                0.4,
                // active on an editor tab: moves to the nearest kept tab before it
                stack(&["files", "editor:/a", "chat", "editor:/b"], 3),
                // only editor tabs: the split collapses to its sibling
                stack(&["editor:/c"], 0),
            ),
            // active after an editor tab: shifts left by the dropped tab
            stack(&["editor:/d", "tools", "diff"], 2),
        ),
        hidden: vec![
            hidden(&["editor:/e", "logs"], 0, "tools", Axis::Row, true, 0.5),
            hidden(&["editor:/f"], 0, "chat", Axis::Column, false, 0.5),
        ],
        windows: vec![
            WindowTab { tab: "editor:/g".to_owned(), width: 320.0, height: 240.0 },
            WindowTab { tab: "notes".to_owned(), width: 800.0, height: 600.0 },
        ],
    };
    let tiles = Tiles::from_layout(&layout);
    assert!(tiles.holds("editor:/e") && tiles.holds("editor:/f") && tiles.holds("editor:/g"));
    assert!(!tiles.contains("editor:/e"));
    let saved = tiles.to_layout(editor);
    assert_eq!(
        saved,
        Layout {
            main: split_tile(Axis::Row, 0.6, stack(&["files", "chat"], 1), stack(&["tools", "diff"], 1)),
            hidden: vec![hidden(&["logs"], 0, "tools", Axis::Row, true, 0.5)],
            windows: vec![WindowTab { tab: "notes".to_owned(), width: 800.0, height: 600.0 }],
        }
    );
    assert_eq!(Tiles::from_layout(&saved).to_layout(editor), saved);
}
