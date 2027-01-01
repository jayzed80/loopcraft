//! The app's own keyboard and read-out wiring, driven as a person and an agent drive it: the rack
//! and the mixer as grids, the piano roll's and the playlist's cursors, the performance read-outs
//! and the hints, and the values `ui.widgets` gives. How a roving group, a Tab stop or a slider
//! answers its keys is the framework's, tried in its own suites; these trials check what the app
//! chose and what it does with the keys it is handed.

use craft::timeline::TrackId;
use egui::accesskit::{Role, Toggled};
use egui::{Event, Key, Modifiers};
use egui_kittest::kittest::{NodeT, Queryable};
use loopcraft_engine::Session;
use loopcraft_project::STEP as TICKS;
use serde_json::json;

use crate::rig::Rig;

fn rig() -> Rig {
    Rig::with(Session::default(), 1.0 / 60.0)
}

/// Presses and lets go of a key, and runs the frames what it starts takes.
fn press(rig: &mut Rig, modifiers: Modifiers, key: Key) {
    rig.h.key_press_modifiers(modifiers, key);
    rig.frames(8);
}

/// Whether `node` sits in the access group named `group` (a rack row, a mixer strip).
fn within(node: &egui_kittest::kittest::AccessKitNode<'_>, group: &str) -> bool {
    let mut up = node.parent();
    while let Some(parent) = up {
        if parent.role() == Role::Group && parent.label().as_deref() == Some(group) {
            return true;
        }
        up = parent.parent();
    }
    false
}

/// Puts the keyboard on the control named `label` in the group `group`, the way a screen reader
/// does.
fn focus(rig: &mut Rig, role: Role, label: &str, group: &str) {
    rig.h.get_by(|node| node.role() == role && node.label().as_deref() == Some(label) && within(node, group)).focus();
    rig.frames(3);
}

/// Where the keyboard is, as the automation key of the control it is on ("" when nowhere).
fn at(rig: &Rig) -> String {
    rig.focused().unwrap_or_default()
}

/// Whether step `n` of the first channel's row is on, with its place in the row.
fn step(rig: &Rig, n: usize) -> (Option<usize>, Option<usize>, Option<Toggled>) {
    let name = format!("Step {n}");
    let node = rig.h.get_by(|node| node.role() == Role::Switch && node.label().as_deref() == Some(name.as_str()) && within(node, "Kick, channel 1"));
    let node = node.accesskit_node();
    (node.position_in_set(), node.size_of_set(), node.toggled())
}

fn toggled(rig: &Rig, n: usize) -> Option<Toggled> {
    step(rig, n).2
}

/// (start, key, len) of the first channel's notes in the first pattern, in order.
fn notes(rig: &Rig) -> Vec<(u32, u8, u32)> {
    let project = &rig.app().session.project;
    let mut notes: Vec<_> = project.patterns[0].notes.get(&project.channels[0].id).into_iter().flatten().map(|n| (n.start, n.key, n.len)).collect();
    notes.sort_unstable();
    notes
}

#[test]
fn the_song_position_keeps_its_place_as_the_bar_count_grows() {
    let mut rig = rig();
    rig.set_size(egui::vec2(1600.0, 900.0));
    rig.frames(3);
    let first = rig.rect("transport.position");
    let before = rig.value("transport.position");
    rig.run("transport.seek", json!({"tick": TICKS * 16 * 999}));
    rig.frames(3);
    let later = rig.rect("transport.position");
    assert_ne!(before, rig.value("transport.position"));
    assert!((later.right() - first.right()).abs() < 1.0, "{first:?} to {later:?}");
    assert!(later.height() > rig.rect("project.title").height());
    assert!(later.bottom() <= rig.rect("master.volume").top());
    rig.set_size(egui::vec2(960.0, 720.0));
    rig.frames(3);
    let tempo = rig.rect("transport.tempo");
    assert!(rig.rect("transport.play").right() <= tempo.left() && tempo.right() <= rig.size().x);
    if rig.has("transport.position") {
        let position = rig.rect("transport.position");
        assert!(tempo.right() <= position.left() && position.right() <= rig.size().x);
    }
}

#[test]
fn narrow_toolbars_keep_window_keys_visible_and_reveal_the_focused_playlist_tool() {
    let mut session = Session::default();
    session.execute("file.openDemo", &json!({})).unwrap();
    crate::rig::tiled(&mut session);
    let mut rig = Rig::sized(session, 1.0 / 60.0, egui::vec2(960.0, 440.0), 1.0, crate::LoopcraftApp::with_custom_chrome);
    rig.run("view.presets", json!({}));
    let visible = |rig: &Rig, key: &str| {
        let tree = rig.tree();
        tree.find_key(key).into_iter().any(|node| !tree.clipped(node) && tree.bounds_of(node).is_some_and(|rect| rect.is_positive()))
    };
    for key in ["view.playlist", "view.pianoRoll", "view.channelRack", "view.mixer", "view.browser", "view.pluginPicker", "rack.filter", "rack.swing"] {
        assert!(visible(&rig, key), "{key} must fit without scrolling");
    }
    assert!(!rig.rect("rack.filter").intersects(rig.rect("rack.swing")));

    // Move from Fit past Selection to the tempo lane. The keyboard must bring the actual
    // button into view so a pointer press at its centre operates the lane.
    rig.send("ui.focus", json!({"id": "playlist.zoom.fit"}));
    press(&mut rig, Modifiers::NONE, Key::ArrowRight);
    press(&mut rig, Modifiers::NONE, Key::ArrowRight);
    let lane = "playlist.tempoLane";
    assert_eq!(at(&rig), lane);
    assert!(visible(&rig, lane));
    let before = rig.app().session.view.arrange.tempo_lane;
    rig.click_at(rig.rect(lane).center(), json!({}));
    assert_ne!(rig.app().session.view.arrange.tempo_lane, before);
}

#[test]
fn toolbar_edit_hints_survive_focus_in_a_text_field() {
    let mut rig = rig();
    rig.set_size(egui::vec2(1600.0, 900.0));
    rig.run("view.browser", json!({"open": true}));
    rig.click("browser.search");
    rig.text("kick");
    assert_eq!(at(&rig), "browser.search");
    let controls = rig.send("ui.widgets", json!({"prefix": "edit."}));
    for id in ["edit.cut", "edit.undo", "edit.redo"] {
        let button = controls.as_array().unwrap().iter().find(|item| item["id"] == id).unwrap();
        assert_ne!(button["hint"], false, "{id}");
    }
}

#[test]
fn a_coarse_tempo_step_preserves_the_fraction_set_by_a_fine_step() {
    let mut rig = rig();
    rig.send("ui.focus", json!({"id": "transport.tempo"}));
    let tempo = |rig: &Rig| rig.app().session.project.tempo;
    let start = tempo(&rig);
    press(&mut rig, Modifiers::ALT, Key::ArrowUp);
    let fine = tempo(&rig);
    press(&mut rig, Modifiers::NONE, Key::PageUp);
    let coarse = tempo(&rig);
    assert!(fine > start && fine - start < 1.0);
    assert!(coarse - fine > 1.0 && (coarse.fract() - fine.fract()).abs() < 0.001);
    press(&mut rig, Modifiers::NONE, Key::PageDown);
    assert!((tempo(&rig) - fine).abs() < 0.001);
    press(&mut rig, Modifiers::SHIFT, Key::ArrowDown);
    assert!((tempo(&rig) - start).abs() < 0.001, "Shift reverses the Alt step");
    press(&mut rig, Modifiers::SHIFT, Key::ArrowUp);
    assert!((tempo(&rig) - fine).abs() < 0.001, "Shift also raises tempo by a fine step");
    press(&mut rig, Modifiers::COMMAND, Key::ArrowUp);
    assert!((tempo(&rig) - coarse).abs() < 0.001, "Command matches Page Up and keeps the fraction");
    press(&mut rig, Modifiers::COMMAND, Key::ArrowDown);
    assert!((tempo(&rig) - fine).abs() < 0.001);
    assert_eq!(at(&rig), "transport.tempo");
}

#[test]
fn a_control_channel_shortcut_undoes_a_rack_edit_on_every_platform() {
    let mut rig = rig();
    let muted = |rig: &Rig| rig.app().session.project.channels[0].muted;
    let before = muted(&rig);
    rig.click("rack.0.mute");
    assert_ne!(muted(&rig), before);
    rig.send("ui.key", json!({"key": "Z", "ctrl": true}));
    assert_eq!(muted(&rig), before);
    rig.send("ui.key", json!({"key": "Z", "command": true, "shift": true}));
    assert_ne!(muted(&rig), before);
}

#[test]
fn tab_reaches_master_pitch_and_its_range_keys_keep_focus_on_the_dial() {
    let mut rig = rig();
    let pitch = |rig: &Rig| rig.app().session.project.master_pitch;
    let none = Modifiers::NONE;
    rig.send("ui.focus", json!({"id": "master.volume"}));
    press(&mut rig, none, Key::Tab);
    assert_eq!(at(&rig), "transport.masterPitch");
    press(&mut rig, none, Key::Home);
    assert_eq!(at(&rig), "transport.masterPitch");
    assert_eq!(pitch(&rig), -loopcraft_project::MASTER_PITCH);
    press(&mut rig, none, Key::End);
    assert_eq!(at(&rig), "transport.masterPitch");
    assert_eq!(pitch(&rig), loopcraft_project::MASTER_PITCH);
    press(&mut rig, none, Key::Delete);
    assert_eq!(pitch(&rig), 0.0);
    press(&mut rig, Modifiers::ALT, Key::ArrowUp);
    let fine = pitch(&rig);
    press(&mut rig, none, Key::ArrowUp);
    assert!(fine > 0.0 && fine < pitch(&rig) - fine, "Alt turns the dial by a smaller step");
    let regular = pitch(&rig) - fine;
    press(&mut rig, Modifiers::SHIFT, Key::ArrowDown);
    assert_eq!(pitch(&rig), regular, "Shift lowers pitch by the same fine step as Alt");
    press(&mut rig, Modifiers::SHIFT, Key::ArrowUp);
    assert_eq!(pitch(&rig), regular + fine, "Shift also raises pitch by a fine step");
    press(&mut rig, none, Key::PageUp);
    let raised = pitch(&rig);
    assert!(raised > regular + fine + regular);
    press(&mut rig, Modifiers::COMMAND, Key::ArrowDown);
    assert_eq!(pitch(&rig), regular + fine, "Command down reverses a page");
    press(&mut rig, Modifiers::COMMAND, Key::ArrowUp);
    assert_eq!(pitch(&rig), raised);
    assert_eq!(at(&rig), "transport.masterPitch");
}

#[test]
fn deleting_a_focused_flag_removes_only_its_marker_and_leaves_the_initial_meter() {
    let mut rig = rig();
    rig.run("marker.add", json!({"tick": 192, "name": "Verse"}));
    rig.run("marker.signature", json!({"bar": 2, "numerator": 3}));
    rig.click("playlist.tempoLane");
    let focus_flag = |rig: &mut Rig, name: &str| {
        rig.h.get_by(|node| node.role() == Role::ListBoxOption && node.label().is_some_and(|label| label.starts_with(name))).focus();
        rig.frames(3);
    };
    let before = rig.app().session.project.markers.clone();
    focus_flag(&mut rig, "4/4,");
    rig.key("Delete");
    assert_eq!(rig.app().session.project.markers, before);
    focus_flag(&mut rig, "3/4,");
    assert_eq!(at(&rig), "playlist.tempo.signature.marker.1");
    rig.key("Backspace");
    assert_eq!(rig.app().session.project.markers, before[..1]);
    focus_flag(&mut rig, "Verse,");
    assert_eq!(at(&rig), "playlist.marker.0");
    rig.key("Delete");
    assert!(rig.app().session.project.markers.is_empty());
    rig.run("edit.undo", json!({}));
    assert_eq!(rig.app().session.project.markers, before[..1]);
}

#[test]
fn short_pointer_drift_leaves_pan_and_tempo_alone_and_a_deliberate_drag_uses_its_full_distance() {
    for id in ["rack.0.pan", "transport.tempo"] {
        let value = |rig: &Rig| {
            let project = &rig.app().session.project;
            if id == "rack.0.pan" { project.channels[0].pan } else { project.tempo }
        };
        let turn = |dy: f32, steps: usize| {
            let mut rig = rig();
            let at = rig.rect(id).center();
            let start = value(&rig);
            let count = rig.app().session.history().0.len();
            rig.send("ui.drag", json!({"from": [at.x, at.y], "to": [at.x, at.y - dy], "steps": steps}));
            let delta = value(&rig) - start;
            if delta == 0.0 {
                assert_eq!(rig.app().session.history().0.len(), count, "{id}: click drift made an undo step");
            } else {
                rig.run("edit.undo", json!({}));
                assert_eq!(value(&rig), start, "{id}: one drag undoes in one step");
            }
            delta
        };
        for drift in [4.0, 5.0, 6.0] {
            assert_eq!(turn(drift, 1), 0.0, "{id}: {drift} points of click drift");
        }
        let deliberate = turn(8.0, 1);
        assert!(deliberate > 0.0);
        assert_eq!(turn(8.0, 4), deliberate, "{id}: crossing the radius keeps the entire drag");
    }
}

#[test]
fn leaving_tempo_text_entry_restores_dragging_the_tempo() {
    let mut rig = rig();
    let id = "transport.tempo";
    let tempo = |rig: &Rig| rig.app().session.project.tempo;
    let start = tempo(&rig);
    let center = rig.rect(id).center();
    rig.send("ui.drag", json!({"from": id, "to": [center.x, center.y - 6.0], "steps": 1}));
    assert_eq!(tempo(&rig), start);
    assert_eq!(at(&rig), id);
    rig.key("Escape");
    assert_ne!(rig.focused().as_deref(), Some(id));
    rig.drag(center, center - egui::vec2(0.0, 12.0));
    assert!(tempo(&rig) > start, "the previous text edit must not consume a new drag");
    rig.run("edit.undo", json!({}));
    assert_eq!(tempo(&rig), start);
}

#[test]
fn the_rack_pan_follows_vertical_travel_even_when_the_pointer_drifts_sideways() {
    let mut rig = rig();
    let pan = |rig: &Rig| rig.app().session.project.channels[0].pan;
    let at = rig.rect("rack.0.pan").center();
    let start = pan(&rig);
    let steps = rig.app().session.history().0.len();
    rig.drag(at, at + egui::vec2(28.0, 0.0));
    assert_eq!(pan(&rig), start);
    assert_eq!(rig.app().session.history().0.len(), steps);
    rig.drag(at, at + egui::vec2(28.0, 28.0));
    let down = pan(&rig);
    assert!(down < start);
    rig.run("edit.undo", json!({}));
    assert_eq!(pan(&rig), start);
    rig.drag(at, at + egui::vec2(-28.0, 28.0));
    assert_eq!(pan(&rig), down);
}

#[test]
fn a_fine_dial_edit_can_move_and_report_less_than_one_percent() {
    let mut rig = rig();
    let volume = |rig: &Rig| rig.app().session.project.channels[0].volume;
    let rack = "rack.0.volume";
    rig.run("channel.set", json!({"channel": 0, "volume": 0.5}));
    rig.send("ui.focus", json!({"id": rack}));
    let start = volume(&rig);
    press(&mut rig, Modifiers::NONE, Key::ArrowUp);
    let step = volume(&rig) - start;
    rig.run("edit.undo", json!({}));
    let from = rig.rect(rack).center();
    rig.send("ui.drag", json!({"from": rack, "to": [from.x, from.y - 10.0], "shift": true}));
    let travel = volume(&rig) - start;
    assert!(travel > 0.0 && travel < step, "the fine drag must reach between ordinary key steps");
    rig.run("edit.undo", json!({}));
    assert_eq!(volume(&rig), start);

    let master = "master.volume";
    rig.send("ui.focus", json!({"id": master}));
    let unity = rig.value(master);
    press(&mut rig, Modifiers::ALT, Key::ArrowUp);
    assert_ne!(rig.value(master), unity, "the spoken master level must change on a fine turn");
    rig.run("edit.undo", json!({}));

    // A small positive send really does connect the tracks. Its spoken value must distinguish it from off.
    rig.run("mixer.select", json!({"insert": 1}));
    let send = "mixer.2.send";
    rig.send("ui.focus", json!({"id": send}));
    let off = rig.value(send);
    assert_eq!(off.as_deref(), Some("0%"));
    press(&mut rig, Modifiers::ALT, Key::Plus);
    assert!(rig.app().session.project.mixer[1].sends.iter().any(|s| s.to == 2 && s.level > 0.0 && s.level < step));
    assert_ne!(rig.value(send), off);
    rig.run("edit.undo", json!({}));
    assert_eq!(rig.value(send), off);
}

#[test]
fn rack_and_master_dials_share_fine_shift_and_large_command_arrow_steps() {
    let mut rig = rig();
    rig.run("channel.set", json!({"channel": 0, "volume": 0.5, "pan": 0.0}));
    rig.run("transport.swing", json!({"amount": 0.5}));
    for id in ["rack.0.pan", "rack.0.volume", "rack.swing", "master.volume"] {
        rig.send("ui.focus", json!({"id": id}));
        let read = |rig: &Rig| {
            let project = &rig.app().session.project;
            match id {
                "rack.0.pan" => project.channels[0].pan,
                "rack.0.volume" => project.channels[0].volume,
                "rack.swing" => project.swing,
                _ => crate::mixer::gain_to_fader(project.mixer[0].volume),
            }
        };
        let start = read(&rig);
        press(&mut rig, Modifiers::SHIFT, Key::ArrowUp);
        let fine = read(&rig) - start;
        press(&mut rig, Modifiers::ALT, Key::ArrowDown);
        assert!((read(&rig) - start).abs() < 1e-5, "{id} Shift and Alt agree");
        press(&mut rig, Modifiers::NONE, Key::ArrowUp);
        let normal = read(&rig) - start;
        press(&mut rig, Modifiers::COMMAND, Key::ArrowUp);
        let coarse = read(&rig) - start - normal;
        assert!(fine > 0.0 && fine < normal && normal < coarse, "{id} step sizes {fine} {normal} {coarse}");
        press(&mut rig, Modifiers::NONE, Key::PageDown);
        assert!((read(&rig) - start - normal).abs() < 1e-5, "{id} Command matches Page Up");
        assert_eq!(at(&rig), id);
    }
}

#[test]
fn the_pan_dials_turn_by_the_same_share_of_their_range_as_rack_volume() {
    let mut rig = rig();
    let levels = |rig: &Rig| {
        let project = &rig.app().session.project;
        (project.channels[0].volume, project.channels[0].pan, project.mixer[1].pan)
    };
    rig.run("channel.set", json!({"channel": 0, "volume": 0.5, "pan": 0.0}));
    rig.send("ui.focus", json!({"id": "rack.0.pan"}));
    let centre = rig.value("rack.0.pan");
    press(&mut rig, Modifiers::ALT, Key::ArrowUp);
    let fine = levels(&rig).1;
    assert_ne!(rig.value("rack.0.pan"), centre, "the spoken position follows even a fine turn");
    rig.run("edit.undo", json!({}));

    // The strip uses all four arrows to navigate. A fine turn is still available from its sign keys.
    rig.send("ui.focus", json!({"id": "mixer.1.pan"}));
    let before_fine = levels(&rig);
    press(&mut rig, Modifiers::ALT, Key::Plus);
    assert!((levels(&rig).2 - before_fine.2 - fine).abs() < f32::EPSILON, "a mixer fine turn matches the rack");
    assert_eq!(at(&rig), "mixer.1.pan");
    press(&mut rig, Modifiers::ALT, Key::Minus);
    assert_eq!(levels(&rig), before_fine, "an opposite fine turn returns to centre");

    // The rack keeps vertical arrows. The mixer uses its arrows to travel along the strip.
    for (modifier, mixer_key) in [(Modifiers::NONE, Key::Plus), (Modifiers::COMMAND, Key::PageUp)] {
        let (volume, rack, mixer) = levels(&rig);
        rig.send("ui.focus", json!({"id": "rack.0.volume"}));
        press(&mut rig, modifier, Key::ArrowUp);
        let travel = levels(&rig).0 - volume;
        rig.send("ui.focus", json!({"id": "rack.0.pan"}));
        press(&mut rig, modifier, Key::ArrowUp);
        let before = levels(&rig);
        rig.send("ui.focus", json!({"id": "mixer.1.pan"}));
        press(&mut rig, Modifiers::NONE, mixer_key);
        let after = levels(&rig);
        assert!(fine > 0.0 && fine < before.1 - rack);
        assert!(((before.1 - rack) / 2.0 - travel).abs() < f32::EPSILON);
        assert!(((after.2 - mixer) / 2.0 - travel).abs() < f32::EPSILON);
        rig.run("edit.undo", json!({}));
        assert_eq!(levels(&rig), before, "undo keeps the preceding rack edit");
        rig.run("edit.redo", json!({}));
        assert_eq!(levels(&rig), after);
    }
}

#[test]
fn the_rack_and_the_mixer_are_grids_and_a_row_is_two_tab_stops() {
    let mut rig = rig();
    let (none, shift, ctrl) = (Modifiers::NONE, Modifiers::SHIFT, Modifiers::COMMAND);
    // Tab from a row's controls goes to its steps: the rack's rows are two stops each.
    focus(&mut rig, Role::Switch, "Audible", "Kick, channel 1");
    press(&mut rig, none, Key::Tab);
    assert_eq!(at(&rig), "rack.0.step0");
    // Along the steps: Right a step, Ctrl+Right a beat; the step says where it is in its row.
    press(&mut rig, none, Key::ArrowRight);
    press(&mut rig, ctrl, Key::ArrowRight);
    assert_eq!(at(&rig), "rack.0.step5");
    // AccessKit's place in the set is zero-based: "Step 6" is at 5 of 16.
    assert_eq!(step(&rig, 6), (Some(5), Some(16), Some(Toggled::False)));
    press(&mut rig, none, Key::Space);
    assert_eq!(toggled(&rig, 6), Some(Toggled::True));
    let project = rig.app().session.project.clone();
    assert!(project.patterns[0].notes.get(&project.channels[0].id).into_iter().flatten().any(|n| n.start == 5 * TICKS), "Space wrote the step");
    // The rows are a grid: Down is the same step of the next row, Ctrl+Left a beat back.
    press(&mut rig, none, Key::ArrowDown);
    assert_eq!(at(&rig), "rack.1.step5");
    press(&mut rig, ctrl, Key::ArrowLeft);
    assert_eq!(at(&rig), "rack.1.step1");
    // Tab leaves the steps as one stop; Shift+Tab comes back to the step that was left.
    press(&mut rig, none, Key::Tab);
    assert_eq!(at(&rig), "rack.2.mute");
    press(&mut rig, shift, Key::Tab);
    assert_eq!(at(&rig), "rack.1.step1");
    press(&mut rig, shift, Key::Tab);
    assert_eq!(at(&rig), "rack.1.mute", "a stop not yet visited is entered at its first control");
    // The row controls are a grid too: Up is the same control of the row above.
    press(&mut rig, none, Key::ArrowUp);
    assert_eq!(at(&rig), "rack.0.mute");

    // The mixer: Left and Right are the same control of the next strip, to the last one, which is scrolled to.
    let last = rig.app().session.project.mixer.len() - 1;
    focus(&mut rig, Role::Slider, "Volume", "Insert 1");
    press(&mut rig, none, Key::ArrowLeft);
    assert_eq!(at(&rig), "mixer.0.volume");
    for _ in 0..last {
        press(&mut rig, none, Key::ArrowRight);
    }
    let fader = format!("mixer.{last}.volume");
    assert_eq!(at(&rig), fader);
    let lane = rig.rect("mixer.scroll");
    assert!(lane.x_range().contains(rig.rect(&fader).center().x), "the strip came into sight: {lane:?}, {:?}", rig.rect(&fader));
    // Off the fader the arrows walk the strip up and down, and Left is the same control of the strip before.
    focus(&mut rig, Role::Switch, "Audible", &format!("Insert {last}"));
    press(&mut rig, none, Key::ArrowUp);
    assert_eq!(at(&rig), format!("mixer.{last}.select"));
    press(&mut rig, none, Key::ArrowLeft);
    assert_eq!(at(&rig), format!("mixer.{}.select", last - 1));
    press(&mut rig, none, Key::ArrowDown);
    press(&mut rig, none, Key::ArrowDown);
    assert_eq!(at(&rig), format!("mixer.{}.pan", last - 1));
}

#[test]
fn notes_are_written_selected_moved_and_removed_with_the_piano_rolls_cursor() {
    let mut rig = rig();
    let (none, shift, alt, ctrl) = (Modifiers::NONE, Modifiers::SHIFT, Modifiers::ALT, Modifiers::COMMAND);
    // The roll's cursor is on the framework's time axis, in the app's ticks scaled by the grid.
    let tick = |ticks: u32| crate::grid::tick(ticks as f32);
    rig.run("view.pianoRoll", json!({"open": true}));
    rig.send("ui.focus", json!({"id": "piano"}));
    rig.frames(3);
    // The cursor starts on C5 at the pattern's start, and is told; Enter writes a note there.
    assert_eq!((at(&rig), rig.value("piano").as_deref()), ("piano".to_string(), Some("C5, bar 1 beat 1")));
    press(&mut rig, none, Key::Enter);
    assert_eq!(notes(&rig), [(0, 60, 2 * TICKS)]);
    // Right is a step, Ctrl+Right a bar, Up a key, Ctrl+Down an octave.
    press(&mut rig, ctrl, Key::ArrowRight);
    for _ in 0..6 {
        press(&mut rig, none, Key::ArrowRight);
    }
    press(&mut rig, none, Key::ArrowUp);
    assert_eq!((rig.app().piano.cursor, rig.value("piano").as_deref()), ((tick(384 + 6 * TICKS), 61), Some("C#5, bar 2 beat 2 step 3")));
    press(&mut rig, ctrl, Key::ArrowDown);
    press(&mut rig, ctrl, Key::ArrowLeft);
    press(&mut rig, none, Key::ArrowUp);
    press(&mut rig, none, Key::Insert);
    assert_eq!(notes(&rig), [(0, 60, 2 * TICKS), (6 * TICKS, 50, 2 * TICKS)]);
    // Shift and the arrows select what lies between where the cursor stood and where it goes.
    for _ in 0..10 {
        press(&mut rig, shift, Key::ArrowUp);
    }
    assert_eq!(rig.app().piano.selected, [1]);
    for _ in 0..6 {
        press(&mut rig, shift, Key::ArrowLeft);
    }
    assert_eq!((rig.app().piano.selected.len(), rig.app().piano.cursor), (2, (tick(0), 60)));
    // Alt and the arrows take the selection along (and are no shortcut here: no marker, no channel moved).
    let channels: Vec<u32> = rig.app().session.project.channels.iter().map(|c| c.id).collect();
    press(&mut rig, alt, Key::ArrowRight);
    press(&mut rig, alt, Key::ArrowUp);
    assert_eq!(notes(&rig), [(TICKS, 61, 2 * TICKS), (7 * TICKS, 51, 2 * TICKS)]);
    let project = rig.app().session.project.clone();
    assert!(project.markers.is_empty() && project.channels.iter().map(|c| c.id).collect::<Vec<_>>() == channels);
    assert_eq!(rig.app().piano.cursor, (tick(TICKS), 61));
    // + and − make them a step longer and shorter.
    press(&mut rig, none, Key::Plus);
    press(&mut rig, none, Key::Equals);
    press(&mut rig, none, Key::Minus);
    assert_eq!(notes(&rig), [(TICKS, 61, 3 * TICKS), (7 * TICKS, 51, 3 * TICKS)]);
    // A plain arrow lets the selection go; then the keys are for what is under the cursor.
    press(&mut rig, none, Key::ArrowRight);
    assert!(rig.app().piano.selected.is_empty());
    press(&mut rig, none, Key::Delete);
    assert_eq!(notes(&rig), [(7 * TICKS, 51, 3 * TICKS)]);
    // Space plays, and the typing keyboard plays on: neither is the grid's.
    press(&mut rig, none, Key::Space);
    assert!(rig.app().transport.playing);
    press(&mut rig, none, Key::Space);
    rig.h.key_down(Key::Z);
    rig.frames(3);
    assert!(!rig.app().transport.playing && rig.app().held.len() == 1);
    rig.h.key_up(Key::Z);
    // Tab leaves the grid, and the arrows are the piano roll's own no longer.
    press(&mut rig, none, Key::Tab);
    let cursor = rig.app().piano.cursor;
    assert_ne!(at(&rig), "piano");
    press(&mut rig, none, Key::ArrowRight);
    assert_eq!(rig.app().piano.cursor, cursor);
}

/// Guards the grid keys being the engine's `pianoRoll.*` commands taken in the roll's scope: each
/// key is one undo step, a key rebound in the preferences moves the command (the old key edits no
/// more), and off the grid a key the grid shares is the app's again (Alt+Left, the previous marker).
#[test]
fn the_grid_keys_are_commands_one_undo_step_each_rebound_like_any_and_the_grids_only_on_it() {
    let mut rig = rig();
    let (none, alt) = (Modifiers::NONE, Modifiers::ALT);
    let steps = |rig: &Rig| rig.app().session.history().0.len();
    rig.run("view.pianoRoll", json!({"open": true}));
    rig.send("ui.focus", json!({"id": "piano"}));
    rig.frames(3);
    for (modifiers, key) in [(none, Key::Insert), (none, Key::Equals), (alt, Key::ArrowRight), (none, Key::Delete)] {
        let before = steps(&rig);
        press(&mut rig, modifiers, key);
        assert_eq!(steps(&rig), before + 1, "{key:?} is one undo step");
    }
    assert!(notes(&rig).is_empty(), "written, lengthened, moved and deleted");

    // Rebound, the old key writes nothing and the new one writes the note.
    rig.run("options.shortcut", json!({"command": "pianoRoll.addNote", "shortcut": "Ctrl+J"}));
    press(&mut rig, none, Key::Insert);
    assert!(notes(&rig).is_empty(), "Insert is no longer the command's");
    press(&mut rig, Modifiers::COMMAND, Key::J);
    assert_eq!(notes(&rig).len(), 1, "the new key writes the note");
    rig.run("options.resetShortcuts", json!({}));

    // Off the grid, Alt+Left jumps to the previous marker and moves no note.
    rig.run("marker.add", json!({"tick": 0}));
    rig.run("transport.seek", json!({"tick": 768}));
    press(&mut rig, none, Key::Tab);
    assert_ne!(at(&rig), "piano");
    let before = notes(&rig);
    press(&mut rig, alt, Key::ArrowLeft);
    assert_eq!(notes(&rig), before);
    assert!(rig.app().transport.tick < 768.0, "the song position went back to the marker");
}

#[test]
fn note_starts_are_trimmed_with_alt_equals_and_alt_minus_on_the_piano_roll() {
    let mut rig = rig();
    let (none, alt) = (Modifiers::NONE, Modifiers::ALT);
    let tick = |ticks: u32| crate::grid::tick(ticks as f32);
    let steps = |rig: &Rig| rig.app().session.history().0.len();
    rig.run("view.pianoRoll", json!({"open": true}));
    rig.send("ui.focus", json!({"id": "piano"}));
    rig.frames(3);
    // Write a 3-step note starting at step 1 (tick 24), ending at tick 96.
    press(&mut rig, none, Key::ArrowRight);
    press(&mut rig, none, Key::Insert);
    press(&mut rig, none, Key::Equals);
    assert_eq!(notes(&rig), [(TICKS, 60, 3 * TICKS)]);
    // Deselect so Alt+- and Alt+= act on the note under the cursor and follow its start.
    rig.h.state_mut().piano.selected.clear();
    rig.frames(2);
    let before = steps(&rig);
    press(&mut rig, alt, Key::Minus);
    assert_eq!(steps(&rig), before + 1);
    assert_eq!((notes(&rig), rig.app().piano.cursor), (vec![(2 * TICKS, 60, 2 * TICKS)], (tick(2 * TICKS), 60)));
    press(&mut rig, alt, Key::Minus);
    assert_eq!((notes(&rig), rig.app().piano.cursor), (vec![(3 * TICKS, 60, TICKS)], (tick(3 * TICKS), 60)));
    // Stops at 1 step without changing end.
    press(&mut rig, alt, Key::Minus);
    assert_eq!(notes(&rig), [(3 * TICKS, 60, TICKS)]);
    // Alt+= and Alt++ move the start earlier while preserving the note end (tick 96), stopping at 0.
    press(&mut rig, alt, Key::Equals);
    assert_eq!(notes(&rig), [(2 * TICKS, 60, 2 * TICKS)]);
    press(&mut rig, alt, Key::Plus);
    press(&mut rig, alt, Key::Plus);
    assert_eq!(notes(&rig), [(0, 60, 4 * TICKS)]);
    press(&mut rig, alt, Key::Equals);
    assert_eq!(notes(&rig), [(0, 60, 4 * TICKS)]);
    // Undo restores the previous trim step (the no-op Alt+= added none).
    rig.run("edit.undo", json!({}));
    assert_eq!(notes(&rig), [(TICKS, 60, 3 * TICKS)]);
    // Multi-note selection trims all selected notes without moving the cursor.
    rig.run("note.add", json!({"start": 6 * TICKS, "key": 64, "len": 2 * TICKS}));
    rig.h.state_mut().piano.selected = vec![0, 1];
    rig.h.state_mut().piano.cursor = (tick(0), 60);
    rig.frames(2);
    press(&mut rig, alt, Key::Minus);
    assert_eq!(notes(&rig), [(2 * TICKS, 60, 2 * TICKS), (7 * TICKS, 64, TICKS)]);
    assert_eq!(rig.app().piano.cursor, (tick(0), 60));
    // Rebinding pianoRoll.startLater disables Alt+- and enables the new binding.
    rig.run("options.shortcut", json!({"command": "pianoRoll.startLater", "shortcut": "Ctrl+K"}));
    press(&mut rig, alt, Key::Minus);
    assert_eq!(notes(&rig), [(2 * TICKS, 60, 2 * TICKS), (7 * TICKS, 64, TICKS)]);
    press(&mut rig, Modifiers::COMMAND, Key::K);
    assert_eq!(notes(&rig), [(3 * TICKS, 60, TICKS), (7 * TICKS, 64, TICKS)]);
    rig.run("options.resetShortcuts", json!({}));
}

#[test]
fn repeated_start_trims_stay_on_the_same_overlapping_note() {
    let mut rig = rig();
    let alt = Modifiers::ALT;
    let tick = |ticks: u32| crate::grid::tick(ticks as f32);
    rig.run("view.pianoRoll", json!({"open": true}));
    rig.send("ui.focus", json!({"id": "piano"}));
    rig.frames(3);
    // bflatastic's case 1: two unselected key-60 notes at 0..96 and 24..72; Alt+- once then
    // Delete keeps the trimmed note unselected so Delete removes the later-drawn note (24..72).
    rig.run("note.add", json!({"start": 0, "key": 60, "len": 96}));
    rig.run("note.add", json!({"start": 24, "key": 60, "len": 48}));
    rig.h.state_mut().piano.selected.clear();
    rig.h.state_mut().piano.cursor = (tick(0), 60);
    rig.frames(2);
    press(&mut rig, alt, Key::Minus);
    assert!(rig.app().piano.selected.is_empty());
    assert_eq!(notes(&rig), [(24, 60, 48), (24, 60, 72)]);
    assert_eq!(rig.app().piano.cursor, (tick(24), 60));
    press(&mut rig, Modifiers::NONE, Key::Delete);
    assert_eq!(notes(&rig), [(24, 60, 72)]);

    // bflatastic's case 2: two consecutive Alt+- presses from tick 0 trim only the first note to
    // 48..96 without selecting it.
    rig.run("note.clear", json!({}));
    rig.run("note.add", json!({"start": 0, "key": 60, "len": 96}));
    rig.run("note.add", json!({"start": 24, "key": 60, "len": 48}));
    rig.h.state_mut().piano.selected.clear();
    rig.h.state_mut().piano.cursor = (tick(0), 60);
    rig.frames(2);
    press(&mut rig, alt, Key::Minus);
    press(&mut rig, alt, Key::Minus);
    assert!(rig.app().piano.selected.is_empty());
    assert_eq!(notes(&rig), [(24, 60, 48), (48, 60, 48)]);
    assert_eq!(rig.app().piano.cursor, (tick(48), 60));

    // CodeRabbit's interior-cursor case: one unselected note spanning 10..130, cursor at 48;
    // Alt+- twice moves the cursor to 34 then 58 while keeping selection empty.
    rig.run("note.clear", json!({}));
    rig.run("note.add", json!({"start": 10, "key": 60, "len": 120}));
    rig.h.state_mut().piano.selected.clear();
    rig.h.state_mut().piano.cursor = (tick(48), 60);
    rig.frames(2);
    press(&mut rig, alt, Key::Minus);
    assert!(rig.app().piano.selected.is_empty());
    assert_eq!((notes(&rig), rig.app().piano.cursor), (vec![(34, 60, 96)], (tick(34), 60)));
    press(&mut rig, alt, Key::Minus);
    assert!(rig.app().piano.selected.is_empty());
    assert_eq!((notes(&rig), rig.app().piano.cursor), (vec![(58, 60, 72)], (tick(58), 60)));

    // CodeRabbit's overlapping Alt+= case: two unselected key-60 notes at 72..144 and 60..108;
    // Alt+= twice from tick 72 extends only the first note to 24..144 without selecting it.
    rig.run("note.clear", json!({}));
    rig.run("note.add", json!({"start": 72, "key": 60, "len": 72}));
    rig.run("note.add", json!({"start": 60, "key": 60, "len": 48}));
    rig.h.state_mut().piano.selected.clear();
    rig.h.state_mut().piano.cursor = (tick(72), 60);
    rig.frames(2);
    press(&mut rig, alt, Key::Equals);
    press(&mut rig, alt, Key::Equals);
    assert!(rig.app().piano.selected.is_empty());
    let mut got = notes(&rig);
    got.sort_unstable();
    assert_eq!(got, [(24, 60, 120), (60, 60, 48)]);
    assert_eq!(rig.app().piano.cursor, (tick(24), 60));

    // bflatastic's cursor-return case: Alt+-, Up, Down, Alt+- clears the repeat-trim target on
    // navigation so the final press trims the later-drawn note (24..72 -> 48..72) at tick 24.
    rig.run("note.clear", json!({}));
    rig.run("note.add", json!({"start": 0, "key": 60, "len": 96}));
    rig.run("note.add", json!({"start": 24, "key": 60, "len": 48}));
    rig.h.state_mut().piano.selected.clear();
    rig.h.state_mut().piano.cursor = (tick(0), 60);
    rig.frames(2);
    press(&mut rig, alt, Key::Minus);
    press(&mut rig, Modifiers::NONE, Key::ArrowUp);
    press(&mut rig, Modifiers::NONE, Key::ArrowDown);
    press(&mut rig, alt, Key::Minus);
    assert!(rig.app().piano.selected.is_empty());
    assert_eq!(notes(&rig), [(24, 60, 72), (48, 60, 24)]);

    // bflatastic's single-batch case: Up, Down, and Alt+- arrive in one input batch; trim_target
    // clears before keyed commands dispatch so the final press trims the second note (24..72 -> 48..72).
    rig.run("note.clear", json!({}));
    rig.run("note.add", json!({"start": 0, "key": 60, "len": 96}));
    rig.run("note.add", json!({"start": 24, "key": 60, "len": 48}));
    rig.h.state_mut().piano.selected.clear();
    rig.h.state_mut().piano.cursor = (tick(0), 60);
    rig.frames(2);
    press(&mut rig, alt, Key::Minus);
    let tap = |rig: &mut Rig, modifiers: Modifiers, key: Key| {
        for pressed in [true, false] {
            rig.h.event(Event::Key { key, physical_key: Some(key), pressed, repeat: false, modifiers });
        }
    };
    tap(&mut rig, Modifiers::NONE, Key::ArrowUp);
    tap(&mut rig, Modifiers::NONE, Key::ArrowDown);
    tap(&mut rig, alt, Key::Minus);
    rig.frames(8);
    assert!(rig.app().piano.selected.is_empty());
    assert_eq!(notes(&rig), [(24, 60, 72), (48, 60, 24)]);
}

/// The pattern picker lies beside the grid in the same playlist. Select All there acts on the
/// arrangement, even when the clips lie on different tracks.
#[test]
fn select_all_over_the_playlist_picker_selects_every_clip() {
    let mut rig = rig();
    rig.run("playlist.addClip", json!({"track": 0, "start": 0}));
    rig.run("playlist.addClip", json!({"track": 1, "start": 384}));
    rig.click("playlist.pattern0");
    assert_eq!(rig.app().session.project.clips.len(), 2);
    assert!(rig.app().playlist.selected.len() < 2);
    press(&mut rig, Modifiers::COMMAND, Key::A);
    assert_eq!(rig.app().playlist.selected, [0, 1]);
}

#[test]
fn clips_are_placed_selected_moved_and_removed_with_the_playlists_cursor() {
    let mut rig = rig();
    let (none, shift, alt, ctrl) = (Modifiers::NONE, Modifiers::SHIFT, Modifiers::ALT, Modifiers::COMMAND);
    // The playlist's cursor is on the framework's time axis, in the app's ticks scaled by the grid.
    let tick = |ticks: i64| crate::grid::tick(ticks as f32);
    let clips = |rig: &Rig| rig.app().session.project.clips.iter().map(|c| (c.track, c.start, c.len)).collect::<Vec<_>>();
    // The grid's cursor lives on the playlist's track stack, which is the stop Tab reaches.
    for _ in 0..80 {
        if at(&rig) == "playlist.tracks" {
            break;
        }
        rig.key("Tab");
    }
    assert_eq!(at(&rig), "playlist.tracks", "Tab reaches the track stack");
    rig.frames(3);
    // The cursor starts on the first track at the song's start; Enter places the selected pattern there.
    assert_eq!((at(&rig), rig.value("playlist.tracks").as_deref()), ("playlist.tracks".to_string(), Some("track 1, bar 1 beat 1")));
    press(&mut rig, none, Key::Enter);
    assert_eq!(clips(&rig), [(0, 0, 384)]);
    // Down is a track, Right a beat, Ctrl+Right a bar.
    press(&mut rig, none, Key::ArrowDown);
    press(&mut rig, ctrl, Key::ArrowRight);
    press(&mut rig, none, Key::ArrowRight);
    assert_eq!((rig.app().playlist.cursor, rig.value("playlist.tracks").as_deref()), ((tick(480), TrackId(1)), Some("track 2, bar 2 beat 2")));
    press(&mut rig, none, Key::Insert);
    assert_eq!(clips(&rig), [(0, 0, 384), (1, 480, 384)]);
    // Shift and the arrows select what lies between; Alt and the arrows take the selection along.
    press(&mut rig, shift, Key::ArrowUp);
    assert_eq!(rig.app().playlist.selected, [1]);
    press(&mut rig, shift | ctrl, Key::ArrowLeft);
    assert_eq!((rig.app().playlist.selected.len(), rig.app().playlist.cursor), (2, (tick(96), TrackId(0))));
    press(&mut rig, alt, Key::ArrowRight);
    press(&mut rig, alt, Key::ArrowDown);
    assert_eq!(clips(&rig), [(1, 96, 384), (2, 576, 384)]);
    assert!(rig.app().session.project.markers.is_empty() && rig.app().playlist.selected.len() == 2);
    assert_eq!(rig.app().playlist.cursor, (tick(192), TrackId(1)));
    // − and + change their length by a beat, as one step to undo; Delete takes them away.
    press(&mut rig, none, Key::Minus);
    assert_eq!(clips(&rig), [(1, 96, 288), (2, 576, 288)]);
    rig.run("edit.undo", json!({}));
    assert_eq!(clips(&rig), [(1, 96, 384), (2, 576, 384)]);
    // (The undo changed the clips from outside: the selection went, and the keys are for the clip under the cursor.)
    press(&mut rig, none, Key::Plus);
    assert_eq!(clips(&rig), [(1, 96, 480), (2, 576, 384)]);
    press(&mut rig, none, Key::Delete);
    assert_eq!(clips(&rig), [(2, 576, 384)]);
    press(&mut rig, none, Key::Space);
    assert!(rig.app().transport.playing, "Space is the transport's on a grid");
    press(&mut rig, none, Key::Space);
    assert!(!rig.app().transport.playing);
}

/// Tabs to the playlist's track stack, the stop of its cell cursor.
fn to_tracks(rig: &mut Rig) {
    for _ in 0..80 {
        if at(rig) == "playlist.tracks" {
            break;
        }
        rig.key("Tab");
    }
    assert_eq!(at(rig), "playlist.tracks", "Tab reaches the track stack");
    rig.frames(3);
}

/// Guards the grid step of the playlist's keys being the beat and the bar of the signature in
/// force at the cursor, not the song's first.
#[test]
fn playlist_edits_follow_the_signature_at_the_cursor() {
    let mut rig = rig();
    rig.run("marker.signature", json!({"bar": 2, "name": "7/8"}));
    to_tracks(&mut rig);
    let (none, alt, ctrl) = (Modifiers::NONE, Modifiers::ALT, Modifiers::COMMAND);
    press(&mut rig, ctrl, Key::ArrowRight);
    press(&mut rig, none, Key::Enter);
    let len = rig.app().session.project.clips[0].len;
    // An eighth is the beat of 7/8, and its bar is seven of them.
    press(&mut rig, alt, Key::ArrowRight);
    assert_eq!(rig.app().session.project.clips[0].start, 384 + 48);
    press(&mut rig, ctrl | alt, Key::ArrowRight);
    assert_eq!(rig.app().session.project.clips[0].start, 384 + 48 + 336);
    press(&mut rig, none, Key::Minus);
    assert_eq!(rig.app().session.project.clips[0].len, len - 48);
}

/// Guards the grid's keys and the pointer leaving a folded group's tracks alone: a cursor left on a
/// track as it folded works from the track shown below, and Shift and the arrows select only what
/// is in sight.
#[test]
fn the_playlists_cursor_and_pointer_never_edit_a_folded_groups_tracks() {
    let mut rig = rig();
    let clips = |rig: &Rig| rig.app().session.project.clips.iter().map(|c| (c.track, c.start)).collect::<Vec<_>>();
    rig.run("playlist.addClip", json!({"track": 1, "start": 0}));
    rig.run("playlist.groupTracks", json!({"from": 1, "to": 2}));
    to_tracks(&mut rig);
    press(&mut rig, Modifiers::NONE, Key::ArrowDown);
    assert_eq!(rig.app().playlist.cursor.1, TrackId(1));
    // Folded under the cursor: Delete takes nothing out of sight, and Enter places on the track
    // shown below, where the cursor goes.
    rig.run("playlist.trackGroup", json!({"group": 1, "folded": true}));
    assert_eq!(rig.app().playlist.cursor.1, TrackId(3), "the cursor leaves the folded row before the next key");
    assert_eq!(rig.value("playlist.tracks").as_deref(), Some("track 4, bar 1 beat 1"), "the spoken place names the track Enter will use");
    press(&mut rig, Modifiers::NONE, Key::Delete);
    assert_eq!(clips(&rig), [(1, 0)]);
    press(&mut rig, Modifiers::NONE, Key::Enter);
    assert_eq!((clips(&rig), rig.app().playlist.cursor.1), (vec![(1, 0), (3, 0)], TrackId(3)));
    press(&mut rig, Modifiers::SHIFT, Key::ArrowUp);
    assert!(!rig.app().playlist.selected.contains(&0), "{:?}", rig.app().playlist.selected);

    // With every track folded away, a click on the grid places nothing.
    let last = rig.app().session.project.tracks.len() - 1;
    rig.run("playlist.ungroupTracks", json!({"group": 1}));
    rig.run("playlist.groupTracks", json!({"from": 0, "to": last}));
    rig.run("playlist.trackGroup", json!({"group": 1, "folded": true}));
    rig.frames(2);
    assert!(!rig.value("playlist.tracks").unwrap_or_default().starts_with("track "), "no hidden row is announced");
    let grid = rig.rect("playlist.grid");
    rig.click_at(grid.center(), json!({}));
    assert_eq!(clips(&rig), [(1, 0), (3, 0)]);
}

#[test]
fn read_outs_are_told_small_controls_answer_around_their_drawing_and_an_automation_clip_says_how_it_is_drawn_in() {
    let mut rig = rig();
    // The performance monitor: each read-out is a line of text, its name and then what it reads.
    rig.run("view.performanceMonitor", json!({}));
    let read_outs = [
        ("load", "Audio load"),
        ("peak", "Peak load"),
        ("voices", "Voices"),
        ("output", "Output"),
        ("contended", "Contended blocks"),
        ("allocations", "Allocation events"),
    ];
    for (id, name) in read_outs {
        let key = format!("performance.{id}");
        let told = rig.value(&key);
        let reads = told.as_deref().and_then(|said| said.strip_prefix(name)).and_then(|rest| rest.strip_prefix(": "));
        assert!(rig.has(&key) && reads.is_some_and(|value| !value.trim().is_empty()), "{key}: {told:?}");
    }
    // While the pointer rests on a read-out, the hint well names it.
    rig.h.event(Event::PointerMoved(rig.rect("performance.voices").center()));
    rig.frames(3);
    assert!(rig.rendered_hint().starts_with("Voices"), "{}", rig.rendered_hint());
    rig.run("view.performanceMonitor", json!({}));

    // Nothing in a rack row answers where its neighbour does.
    let row = ["mute", "pan", "volume", "insert", "name", "select", "step0"].map(|part| rig.rect(&format!("rack.0.{part}")));
    assert!(row.windows(2).all(|pair| pair[0].right() <= pair[1].left() + 0.01), "{row:?}");

    // Under the pencil an automation clip says how its curve is drawn in, which is not what a pattern clip says.
    rig.run("playlist.addClip", json!({"track": 0, "start": 0}));
    rig.run("automation.add", json!({"target": {"type": "channel-volume", "channel": rig.app().session.project.channels[0].id}, "place": true}));
    let clips = rig.app().session.project.clips.clone();
    let curve = clips.iter().position(|clip| matches!(clip.source, loopcraft_project::ClipSource::Automation { .. }));
    let pattern = clips.iter().position(|clip| matches!(clip.source, loopcraft_project::ClipSource::Pattern { .. }));
    let (Some(curve), Some(pattern)) = (curve, pattern) else { panic!("both clips are in the playlist: {clips:?}") };
    let mut hover = |clip: usize| {
        rig.h.event(Event::PointerMoved(rig.rect(&format!("playlist.clip.{clip}")).center()));
        rig.frames(3);
        rig.rendered_hint()
    };
    let (drawn_in, drawn) = (hover(curve), hover(pattern));
    assert!(!drawn_in.is_empty() && drawn_in != drawn, "automation clip: {drawn_in:?}, pattern clip: {drawn:?}");
}

#[test]
fn ui_widgets_gives_agents_the_values_a_screen_reader_is_told() {
    let mut rig = rig();
    rig.run("view.performanceMonitor", json!({}));
    let before = rig.send("ui.widgets", json!({}));
    let read = |listed: &serde_json::Value, id: &str| {
        listed.as_array().into_iter().flatten().find(|w| w["id"] == id).and_then(|w| w["value"].as_str()).map(str::to_string)
    };
    let fader_before = read(&before, "mixer.1.volume");
    rig.run("mixer.set", json!({"insert": 1, "volume": 0.5}));
    let listed = rig.send("ui.widgets", json!({}));
    let value = |id: &str| read(&listed, id);
    for id in ["transport.position", "performance.voices", "mixer.1.volume"] {
        assert!(value(id).is_some_and(|told| !told.trim().is_empty()), "{id} carries its value");
    }
    assert_ne!(value("mixer.1.volume"), fader_before, "the fader's value follows the volume");
    assert!(listed.as_array().into_iter().flatten().any(|w| w["id"] == "transport.play"), "the play key is listed");
    assert_eq!(value("transport.play"), None, "a button has no value");
}

/// Guards the grid keys writing the kind of note the draw mode says: Insert and Enter write a
/// portamento note or a slide note as the Porta and Slide switches stand, and Enter on a note
/// selects it and writes nothing.
#[test]
fn insert_and_enter_write_the_kind_of_note_the_draw_mode_says() {
    let mut rig = rig();
    let none = Modifiers::NONE;
    rig.run("view.pianoRoll", json!({"open": true}));
    rig.send("ui.focus", json!({"id": "piano"}));
    rig.frames(3);
    let kinds = |rig: &Rig| {
        let project = &rig.app().session.project;
        project.patterns[0].notes.get(&project.channels[0].id).into_iter().flatten().map(|n| (n.start, n.slide, n.porta)).collect::<Vec<_>>()
    };
    // (What the channel had is left as it is.)
    let kit = kinds(&rig);
    rig.h.state_mut().session.view.piano.porta = true;
    press(&mut rig, none, Key::Insert);
    let piano = &mut rig.h.state_mut().session.view.piano;
    (piano.porta, piano.slide) = (false, true);
    press(&mut rig, none, Key::ArrowRight);
    press(&mut rig, none, Key::ArrowRight);
    press(&mut rig, none, Key::Enter);
    let written: Vec<_> = kinds(&rig).into_iter().filter(|k| !kit.contains(k)).collect();
    assert_eq!(written, [(0, false, true), (2 * TICKS, true, false)]);
    // On a note, Enter selects it and writes nothing.
    press(&mut rig, none, Key::ArrowLeft);
    press(&mut rig, none, Key::ArrowLeft);
    press(&mut rig, none, Key::Enter);
    assert_eq!(kinds(&rig).len(), kit.len() + 2);
    assert_eq!(rig.app().piano.selected.len(), 1);
}

/// Guards the draw mode's switches being told as switches: Porta, by its full name, says it is off,
/// then on once clicked.
#[test]
fn the_kinds_of_note_drawn_say_whether_they_are_on() {
    let mut rig = rig();
    rig.run("view.pianoRoll", json!({"open": true}));
    let told = |rig: &Rig| rig.h.get_by(|node| node.label().as_deref() == Some("Portamento")).accesskit_node().toggled();
    assert_eq!(told(&rig), Some(Toggled::False));
    rig.click("piano.porta");
    assert!(rig.app().session.view.piano.porta && told(&rig) == Some(Toggled::True));
}

/// Guards the Add menu's installed instruments being reached by keys: End goes to the last one,
/// far down a list longer than the window, which is brought into sight, and Enter adds it; Home
/// goes back to the menu's first row, a built-in entry, in sight again.
#[test]
fn the_keyboard_reaches_the_last_installed_instrument_of_the_add_menu() {
    crate::pickers::tests::installed();
    let mut rig = rig();
    rig.key("F10");
    for _ in 0..8 {
        if at(&rig) == "menu.add" {
            break;
        }
        rig.key("ArrowRight");
    }
    rig.key("ArrowDown");
    // Shown, and not cut by the menu's scrolling.
    let in_sight = |rig: &Rig, key: &str| {
        let tree = rig.tree();
        tree.find_key(key).into_iter().next().is_some_and(|node| !tree.clipped(node))
    };
    rig.key("End");
    assert!(at(&rig) == "menu.add.installed.59" && in_sight(&rig, "menu.add.installed.59"), "{}", at(&rig));
    rig.key("Home");
    let first = at(&rig);
    // The Add menu opens with the catalog's Browse presets row, as production's (catalog.rs, production lib.rs:1760);
    // its key is the command's (L-209).
    assert!(first == "menu.view.presets" && in_sight(&rig, &first), "{first}");
    rig.key("End");
    let channels = rig.app().session.project.channels.len();
    rig.key("Enter");
    let project = &rig.app().session.project;
    assert_eq!((project.channels.len(), project.channels.last().map(|c| c.plugin.name())), (channels + 1, Some("Pad 59")));
}

#[test]
fn no_command_takes_f10_or_tab_from_the_keyboard() {
    let mut rig = rig();
    for keys in ["F10", "Tab"] {
        let bound = rig.h.state_mut().session.execute("options.shortcut", &json!({"command": "options.metronome", "shortcut": keys}));
        assert!(bound.is_err(), "{keys}");
    }
    let metronome = rig.app().session.metronome;
    press(&mut rig, Modifiers::NONE, Key::F10);
    assert_eq!((at(&rig), rig.app().session.metronome), ("menu.file".to_string(), metronome));
}

#[test]
fn alt_s_solos_the_selected_mixer_track_with_its_routing() {
    let mut rig = rig();
    rig.run("mixer.routeTo", json!({"insert": 1, "to": 3}));
    rig.run("mixer.select", json!({"insert": 3}));
    press(&mut rig, Modifiers::ALT, Key::S);
    let mixer = &rig.app().session.project.mixer;
    assert!(mixer[1].solo && mixer[3].solo && !mixer[2].solo);
    press(&mut rig, Modifiers::ALT, Key::S);
    assert!(rig.app().session.project.mixer.iter().all(|track| !track.solo));
}

#[test]
fn playlist_arrow_keys_keep_the_whole_cursor_cell_in_view() {
    let mut rig = rig();
    rig.set_size(egui::vec2(1024.0, 560.0));
    rig.frames(3);
    // Two bars fit horizontally. The destination is inside the song view's extent.
    let width = rig.rect("playlist.grid").width();
    rig.h.state_mut().playlist.view.points_per_second = f64::from(width) / crate::grid::tick(768.0).seconds();
    rig.send("ui.focus", json!({"id": "playlist.tracks"}));
    let first = rig.rect("playlist.track0");
    let before = rig.app().session.project.clone();
    for _ in 0..12 {
        press(&mut rig, Modifiers::NONE, Key::ArrowDown);
    }
    for _ in 0..4 {
        press(&mut rig, Modifiers::COMMAND, Key::ArrowRight);
    }
    assert_eq!(at(&rig), "playlist.tracks");
    let list = &rig.app().playlist;
    let (tick, track) = list.cursor;
    assert_eq!((tick, track), (crate::grid::tick(1536.0), TrackId(12)));
    assert_eq!(rig.app().session.project, before);
    let grid = rig.rect("playlist.grid");
    let left = list.view.x_of(tick, grid.left());
    let right = list.view.x_of(tick + crate::grid::tick(96.0), grid.left());
    // The docked scrollbar covers the last part of the grid. AX clips partially visible rows.
    let row = rig.has("playlist.track12").then(|| rig.rect("playlist.track12"));
    assert!(
        row.is_some_and(|r| r.height() >= first.height() - 0.5 && left >= grid.left() - 0.5 && right <= r.right() + 0.5),
        "cursor cell x={left}..{right}, row={row:?}, grid={grid:?}, first row={first:?}"
    );
}

/// At 1024 × 600 and 200 % scale, both keys and the wheel must reveal the last
/// entry of each tall menu, including menus folded under the overflow title.
#[test]
fn a_window_too_short_for_a_main_menu_still_reaches_its_last_entry() {
    let shown = |rig: &Rig, key: &str| {
        let tree = rig.tree();
        let window = egui::Rect::from_min_size(egui::Pos2::ZERO, rig.size());
        tree.find_key(key).into_iter().any(|node| !tree.clipped(node) && tree.bounds_of(node).is_some_and(|rect| window.contains_rect(rect)))
    };
    for (title, menu) in [("File", "menu.file"), ("View", "menu.view"), ("Tools", "menu.tools"), ("Help", "menu.help")] {
        let mut session = Session::default();
        session.view.browser = false;
        crate::rig::tiled(&mut session);
        let mut rig = Rig::sized(session, 1.0 / 60.0, egui::vec2(512.0, 300.0), 2.0, |app| app);
        let key = |rig: &mut Rig, key| press(rig, Modifiers::NONE, key);
        key(&mut rig, Key::F10);
        assert_eq!(at(&rig), "menu.file");
        for _ in crate::menus::MENUS {
            if at(&rig) == menu || at(&rig).is_empty() {
                break;
            }
            key(&mut rig, Key::ArrowRight);
        }
        let folded = at(&rig) != menu;
        key(&mut rig, Key::ArrowDown);
        if folded {
            // The overflow rows are submenus with accessible names but no automation keys.
            let on_title = |rig: &Rig| {
                let tree = rig.tree();
                tree.name_of(tree.focused_key()) == Some(title)
            };
            for _ in crate::menus::MENUS {
                if on_title(&rig) {
                    break;
                }
                key(&mut rig, Key::ArrowDown);
            }
            assert!(on_title(&rig), "could not reach {title} in the overflow menu");
            key(&mut rig, Key::ArrowRight);
        }
        let first = at(&rig);
        assert!(shown(&rig, &first), "{title} opens with {first} in sight");
        key(&mut rig, Key::End);
        let last = at(&rig);
        assert!(last != first && shown(&rig, &last), "{title} should reveal {last} on End");
        key(&mut rig, Key::Home);
        assert_eq!(at(&rig), first);
        assert!(shown(&rig, &first) && rig.has(&last) && !shown(&rig, &last), "{title} should overflow on Home");
        let over = rig.rect(&first).center();
        for _ in 0..30 {
            if shown(&rig, &last) {
                break;
            }
            rig.send("ui.scroll", json!({"x": over.x, "y": over.y, "dy": -60.0}));
            rig.frames(4);
        }
        assert!(shown(&rig, &last), "{title} should reveal {last} with the wheel");
        key(&mut rig, Key::Escape);
        key(&mut rig, Key::Escape);
        assert!(!rig.has(&last), "{title} should close");
    }
}

/// LoopCraft puts none of its menus in the system's menu bar, so on macOS they are in the window as
/// on every other system: each title shows, and a click and F10 open them.
#[test]
fn the_main_menus_are_in_the_window_on_macos() {
    for size in [egui::vec2(1910.0, 983.0), egui::vec2(1024.0, 600.0)] {
        let mut rig = Rig::sized(Session::default(), 1.0 / 60.0, size, 1.0, |app| app);
        craft::ui::testing::windows::set_os(&rig.h.ctx, craft::host::target::Os::Mac);
        rig.frames(4);
        for (title, menu) in crate::menus::MENUS {
            assert!(rig.has(menu), "{title} shows at {size:?}");
        }
        rig.click("menu.options");
        rig.click("menu.options.stepEdit");
        assert!(rig.app().session.record.step_edit, "a clicked row runs its command");
        press(&mut rig, Modifiers::NONE, Key::F10);
        assert_eq!(at(&rig), "menu.file");
        press(&mut rig, Modifiers::NONE, Key::ArrowDown);
        assert!(rig.has("menu.file.new"), "Down opens the menu the keyboard is on");
    }
}
