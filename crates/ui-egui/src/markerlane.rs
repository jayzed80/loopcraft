//! The playlist's marker lane, under the ruler while the song has markers: each time marker a
//! tab in the colour of what it does, with a line down the grid. Click a tab to jump there, drag
//! it to move the marker (on the grid; Alt: off it), double-click it (or Ctrl+click its left edge)
//! to select the time up to the next marker or the song end, right-click for what it does to song
//! playback (where a jump goes, and the line jumps wait for), to rename it or to delete it.
//! Everything it does is a command (`transport.seek`, `playlist.selectTime`, `marker.set`,
//! `marker.remove`, `playlist.quantizeJumps`). A change of time signature is a flag of the tempo
//! and signature lane while that shows.

use egui::{Align2, Color32, Rect, Sense, Shape, Stroke, Ui, pos2, vec2};
use loopcraft_project::perform::Quantize;
use loopcraft_project::{Marker, MarkerKind, Project};
use serde_json::json;

use crate::tempolane::Place;
use crate::theme::{self as t, font, line};
use crate::{LoopcraftApp, widgets};

pub(crate) const HEIGHT: f32 = 17.0;
/// How far a tab's right edge leans out at its foot, as a part of the lane's height; the room
/// its label has either side.
const SLANT: f32 = 0.45;
const PAD: f32 = 5.0;

/// What the lane keeps between frames.
#[derive(Default)]
pub(crate) struct State {
    /// The marker being dragged, by its place among the markers (which a move can change).
    drag: Option<usize>,
}

/// The markers the lane shows: all but the changes of signature while the tempo lane shows them.
pub(crate) fn shown(project: &Project, tempo_lane: bool) -> Vec<usize> {
    project.markers.iter().enumerate().filter(|(_, m)| !(tempo_lane && m.kind == MarkerKind::Signature)).map(|(i, _)| i).collect()
}

/// The colour of what a marker does.
pub(crate) fn color(kind: MarkerKind) -> Color32 {
    match kind {
        MarkerKind::Plain => t::ACCENT(),
        MarkerKind::Loop => t::LED(),
        MarkerKind::End => t::RECORD(),
        MarkerKind::Signature => t::STEP_B_ON(),
        MarkerKind::Jump => t::TREE_CHANNELS(),
        MarkerKind::Pause => t::TREE_PATTERNS(),
        MarkerKind::Stop => t::TREE_HISTORY(),
        MarkerKind::Record => t::TREE_PLUGINS(),
        MarkerKind::Skip => t::TREE_EFFECTS(),
    }
}

/// The tab of a marker at `x`, `wide` across its top, in `lane`: its top inset a point, its right
/// edge leaning out to the foot.
fn tab(lane: Rect, x: f32, wide: f32) -> Vec<egui::Pos2> {
    let (top, foot) = (lane.top() + 1.0, lane.bottom());
    vec![pos2(x, top), pos2(x + wide, top), pos2(x + wide + SLANT * lane.height(), foot), pos2(x, foot)]
}

/// The lane in `place.lane`, its markers' lines down to `foot`; `snap` is the grid line nearest a
/// pointer's x.
pub(crate) fn show(app: &mut LoopcraftApp, ui: &mut Ui, project: &Project, place: &Place, marks: &[usize], foot: f32, snap: &dyn Fn(f32) -> u32) {
    let (lane, head) = (place.lane, place.head);
    let p = ui.painter().with_clip_rect(lane.union(head));
    p.rect_filled(lane, 0.0, widgets::tint(t::RULER(), -0.12));
    p.rect_filled(head, 0.0, t::INSET());
    p.text(head.left_center() + vec2(6.0, 0.0), Align2::LEFT_CENTER, "Markers", font(12.0), t::TEXT_DIM());
    p.line_segment([head.left_bottom(), lane.right_bottom()], line(t::BORDER()));
    let down = ui.painter().with_clip_rect(Rect::from_min_max(lane.min, pos2(lane.right(), foot)));
    let hint = "Time marker: click or press Enter to jump, drag to move (Alt: off the grid), double-click, Ctrl+click its left edge or press Ctrl+Enter (Cmd+Enter on Mac) to select up to the next marker, right-click to rename and more";
    for (i, marker) in marks.iter().filter_map(|i| Some((*i, project.markers.get(*i)?))) {
        let x = place.x_of(marker.tick as f32);
        let wide = p.layout_no_wrap(marker.name.clone(), font(12.0), Color32::WHITE).size().x + 2.0 * PAD;
        let shape = tab(lane, x, wide);
        let bounds = Rect::from_min_max(pos2(x, lane.top()), pos2(x + wide + SLANT * lane.height(), lane.bottom()));
        if bounds.right() < lane.left() || x > lane.right() {
            continue;
        }
        let resp = widgets::hit(app, ui, &format!("playlist.marker{i}"), bounds.intersect(lane), Sense::click_and_drag(), hint);
        let (kind, lit) = (color(marker.kind), widgets::hover(&p, &resp));
        p.add(Shape::convex_polygon(shape, widgets::mix(t::RULER(), kind, 0.22 + 0.18 * lit), Stroke::new(1.0, kind.gamma_multiply(0.6))));
        down.line_segment([pos2(x, lane.top()), pos2(x, foot)], Stroke::new(1.0, kind.gamma_multiply(0.45)));
        p.with_clip_rect(bounds.intersect(lane)).text(pos2(x + PAD, lane.center().y + 0.5), Align2::LEFT_CENTER, &marker.name, font(12.0), kind);
        if resp.drag_started_by(egui::PointerButton::Primary) {
            app.playlist.markers.drag = Some(i);
        }
        let edge = resp.interact_pointer_pos().is_some_and(|at| at.x < x + PAD) && ui.input(|input| input.modifiers.command);
        let select = resp.has_focus() && ui.input_mut(|input| input.consume_key(egui::Modifiers::COMMAND, egui::Key::Enter));
        if select || resp.double_clicked() || (edge && resp.clicked()) {
            app.exec("playlist.selectTime", json!({"marker": i}));
        } else if resp.clicked() {
            app.exec("transport.seek", json!({"tick": marker.tick}));
        }
        menu(app, &resp, project, i, marker);
    }
    // The marker held moves with the pointer, whatever place among the others that gives it.
    let Some(i) = app.playlist.markers.drag else { return };
    let (down, at) = ui.input(|input| (input.pointer.primary_down(), input.pointer.interact_pos()));
    let (Some(pos), Some(marker), true) = (at, project.markers.get(i), down) else {
        app.playlist.markers.drag = None;
        return;
    };
    let to = snap(pos.x);
    if to != marker.tick {
        let moved = app.exec("marker.set", json!({"marker": i, "tick": to, "drag": app.drag_key("marker")}));
        app.playlist.markers.drag = moved.as_ref().and_then(|m| m["marker"].as_u64()).map_or(Some(i), |at| Some(at as usize));
    }
}

/// A marker's right-click menu (`playlist.marker.menu.<kind>`, `….delete`): what the marker does;
/// for a jump, the marker it goes to (`….jump.<marker>`, `….jump.start`), and the line every
/// jump waits for (`….quantize.<line>`).
fn menu(app: &mut LoopcraftApp, resp: &egui::Response, project: &Project, i: usize, marker: &Marker) {
    const MENU: &str = "playlist.marker.menu";
    resp.context_menu(|ui| {
        for (kind, label) in MarkerKind::ACTIONS {
            let id = json!(kind).as_str().unwrap_or_default().to_string();
            if kind == MarkerKind::Jump {
                let entry = widgets::sub_menu(ui, label, |ui| {
                    let jumps = |to: u32| marker.kind == MarkerKind::Jump && marker.to == to;
                    let targets = project.markers.iter().enumerate().filter(|(j, m)| *j != i && m.kind != MarkerKind::Signature);
                    for (item, name, to) in
                        std::iter::once(("start".to_string(), "The start of the song", 0)).chain(targets.map(|(j, m)| (j.to_string(), m.name.as_str(), m.tick)))
                    {
                        let row = widgets::MenuRow::new(name).mark(widgets::Mark::Radio(jumps(to)));
                        if widgets::menu_entry(app, ui, &format!("{MENU}.jump"), &item, name, row, true) {
                            app.exec("marker.set", json!({"marker": i, "kind": kind, "to": to}));
                        }
                    }
                });
                widgets::submenu(app, ui, &format!("{MENU}.{id}"), label, &entry);
                continue;
            }
            let row = widgets::MenuRow::new(label).mark(widgets::Mark::Radio(marker.kind == kind));
            if widgets::menu_entry(app, ui, MENU, &id, label, row, true) {
                app.exec("marker.set", json!({"marker": i, "kind": kind}));
            }
        }
        let entry = widgets::sub_menu(ui, "Quantise jumps", |ui| {
            for line in Quantize::ALL {
                let value = json!(line);
                let row = widgets::MenuRow::new(line.label()).mark(widgets::Mark::Radio(project.jumps == line));
                if widgets::menu_entry(app, ui, &format!("{MENU}.quantize"), value.as_str().unwrap_or_default(), line.label(), row, true) {
                    app.exec("playlist.quantizeJumps", json!({"value": value}));
                }
            }
        });
        widgets::submenu(app, ui, &format!("{MENU}.quantize"), "Quantise jumps", &entry);
        ui.separator();
        let (item, title) = if marker.kind == MarkerKind::Signature { ("Time signature…", "Time signature") } else { ("Rename…", "Rename marker") };
        if widgets::menu_item(app, ui, MENU, "rename", item, true) {
            app.ask(title, &marker.name, "marker.set", json!({"marker": i}));
        }
        if widgets::menu_item(app, ui, MENU, "delete", "Delete", true) {
            app.exec("marker.remove", json!({"marker": i}));
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rig::Rig;

    #[test]
    fn a_focused_marker_selects_its_section_from_the_keyboard() {
        const BAR: u32 = 384;
        let mut rig = Rig::with(loopcraft_engine::Session::default(), 1.0 / 60.0);
        rig.run("playlist.addClip", json!({"track": 0, "start": 0, "len": 8 * BAR}));
        for (bar, name) in [(0, "Intro"), (2, "Verse"), (6, "Outro")] {
            rig.run("marker.add", json!({"tick": bar * BAR, "name": name}));
        }
        rig.run("transport.mode", json!({"mode": "song"}));
        rig.h.ctx.memory_mut(|m| m.request_focus(egui::Id::unique("playlist.marker0")));
        rig.key("Tab");
        assert!(rig.h.ctx.memory(|m| m.has_focus(egui::Id::unique("playlist.marker1"))));
        rig.send("ui.key", json!({"key": "Enter", "ctrl": true}));
        assert_eq!(rig.app().session.view.arrange.time, Some((2 * BAR, 6 * BAR)));
        assert_eq!(rig.app().transport.tick, 0.0);
        rig.key("Enter");
        assert_eq!(rig.app().transport.tick, f64::from(2 * BAR));
    }
}
