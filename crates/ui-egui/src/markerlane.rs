//! The playlist's marker lane, under the ruler while the song has markers: each time marker a
//! tab in the colour of what it does, with a line down the grid. Click a tab to jump there, drag
//! it to move the marker (on the grid; Alt: off it), double-click it (or Ctrl+click its left edge)
//! to select the time up to the next marker or the song end, right-click for what it does to song
//! playback (where a jump goes, and the line jumps wait for), to rename it or to delete it.
//! Everything it does is a command (`transport.seek`, `playlist.selectTime`, `marker.set`,
//! `marker.remove`, `playlist.quantizeJumps`). A change of time signature is a flag of the tempo
//! and signature lane while that shows.

use craft::behavior::EditEvent;
use craft::timeline::ui::{MarkerEdit, MarkerGestures, MarkerStrip};
use craft::timeline::{MarkerColor, MarkerId, SnapTargets};
use craft::ui::contract::{Props as _, Show as _, ShowContainer as _};
use craft::ui::display::Divider;
use craft::ui::menu::{Menu, MenuItem};
use craft::ui::runtime::env::Env;
use egui::Ui;
use loopcraft_project::perform::Quantize;
use loopcraft_project::{MarkerKind, Project};
use serde_json::json;

use crate::LoopcraftApp;
use crate::grid;

/// The keys of the marker menu's rows: `playlist.marker.menu.<item>`.
const MENU: &str = "playlist.marker.menu";
const HINT: &str = "Time marker. Click or press Enter to jump. Drag to move, holding Alt to move off the grid. Double-click, Ctrl+click the left edge or press Ctrl+Enter (Cmd+Enter on macOS) to select the section. Right-click to rename and more.";

/// The markers the lane shows: all but the changes of signature while the tempo lane shows them.
pub(crate) fn shown(project: &Project, tempo_lane: bool) -> Vec<usize> {
    project.markers.iter().enumerate().filter(|(_, m)| !(tempo_lane && m.kind == MarkerKind::Signature)).map(|(i, _)| i).collect()
}

/// An arrangement can have its own opening signature. Only that marker stays at tick zero.
pub(crate) fn opening_signature(project: &Project) -> Option<MarkerId> {
    project.markers.iter().position(|m| m.tick == 0 && m.kind == MarkerKind::Signature).map(|i| MarkerId(i as u64))
}

/// Plain and sample flags share the signature lane's accent so their narrow tips stand out.
pub(crate) fn accent(ui: &Ui) -> [u8; 3] {
    let color = egui::Color32::from(craft::theme::Srgba::from(Env::of(ui).tokens.color.accent.indicator));
    [color.r(), color.g(), color.b()]
}

/// The framework palette distinguishes the playback actions. Each also has a name.
pub(crate) fn color(kind: MarkerKind) -> MarkerColor {
    MarkerColor(match kind {
        MarkerKind::Plain => 0,
        MarkerKind::Loop => 5,
        MarkerKind::End => 6,
        MarkerKind::Signature => 7,
        MarkerKind::Jump => 4,
        MarkerKind::Pause => 15,
        MarkerKind::Stop => 14,
        MarkerKind::Record => 11,
        MarkerKind::Skip => 10,
    })
}

/// The marker lane the playlist places in its track stack: reads the time axis from the
/// `TimelineView` env and snaps to the song grid.
pub(crate) fn show(app: &mut LoopcraftApp, ui: &mut Ui, project: &Project, marks: &[usize], targets: &SnapTargets) {
    let opening = opening_signature(project);
    let plain = accent(ui);
    let markers: Vec<craft::timeline::Marker> = marks
        .iter()
        .filter_map(|&i| {
            let marker = project.markers.get(i)?;
            let id = MarkerId(i as u64);
            Some(craft::timeline::Marker {
                id,
                comment: if Some(id) == opening {
                    "Opening time signature: click to jump, double-click to select its section, right-click to edit".to_owned()
                } else {
                    String::new()
                },
                start: grid::tick(marker.tick as f32),
                name: marker.name.clone(),
                color: color(marker.kind),
                custom: (marker.kind == MarkerKind::Plain).then_some(plain),
                ..craft::timeline::Marker::default()
            })
        })
        .collect();
    let out = MarkerStrip::new("Markers", &markers)
        .gestures(MarkerGestures::Point)
        .fixed(opening.as_slice())
        .tab_stops()
        .enter_seeks()
        .marker_keys("playlist")
        .snap(targets)
        .tooltip(HINT)
        .show(ui);
    // Read by the piano roll's shortcut capture before the next frame dispatches its keys.
    app.piano.marker_focused |= craft::ui::runtime::focus::is_focused(ui.ctx(), out.response.id);
    let at = |id: MarkerId| usize::try_from(id.0).ok().and_then(|i| Some((i, project.markers.get(i)?)));
    for edit in &out.edits {
        match edit {
            MarkerEdit::Pressed(id) => {
                if let Some((i, marker)) = at(*id) {
                    let edge = craft::timeline::ui::time_axis(&Env::of(ui).view()).is_some_and(|axis| {
                        let x = axis.x_of(grid::tick(marker.tick as f32), out.response.rect.left());
                        ui.input(|input| input.modifiers.command && input.pointer.interact_pos().is_some_and(|at| at.x < x))
                    });
                    if edge {
                        app.exec("playlist.selectTime", json!({"marker":i}));
                    } else {
                        app.exec("transport.seek", json!({"tick": marker.tick}));
                    }
                }
            }
            MarkerEdit::Open(id) => {
                if let Some((i, _)) = at(*id) {
                    app.exec("playlist.selectTime", json!({"marker":i}));
                }
            }
            MarkerEdit::Delete(id) => {
                if let Some((i, _)) = at(*id) {
                    app.exec("marker.remove", json!({"marker": i}));
                    return;
                }
            }
            _ => {}
        }
    }
    // The drag is applied once, on its release: a move re-sorts the markers, and the strip holds the marker by its
    // place among them until then. A press that never moved commits no span.
    if let Some(EditEvent::Commit { after, .. }) = &out.span
        && let Some((i, marker)) = at(after.id)
    {
        // Commit the position the strip previewed, even if Alt was released before the pointer.
        let tick = grid::app_tick(after.start).round().max(0.0) as u32;
        if tick != marker.tick {
            app.exec("marker.set", json!({"marker": i, "tick": tick}));
        }
    }
    // The strip holds the marker a right-click named for as long as the menu it opened stays open.
    if let Some((i, _)) = out.context_held.and_then(at) {
        menu(app, ui, &out.response, project, i);
    }
}

/// A marker's right-click menu (`playlist.marker.menu.<kind>`, `….delete`): what the marker does;
/// for a jump, the marker it goes to (`….jump.<marker>`, `….jump.start`), and the line every
/// jump waits for (`….quantize.<line>`).
fn menu(app: &mut LoopcraftApp, ui: &mut Ui, opener: &egui::Response, project: &Project, i: usize) {
    let Some(marker) = project.markers.get(i) else {
        return;
    };
    Menu::context("Marker", opener).show(ui, |ui, _| {
        for (kind, label) in MarkerKind::ACTIONS {
            let id = json!(kind).as_str().unwrap_or_default().to_string();
            if kind == MarkerKind::Jump {
                Menu::submenu_row_keyed(ui, label, format!("{MENU}.{id}"), true, None, |ui, _| {
                    let jumps = |to: u32| marker.kind == MarkerKind::Jump && marker.to == to;
                    let targets = project.markers.iter().enumerate().filter(|(j, m)| *j != i && m.kind != MarkerKind::Signature);
                    for (item, name, to) in
                        std::iter::once(("start".to_string(), "The start of the song", 0)).chain(targets.map(|(j, m)| (j.to_string(), m.name.as_str(), m.tick)))
                    {
                        let row = MenuItem::new(name.to_owned()).radio_mark(jumps(to)).automation_key(format!("{MENU}.jump.{item}"));
                        if row.show(ui).ran {
                            app.exec("marker.set", json!({"marker": i, "kind": kind, "to": to}));
                        }
                    }
                });
                continue;
            }
            let row = MenuItem::new(label).radio_mark(marker.kind == kind).automation_key(format!("{MENU}.{id}"));
            if row.show(ui).ran {
                app.exec("marker.set", json!({"marker": i, "kind": kind}));
            }
        }
        Menu::submenu_row_keyed(ui, "Quantise jumps", format!("{MENU}.quantize"), true, None, |ui, _| {
            for line in Quantize::ALL {
                let value = json!(line);
                let key = format!("{MENU}.quantize.{}", value.as_str().unwrap_or_default());
                if MenuItem::new(line.label()).radio_mark(project.jumps == line).automation_key(key).show(ui).ran {
                    app.exec("playlist.quantizeJumps", json!({"value": value}));
                }
            }
        });
        Divider::horizontal().show(ui);
        let (item, title) = if marker.kind == MarkerKind::Signature { ("Time signature…", "Time signature") } else { ("Rename…", "Rename marker") };
        if MenuItem::new(item).automation_key(format!("{MENU}.rename")).show(ui).ran {
            app.ask(title, &marker.name, "marker.set", json!({"marker":i}));
        }
        if MenuItem::new("Delete").automation_key(format!("{MENU}.delete")).show(ui).ran {
            app.exec("marker.remove", json!({"marker": i}));
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rig::Rig;

    #[test]
    fn only_the_opening_signature_is_anchored_in_the_marker_lane() {
        let mut rig = Rig::with(loopcraft_engine::Session::default(), 1.0 / 60.0);
        rig.run("playlist.tempoLane", json!({"open": false}));
        rig.run("playlist.timeSignature", json!({"start": 0, "end": 1152, "name": "3/4"}));
        rig.run("playlist.addClip", json!({"track": 0, "start": 0, "len": 3072}));
        rig.run("transport.mode", json!({"mode": "song"}));
        rig.run("transport.seek", json!({"tick": 384}));
        let first = rig.rect("playlist.marker.0").center();
        rig.click_at(first, json!({}));
        assert_eq!(rig.app().transport.tick, 0.0, "a click still seeks to the opening");
        let bar = egui::vec2(288.0 * rig.app().playlist.px_per_tick(), 0.0);
        rig.drag(first, first + bar);
        assert_eq!(rig.app().session.project.markers[0].tick, 0);
        assert!(rig.app().status.is_empty(), "a fixed flag must not ask the engine to move it: {}", rig.app().status);
        let next = rig.rect("playlist.marker.1").center();
        rig.drag(next, next + bar);
        assert_eq!(rig.app().session.project.markers[1].tick, 1152 + 288);
    }

    #[test]
    fn a_focused_marker_selects_its_section_from_the_keyboard() {
        const BAR: u32 = 384;
        let mut rig = Rig::with(loopcraft_engine::Session::default(), 1.0 / 60.0);
        rig.run("playlist.addClip", json!({"track": 0, "start": 0, "len": 8 * BAR}));
        for (bar, name) in [(0, "Intro"), (2, "Verse"), (6, "Outro")] {
            rig.run("marker.add", json!({"tick": bar * BAR, "name": name}));
        }
        rig.run("transport.mode", json!({"mode": "song"}));
        rig.send("ui.focus", json!({"id":"playlist.marker.0"}));
        assert_eq!(rig.focused().as_deref(), Some("playlist.marker.0"));
        rig.key("Tab");
        assert_eq!(rig.focused().as_deref(), Some("playlist.marker.1"));
        rig.send("ui.key", json!({"key": "Enter", "ctrl": true}));
        assert_eq!(rig.app().session.view.arrange.time, Some((2 * BAR, 6 * BAR)));
        assert_eq!(rig.app().transport.tick, 0.0);
        rig.key("Enter");
        assert_eq!(rig.app().transport.tick, f64::from(2 * BAR));
    }

    #[test]
    fn a_focused_marker_keeps_ctrl_enter_with_the_pointer_over_the_piano_roll() {
        const BAR: u32 = 384;
        let mut session = loopcraft_engine::Session::default();
        let view = loopcraft_engine::View { browser: false, channel_rack: false, mixer: false, playlist: true, piano_roll: true, ..Default::default() };
        session.view = view;
        session.view.floating.piano_roll = true;
        let mut rig = Rig::windows(session, 1.0 / 60.0, |app| app);
        rig.run("playlist.addClip", json!({"track": 0, "start": 0, "len": 8 * BAR}));
        for (bar, name) in [(0, "Intro"), (2, "Verse"), (6, "Outro")] {
            rig.run("marker.add", json!({"tick": bar * BAR, "name": name}));
        }
        // Notes selected in the roll, so the ruler fit would change its range if it took the key.
        rig.run("note.add", json!({"start": 24, "len": 120, "key": 60}));
        rig.h.state_mut().piano.selected = vec![0];
        rig.frames(3);
        let body = rig.rect("piano");
        assert!(!body.contains(rig.rect("playlist.marker.1").center()));
        rig.send("ui.focus", json!({"id": "playlist.marker.1"}));
        rig.send("ui.move", json!({"x": body.center().x, "y": body.center().y}));
        assert_eq!(rig.focused().as_deref(), Some("playlist.marker.1"));
        rig.send("ui.key", json!({"key": "Enter", "ctrl": true}));
        assert_eq!(rig.app().session.view.arrange.time, Some((2 * BAR, 6 * BAR)));
        assert_eq!(rig.app().session.view.piano.range, None);
    }
}
