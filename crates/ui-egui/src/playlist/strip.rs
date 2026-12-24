//! The playlist header strip: its tool buttons and the pattern picker.

use craft::behavior::{Selection, SelectionChange, keyed};
use craft::theme::Variant;
use craft::ui::bars::{Bar, BarKind};
use craft::ui::buttons::{Button, ToggleButton};
use craft::ui::choice::Segmented;
use craft::ui::contract::{
    Bind, CollectionEvent, Entry, MemoProps, MemoView, PadEdges, Props as _, SelectMode, Show as _, ShowCollection as _, ShowContainer as _, Trigger,
};
use craft::ui::display::Divider;
use craft::ui::layout_components::Row;
use craft::ui::list::{LabelLeast, List, RowEvent, RowInk, TrailingFace, TrailingPart};
use craft::ui::menu::{Menu, MenuItem};
use craft::ui::primitives::IconSpec;
use egui::Ui;
use loopcraft_engine::prefs;
use loopcraft_project::Project;
use serde_json::json;

use super::Tool;
use crate::glyphs::{self, Icon};
use crate::project_picker::picker_row;
use crate::theme::{self, Part};
use crate::{LoopcraftApp, widgets};

/// Each tool with its automation name and hint.
pub(super) const TOOLS: [(Tool, &str, &str); 6] = [
    (Tool::Draw, "draw", "Draw: click to place the selected pattern, drag a clip to move it or an edge to resize"),
    (Tool::Paint, "paint", "Paint: drag to lay copies of the selected pattern end to end along a track"),
    (Tool::Delete, "delete", "Delete: click or drag over clips to remove them"),
    (Tool::Mute, "mute", "Mute: click a clip to mute or unmute it, or drag across clips to give them all the state the first one turns to"),
    (Tool::Slice, "slice", "Slice: click a clip to cut it in two at the grid"),
    (Tool::Select, "select", "Select: drag a box around clips, click one to pick it, drag the selection to move it"),
];

/// A row of the picker: a pattern or an automation clip, by its index in the project.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum Source {
    Pattern(usize),
    Automation(usize),
}

/// `name` with its first letter in capitals: a menu label made of an automation name.
pub(super) fn title(name: &str) -> String {
    let mut letters = name.chars();
    letters.next().map_or_else(String::new, |first| first.to_uppercase().chain(letters).collect())
}

/// The header follows changes to the arrangement and editing modes, independently of
/// the moving playhead. The selected clips are read only when a command runs.
#[derive(MemoProps)]
struct ToolInputs<'a> {
    /// The names of the arrangements, and which one is open.
    arrangements: u64,
    tool: u8,
    follow: bool,
    tempo_lane: bool,
    step_draw: bool,
    stretch_mode: bool,
    main_snap: u8,
    snap: Option<u8>,
    live_pass: Option<u64>,
    #[memo_props(
        covered_by = "arrangements",
        reason = "arrangements covers the arrangement menu. The editing modes, Follow and both snap choices are keyed separately"
    )]
    app: &'a mut LoopcraftApp,
}

/// The tool buttons: the tools, Follow, the zooms, the tempo lane, the arrangement menu and the
/// snap picker. The tool segments keep one line inside a bar, so a narrow header must scroll.
pub(super) fn tools(app: &mut LoopcraftApp, ui: &mut Ui) {
    let view = &app.session.view;
    // A menu can receive input outside the header. Keep its actions live through release.
    let live = widgets::menu_or_modal_open(ui.ctx()) || ui.input(|input| input.pointer.any_released());
    let project = &app.session.project;
    let inputs = ToolInputs {
        arrangements: widgets::hash_of((project.arrangement, project.arrangements.iter().map(|arrangement| &arrangement.name).collect::<Vec<_>>())),
        tool: view.arrange.tool as u8,
        follow: app.session.record.auto_scroll,
        tempo_lane: view.arrange.tempo_lane,
        step_draw: view.arrange.step_draw,
        stretch_mode: view.arrange.stretch_mode,
        main_snap: view.snap as u8,
        snap: view.arrange.snap.map(|snap| snap as u8),
        live_pass: live.then(|| ui.ctx().cumulative_pass_nr()),
        app,
    };
    MemoView::new("playlist.tools", inputs, |inputs, ui| tool_bar(inputs.app, ui)).shown_out_of_view().show(ui);
}

fn tool_bar(app: &mut LoopcraftApp, ui: &mut Ui) {
    let project = app.session.project.clone();
    // The dock header already provides vertical space around its tools.
    Bar::new("Playlist tools", BarKind::Tool).pad_edges(PadEdges::Inline).show(ui, |ui, _| {
        // The tool in hand is view state, so `inspect` shows it.
        let entries: Vec<Entry<Tool>> = TOOLS
            .iter()
            .map(|(tool, name, hint)| {
                Entry::new(*tool, title(name)).icon(glyphs::tool_icon(*tool).id()).description(*hint).full_key(format!("playlist.tool.{name}"))
            })
            .collect();
        let picked = Row::new()
            .theme(Part::Bright.scope(ui))
            .show(ui, |ui, _| Segmented::new("Tool", Bind::given(app.session.view.arrange.tool), &entries).automation_key("playlist.tool").show(ui));
        if let Some(tool) = picked.inner.as_ref().and_then(|picked| picked.events.committed()) {
            app.session.view.arrange.tool = *tool;
        }

        let follow = ToggleButton::new("Follow", Bind::given(app.session.record.auto_scroll))
            .icon(Icon::Follow.id())
            .icon_only()
            .tooltip("Follow the playhead: scroll along while the song plays")
            .automation_key("playlist.follow")
            .show(ui);
        if follow.events.committed().is_some() {
            app.exec("options.autoScroll", json!({}));
        }

        let _ = Row::new().theme(Part::Quiet.scope(ui)).show(ui, |ui, _| captions(app, ui, &project));

        // The playlist's own snap, or Main: the toolbar's.
        if let Some(snap) = widgets::snap_picker(ui, "playlist.snap", app.session.view.snap, app.session.view.arrange.snap) {
            app.exec("playlist.snap", json!({"snap": snap}));
        }
    });
}

/// The keys lettered in small capitals: the zooms, the editing modes and the arrangement menu.
fn captions(app: &mut LoopcraftApp, ui: &mut Ui, project: &Project) {
    // The zooms, then the switch of the tempo and signature lane.
    for (key, caption, label, command) in [
        ("playlist.zoom.fit", "FIT", "Zoom to fit the song", "playlist.zoomFit"),
        ("playlist.zoom.selection", "SEL", "Zoom to the selected clips or time", "playlist.zoomSelection"),
    ] {
        if Button::new(caption).variant(Variant::GHOST).tooltip(label).automation_key(key).show(ui).clicked() {
            app.exec(command, json!({"clips": app.playlist.selected, "inSight": true}));
        }
    }
    let lane = ToggleButton::new("BPM", Bind::given(app.session.view.arrange.tempo_lane))
        .variant(Variant::GHOST)
        .tooltip("Tempo and time signature lane: the tempo along the song and its changes of signature, under the ruler")
        .automation_key("playlist.tempoLane")
        .show(ui);
    if lane.events.committed().is_some() {
        app.exec("playlist.tempoLane", json!({"clips": app.playlist.selected}));
    }

    if ToggleButton::new("Step drawing", Bind::given(app.session.view.arrange.step_draw))
        .painted("STEP")
        .variant(Variant::GHOST)
        .tooltip("Step drawing on automation clips. Hold Shift to keep the previous level until each crossing")
        .automation_key("playlist.stepDraw")
        .show(ui)
        .events
        .committed()
        .is_some()
    {
        app.exec("playlist.stepDraw", json!({}));
    }
    if ToggleButton::new("STR: stretch mode", Bind::given(app.session.view.arrange.stretch_mode))
        .painted("STR")
        .variant(Variant::GHOST)
        .tooltip("STR: stretch mode. Drag either edge of an audio clip to stretch it instead of trimming (or hold Shift)")
        .automation_key("playlist.stretch")
        .show(ui)
        .events
        .committed()
        .is_some()
    {
        app.exec("playlist.stretchMode", json!({}));
    }
    arrangements(app, ui, project);
}

/// The arrangement key (`playlist.arrangement`). Its menu lists the arrangements with the current one
/// marked (`….<n>`), then makes a new one, clones, renames, moves or deletes the current one: each an
/// `arrangement.*` command.
fn arrangements(app: &mut LoopcraftApp, ui: &mut Ui, project: &Project) {
    const KEY: &str = "playlist.arrangement";
    let opener = Button::new("ARR")
        .variant(Variant::GHOST)
        .trailing_icon(Icon::Down.id())
        .tooltip("Arrangements: show and play another version of the song, or make one")
        .automation_key(KEY)
        .show(ui);
    let (current, count) = (project.arrangement, project.arrangements.len());
    Menu::new("Arrangements").rows_key(Some(KEY.into())).opened_by(&opener, Trigger::Click).show(ui, |ui, _| {
        Menu::submenu_row_keyed(ui, "Layer arrangement", format!("{KEY}.layer"), count > 1, None, |ui, _| {
            for (n, arrangement) in project.arrangements.iter().enumerate() {
                if MenuItem::new(arrangement.name.clone()).enabled(n != current).automation_key(format!("{KEY}.layer.{n}")).show(ui).ran {
                    app.exec("arrangement.layer", json!({"arrangement":n}));
                }
            }
        });
        for (n, arrangement) in project.arrangements.iter().enumerate() {
            if MenuItem::new(arrangement.name.clone()).radio_mark(n == current).automation_key(format!("{KEY}.{n}")).show(ui).ran {
                app.exec("arrangement.select", json!({"arrangement": n}));
            }
        }
        Divider::horizontal().show(ui);
        let up = current.checked_sub(1);
        let down = Some(current + 1).filter(|to| *to < count);
        for (item, label, command, params, enabled) in [
            ("add", "New arrangement", "arrangement.add", json!({}), true),
            ("clone", "Clone", "arrangement.clone", json!({}), true),
            ("left", "Move up", "arrangement.move", json!({"to": up}), up.is_some()),
            ("right", "Move down", "arrangement.move", json!({"to": down}), down.is_some()),
            ("delete", "Delete", "arrangement.remove", json!({}), count > 1),
        ] {
            if MenuItem::new(label).enabled(enabled).automation_key(format!("{KEY}.{item}")).show(ui).ran {
                app.exec(command, params);
            }
        }
        if MenuItem::new("Rename…").automation_key(format!("{KEY}.rename")).show(ui).ran {
            let name = project.arrangements.get(current).map_or("", |a| a.name.as_str());
            app.ask("Rename arrangement", name, "arrangement.rename", json!({}));
        }
    });
}

/// The key at the end of a pattern's row that opens the pattern for editing.
const OPEN: TrailingPart = TrailingPart::new(0);

/// The hints of a picker row and of its open key, `piano` when the user always wants the piano roll
/// (see [`super::open_pattern`]). The row's gesture to open comes first, so that a narrow hint bar
/// still shows it and what it does.
fn open_hints(piano: bool) -> (&'static str, &'static str) {
    if piano {
        (
            "Pattern: double-click (or Enter) to open it in the piano roll, click (or Space) to select it for placing; Ctrl+click or Shift+click picks several, right-click to transpose",
            "Open for editing in the piano roll",
        )
    } else {
        (
            "Pattern: double-click (or Enter) to open its editor, click (or Space) to select it for placing; Ctrl+click or Shift+click picks several, right-click to transpose",
            "Open for editing: in the channel rack when it is only steps, else in the piano roll",
        )
    }
}

/// The grid and transport change during playback. The picker only follows
/// project edits, the placement source, the selection and its editing preference.
#[derive(MemoProps)]
struct PickerInputs<'a> {
    /// The names and colours of the patterns and automation clips.
    rows: u64,
    pattern: usize,
    source: Option<usize>,
    picks: Option<Vec<usize>>,
    piano: bool,
    live_pass: Option<u64>,
    #[memo_props(covered_by = "rows", reason = "rows tracks names and colours. The placement source, picks and editing preference are keyed separately")]
    data: (&'a mut LoopcraftApp, &'a std::sync::Arc<Project>),
}

/// The pattern picker: a row per pattern, then one per automation clip, each with its colour as a stripe.
/// A pick makes the pattern the one a click on the grid places (`pattern.select`), or an automation clip
/// the source of those clicks. A pattern's row opens it for editing on a double-click or Enter, as does
/// the key at its end (`playlist.pattern<i>.open`).
pub(super) fn picker(app: &mut LoopcraftApp, ui: &mut Ui, project: &std::sync::Arc<Project>) {
    if app.session.view.arrange.pattern_picks.is_some() && app.playlist.picks_held.stale(project, |then, now| then.patterns == now.patterns) {
        app.session.view.arrange.pattern_picks = None;
    }
    // (An automation clip that went away can no longer be the source.)
    app.playlist.source = app.playlist.source.filter(|i| *i < project.automation.len());
    // Keep the pressed row live through a context-menu release. The menu
    // can then act on that row even after the pointer leaves the picker.
    let live = widgets::menu_or_modal_open(ui.ctx()) || ui.input(|input| input.pointer.any_released());
    let patterns: Vec<_> = project.patterns.iter().map(|pattern| (&pattern.name, pattern.color)).collect();
    let automation: Vec<_> = project.automation.iter().map(|clip| (&clip.name, clip.color)).collect();
    let inputs = PickerInputs {
        rows: widgets::hash_of((patterns, automation)),
        pattern: app.session.pattern,
        source: app.playlist.source,
        picks: app.session.view.arrange.pattern_picks.clone(),
        piano: prefs::always_piano_roll(),
        live_pass: live.then(|| ui.ctx().cumulative_pass_nr()),
        data: (app, project),
    };
    MemoView::new("playlist.picker", inputs, |inputs, ui| {
        let (app, project) = &mut inputs.data;
        picker_rows(app, ui, project);
    })
    .shown_out_of_view()
    .show(ui);
}

fn picker_rows(app: &mut LoopcraftApp, ui: &mut Ui, project: &std::sync::Arc<Project>) {
    let rows: Vec<Source> = (0..project.patterns.len()).map(Source::Pattern).chain((0..project.automation.len()).map(Source::Automation)).collect();
    let current = app.playlist.source.map_or(Source::Pattern(app.session.pattern), Source::Automation);
    let (row_hint, key_hint) = open_hints(prefs::always_piano_roll());
    // The placement source anchors Shift even after a Ctrl click removed it from the picks.
    let selection = match &app.session.view.arrange.pattern_picks {
        None => Selection::single(current),
        Some(picks) => {
            let mut items: Vec<_> = picks.iter().copied().map(Source::Pattern).collect();
            items.extend(app.playlist.source.map(Source::Automation));
            Selection::new(items, Some(current), Some(Source::Pattern(app.session.pattern)))
        }
    };
    // One pick is framed as the pattern a click places; several are filled too.
    let part = if app.session.view.arrange.pattern_picks.is_none() { Part::Framed.scope(ui) } else { theme::own(ui) };
    let shown = Row::new().fill().theme(part).show(ui, |ui, _| {
        List::new("Patterns")
            .select(SelectMode::Multi)
            .current(Some(current))
            .primary_picks(true)
            .select_all(false)
            .selection(Bind::given(selection.clone()))
            .tooltip("Pattern: click to select it, then click the grid to place it")
            .automation_key("playlist")
            .show_items(ui, &keyed(&rows, |row| *row), &mut |row, _| {
                let placed = *row == current;
                match *row {
                    Source::Pattern(i) => {
                        let pattern = project.patterns.get(i);
                        let row = picker_row(pattern.map_or_else(|| "?".to_owned(), |p| p.name.clone()), pattern.map_or([90, 90, 90], |p| p.color))
                            .label_least(LabelLeast::Short)
                            .tooltip(row_hint)
                            .automation_key(format!("playlist.pattern{i}"))
                            .trailing_part(OPEN, TrailingFace::Icon(IconSpec::svg(Icon::Draw.id())), key_hint)
                            .trailing_key(format!("playlist.pattern{i}.open"));
                        if placed { row.description("Placed by a click on the grid.") } else { row }
                    }
                    Source::Automation(i) => {
                        let clip = project.automation.get(i);
                        picker_row(clip.map_or_else(|| "?".to_owned(), |a| a.name.clone()), clip.map_or([90, 90, 90], |a| a.color))
                            .tooltip("Automation clip: click to select it, then click the grid to place it; right-click to delete")
                            .automation_key(format!("playlist.automation{i}"))
                    }
                }
                .ink(if placed { RowInk::Normal } else { RowInk::Muted })
            })
    });
    let Some(out) = shown.inner else { return };
    let (mut chosen, mut removed, mut opened, mut picked) = (None, None, None, None);
    for event in out.events {
        match event {
            CollectionEvent::Selection { change: SelectionChange::Set(keys), mods, .. } => match keys.last().copied() {
                // With an empty selection the list seeds Ctrl-click with its marked current row.
                // Placement is independent of the transpose picks, so toggle only the clicked row.
                Some(Source::Pattern(i)) if !mods.shift && (mods.cmd || mods.ctrl) => picked = Some((i, false)),
                Some(Source::Pattern(i)) if mods.shift || keys.len() > 1 => picked = Some((i, true)),
                key => chosen = key,
            },
            CollectionEvent::Selection { change: SelectionChange::Toggle(Source::Pattern(i)), mods, .. } if mods.cmd || mods.ctrl => picked = Some((i, false)),
            CollectionEvent::Selection { change: SelectionChange::Toggle(key), .. } => chosen = Some(key),
            // Enter or a double click on a pattern, or its open key, opens it for editing.
            CollectionEvent::Activate(Source::Pattern(i)) => opened = Some(i),
            CollectionEvent::Item(Source::Pattern(i), RowEvent::Trailing { part, .. }) if part == OPEN => opened = Some(i),
            // A click on the row that already is the pick, and Enter or a double click on an automation clip, pick it again.
            CollectionEvent::Picked { key, .. } | CollectionEvent::Activate(key) => chosen = Some(key),
            CollectionEvent::ContextMenu(request) => {
                if let Source::Automation(i) = request.key {
                    removed = Some(i);
                }
            }
            _ => {}
        }
    }
    // A modified second press can also report a double click. The pick takes precedence.
    if let Some((i, range)) = picked {
        pick_patterns(app, project, i, range);
        return;
    }
    match chosen {
        Some(Source::Pattern(i)) => {
            app.session.view.arrange.pattern_picks = None;
            app.playlist.source = None;
            app.exec("pattern.select", json!({"pattern": i}));
        }
        Some(Source::Automation(i)) => app.playlist.source = Some(i),
        None => {}
    }
    if let Some(i) = removed {
        app.exec("automation.remove", json!({"automation": i}));
    }
    if let Some(i) = opened {
        super::open_pattern(app, project, i, None);
    }
    if let Some(Source::Pattern(i)) = out.menu.as_ref().map(|request| request.key) {
        let key = format!("playlist.pattern{i}.menu");
        Menu::context("Pattern", &out.response).automation_key(key.clone()).show(ui, |ui, _| {
            if MenuItem::new("Transpose…").automation_key(format!("{key}.transpose")).show(ui).ran {
                let picks = app.session.view.arrange.pattern_picks.as_ref();
                let patterns = picks.filter(|picks| picks.contains(&i)).cloned().unwrap_or_else(|| vec![i]);
                crate::pianotools::open(app, "transposePatterns", &json!({"patterns": patterns}));
            }
        });
    }
}

/// Shift selects the run from the placement pattern. Ctrl adds or removes a single row,
/// initially counting the placement pattern as picked unless placing an automation clip.
fn pick_patterns(app: &mut LoopcraftApp, project: &std::sync::Arc<Project>, i: usize, range: bool) {
    let from = app.session.pattern.min(project.patterns.len().saturating_sub(1));
    let picks = &mut app.session.view.arrange.pattern_picks;
    if range {
        *picks = Some((from.min(i)..=from.max(i)).collect());
    } else {
        let picks = picks.get_or_insert_with(|| app.playlist.source.is_none().then_some(from).into_iter().collect());
        if let Some(at) = picks.iter().position(|p| *p == i) {
            picks.remove(at);
        } else {
            picks.push(i);
        }
    }
    app.playlist.picks_held.keep(project);
}

#[cfg(all(test, not(target_arch = "wasm32")))]
#[test]
fn replayed_playlist_tools_follow_editing_modes_and_zoom_the_current_selection() {
    use crate::rig::Rig;
    use craft::behavior::Mixed;
    use craft::ui::testing::{MemoRun, last_pass_memo_runs};

    crate::rig::scratch_data();
    let mut session = loopcraft_engine::Session::default();
    session.view.browser = false;
    for start in [0, 16 * 384] {
        session.execute("playlist.addClip", &json!({"start": start, "len": 384})).unwrap();
    }
    let mut rig = Rig::with(session, 1.0 / 60.0);
    rig.run("transport.play", json!({}));
    rig.h.state_mut().session.with_renderer(|r| r.render(&mut [0.0; 2048]));
    rig.frames(1);
    assert!(rig.app().transport.playing);
    let replayed =
        |rig: &Rig| last_pass_memo_runs(&rig.h.ctx).iter().any(|(name, _, run)| *name == std::any::type_name::<ToolInputs<'_>>() && *run == MemoRun::Replayed);
    assert!(replayed(&rig));

    // A view command changes the button without editing the song or touching the header.
    let step = |rig: &Rig| {
        let tree = rig.tree();
        tree.find_key("playlist.stepDraw").into_iter().find_map(|node| tree.toggled_of(node))
    };
    let before = rig.app().session.view.arrange.step_draw;
    rig.run("playlist.stepDraw", json!({}));
    assert_eq!(step(&rig), Some(Mixed::Same(!before)));

    // The selection can change while the buttons stay the same.
    rig.run("transport.stop", json!({}));
    rig.h.state_mut().playlist.selected = vec![1];
    rig.frames(2);
    assert!(replayed(&rig));
    let start = rig.app().playlist.view.start;
    rig.click("playlist.zoom.selection");
    assert!(rig.app().playlist.view.start > start);

    rig.click("playlist.stepDraw");
    assert_eq!(rig.app().session.view.arrange.step_draw, before);
    assert_eq!(step(&rig), Some(Mixed::Same(before)));
}

#[cfg(all(test, not(target_arch = "wasm32")))]
#[test]
fn replayed_picker_follows_edits_and_placement_changes() {
    use craft::ui::testing::{MemoRun, last_pass_memo_runs};
    use egui::accesskit::Role;
    use egui_kittest::kittest::{NodeT, Queryable};

    let mut rig = crate::rig::Rig::with(loopcraft_engine::Session::default(), 1.0 / 60.0);
    let next = rig.run("pattern.add", json!({"name": "Plucked bass"}))["pattern"].as_u64().unwrap() as usize;
    rig.run("pattern.select", json!({"pattern": 0}));
    let replayed = |rig: &crate::rig::Rig| {
        last_pass_memo_runs(&rig.h.ctx).iter().any(|(name, _, run)| *name == std::any::type_name::<PickerInputs<'_>>() && *run == MemoRun::Replayed)
    };
    assert!(replayed(&rig));
    rig.run("pattern.set", json!({"pattern": next, "name": "Bowed bass"}));
    assert!(replayed(&rig));
    let placed = |rig: &crate::rig::Rig| {
        rig.h.get_by_role_and_label(Role::ListItem, "Bowed bass").accesskit_node().description().is_some_and(|d| d.starts_with("Placed"))
    };
    let marked = |rig: &crate::rig::Rig| {
        let tree = rig.tree();
        tree.find_key(&format!("playlist.pattern{next}")).into_iter().any(|node| tree.current_of(node))
    };
    assert!(!placed(&rig));
    assert!(!marked(&rig));
    rig.run("pattern.select", json!({"pattern": next}));
    assert!(placed(&rig));
    assert!(marked(&rig));
    rig.click("playlist.pattern0");
    assert!(!placed(&rig));
    assert!(!marked(&rig));
}

#[cfg(all(test, not(target_arch = "wasm32")))]
#[test]
fn the_placement_mark_does_not_seed_a_cleared_transpose_selection() {
    let mut rig = crate::rig::Rig::with(loopcraft_engine::Session::default(), 1.0 / 60.0);
    for name in ["Bass", "Lead"] {
        rig.run("pattern.add", json!({"name": name}));
    }
    rig.run("pattern.select", json!({"pattern": 0}));
    rig.send("ui.click", json!({"id": "playlist.pattern0", "ctrl": true}));
    assert_eq!(rig.app().session.view.arrange.pattern_picks, Some(vec![]));
    rig.send("ui.click", json!({"id": "playlist.pattern2", "ctrl": true}));
    assert_eq!(rig.app().session.view.arrange.pattern_picks, Some(vec![2]));
    assert_eq!(rig.app().session.pattern, 0);
}

#[cfg(all(test, not(target_arch = "wasm32")))]
#[test]
fn the_narrow_pickers_pencil_opens_the_pattern_beside_its_name() {
    let mut rig = crate::rig::Rig::with(loopcraft_engine::Session::default(), 1.0 / 60.0);
    rig.run("note.add", json!({"channel": 0, "pattern": 0, "start": 0, "key": 72, "len": 96}));
    rig.set_size(egui::vec2(1024.0, 600.0));
    rig.frames(4);
    let row = rig.rect("playlist.pattern0");
    let pencil = rig.rect("playlist.pattern0.open");
    assert!(row.contains_rect(pencil) && pencil.left() > row.center().x, "{pencil:?} outside the end of {row:?}");
    rig.click_at(pencil.center(), json!({}));
    assert!(rig.app().session.view.piano_roll);
}
