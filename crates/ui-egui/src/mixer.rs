//! The mixer: a strip per insert (name, mute, pan, stereo width, peak readout, fader, meter, and at its foot the
//! send it receives from the selected insert) and the selected insert's effect rack on the right.
//! The master's strip stays put at the left while the others scroll; lines along the foot of the
//! strips show where the selected insert goes.

use std::f32::consts::FRAC_PI_2;

use egui::{Align2, Pos2, Rect, Response, Sense, Shape, Stroke, Ui, pos2, vec2};
use loopcraft_engine::{MixerLayout, Session, presets, userpresets};
use loopcraft_project::{EffectSlot, MAX_EFFECTS};
use serde_json::{Value, json};

use crate::theme::{self as t, font, line};
use crate::widgets::Icon;
use crate::{FileDialog, LoopcraftApp, PluginTarget, focus, widgets};

const FX_W: f32 = 190.0;
/// The effect slots the rack shows at the least; it grows a row at a time up to [`MAX_EFFECTS`].
const SLOTS: usize = 10;
/// From one effect slot to the next.
const SLOT_H: f32 = 23.0;
/// Height of the routing row at the foot of a strip: the send knob, and under it the cables.
const SEND_H: f32 = 32.0;
/// Height of the peak readout over a strip's fader and meter.
const PEAK_H: f32 = 12.0;
/// Height of the scroll bar under the strips.
const SCROLL_H: f32 = 10.0;
/// Between the master's strip and the others.
const GAP: f32 = 6.0;

/// The sizes of a strip in a [`MixerLayout`].
struct Metrics {
    strip: f32,
    master: f32,
    /// Height of the name plate.
    head: f32,
    meter: f32,
    /// The name lies flat under the number (which leaves its height to the fader and the meter),
    /// and every meter carries a dB scale.
    large: bool,
}

fn metrics(layout: MixerLayout) -> Metrics {
    match layout {
        MixerLayout::Compact => Metrics { strip: 38.0, master: 50.0, head: 86.0, meter: 9.0, large: false },
        MixerLayout::Wide => Metrics { strip: 54.0, master: 64.0, head: 86.0, meter: 14.0, large: false },
        MixerLayout::Large => Metrics { strip: 76.0, master: 84.0, head: 36.0, meter: 22.0, large: true },
    }
}

/// What the mixer keeps from frame to frame; none of it is the project's.
#[derive(Default)]
pub struct State {
    /// How far the strips are scrolled, in points.
    scroll: f32,
    /// How far the effect rack is scrolled down, in points.
    rack: f32,
    /// The insert that was selected when the strips were last drawn, and how wide they were: a
    /// new selection scrolls into view, and it stays in view when the strips change width.
    shown: (usize, f32),
    /// The highest level each meter has shown since its readout was last clicked (linear gain).
    held: Vec<f32>,
    /// The session's [`Session::mixer_edits`] the peaks held were taken at.
    edits: u64,
    /// What is typed into the effect list of an empty slot.
    search: String,
}

impl State {
    /// Forgets the peaks held when the mixer tracks may have been renumbered since they were taken,
    /// by whatever path (a menu, an undo, a script, the control channel): they were other tracks'.
    /// Says whether it did.
    pub(crate) fn follow(&mut self, edits: u64) -> bool {
        let renumbered = std::mem::replace(&mut self.edits, edits) != edits;
        if renumbered {
            self.held.clear();
        }
        renumbered
    }

    /// Takes this frame's meter levels into the peaks held.
    pub(crate) fn hold(&mut self, meters: &[[f32; 2]]) {
        self.held.resize(meters.len(), 0.0);
        for (held, [l, r]) in self.held.iter_mut().zip(meters) {
            *held = held.max(*l).max(*r);
        }
    }
}

/// Fader travel ↔ gain: 80% of the travel is unity, the top is about +4 dB.
pub(crate) fn fader_to_gain(pos: f32) -> f32 {
    (pos.clamp(0.0, 1.0) / 0.8).powi(2)
}

pub(crate) fn gain_to_fader(gain: f32) -> f32 {
    (gain.max(0.0).sqrt() * 0.8).clamp(0.0, 1.0)
}

/// A linear gain in decibels, as the readouts show it.
fn db(gain: f32) -> String {
    if gain < 1e-4 { "-inf".to_string() } else { format!("{:+.1}", 20.0 * gain.log10()) }
}

/// A pan position (-1 to 1) as a screen reader says it: `30% left`.
pub(crate) fn pan_reading(pan: f32) -> String {
    match (pan * 100.0).round() as i32 {
        0 => "Centre".to_string(),
        left if left < 0 => format!("{}% left", -left),
        right => format!("{right}% right"),
    }
}

/// A linear gain as a screen reader says it: `-6.0 dB`.
pub(crate) fn db_reading(gain: f32) -> String {
    format!("{} dB", db(gain))
}

pub fn insert_name(session: &Session, i: usize) -> String {
    match session.project.mixer.get(i) {
        Some(ins) if !ins.name.is_empty() => ins.name.clone(),
        _ if i == 0 => "Master".into(),
        _ => format!("Insert {i}"),
    }
}

/// A right-click menu of commands on the control `id`, whose response is `resp` (label, command,
/// parameters): the one picked, if any. Agents click an item as `<id>.menu.<label>`, the label
/// spelled as [`widgets::menu_id`] has it.
pub(crate) fn menu<const N: usize>(
    app: &mut LoopcraftApp,
    resp: &Response,
    id: &str,
    items: impl FnOnce() -> [(&'static str, &'static str, Value); N],
) -> Option<(&'static str, Value)> {
    let mut picked = None;
    resp.context_menu(|ui| {
        let menu = format!("{id}.menu");
        for (label, command, params) in items() {
            let item = widgets::menu_id(label);
            let label = if command == "transport.halfSpeed" && app.session.half_speed_suspended().is_some() {
                "Half speed (suspended while audio recording is armed)"
            } else {
                label
            };
            // A switch is ticked while it is on.
            let row = widgets::MenuRow::new(label).mark(app.session.checked(command).map_or(widgets::Mark::None, widgets::Mark::Tick));
            if widgets::menu_entry(app, ui, &menu, &item, label, row, true) {
                picked = Some((command, params));
            }
        }
    });
    picked
}

/// What every control of a parameter offers on a right-click: an automation clip of `target`,
/// and a hardware controller for it.
pub(crate) fn target_items(target: Value) -> [(&'static str, &'static str, Value); 2] {
    [
        ("Create automation clip", "automation.add", json!({"target": target, "place": true})),
        ("Link to controller…", "controller.learn", json!({"target": target})),
    ]
}

/// The right-click menu of the control `id` (painted earlier this frame) over `target`.
pub(crate) fn target_menu(app: &mut LoopcraftApp, ui: &Ui, id: &str, target: Value) {
    if let Some((command, params)) = ui.ctx().read_response(egui::Id::unique(id)).and_then(|resp| menu(app, &resp, id, || target_items(target))) {
        app.exec(command, params);
    }
}

/// Mixer tracks were renumbered, or one took another's effects: the peaks held were other tracks'.
/// (The open effect editors see to themselves: `plugin::show_windows`.)
fn renumbered(app: &mut LoopcraftApp) {
    app.mixer.held.clear();
}

/// A click on strip `i`'s name plate: Ctrl+click (with Shift or without) adds it to the tracks
/// selected together or takes it out, Shift+click selects the run from the selected insert to
/// it, a plain click it alone.
fn pick(app: &mut LoopcraftApp, i: usize, (ctrl, shift): (bool, bool)) {
    let (now, was) = (app.session.insert, app.session.inserts());
    let picked: Vec<usize> = if ctrl && was.contains(&i) {
        was.into_iter().filter(|t| *t != i).collect()
    } else if ctrl {
        was.into_iter().chain([i]).collect()
    } else if shift {
        (now.min(i)..=now.max(i)).collect()
    } else {
        vec![i]
    };
    // The track clicked is selected, unless the click took it out of the selection.
    let Some(&focus) = picked.contains(&i).then_some(&i).or(picked.last()) else { return };
    app.exec("mixer.select", json!({"insert": focus, "inserts": picked}));
}

/// The strips as a grid for the keyboard: a column a strip, a row a control (name, mute, pan, width,
/// peak, fader, send). Left and Right go to the same control of the strip beside it, Up and Down
/// along the strip; every control stays a Tab stop.
fn cell(strip: usize, row: usize) -> focus::Cell {
    focus::Cell::at(grid(), strip, row)
}

fn grid() -> egui::Id {
    egui::Id::unique("mixer.strips")
}

pub fn show(app: &mut LoopcraftApp, ui: &mut Ui) {
    app.follow_mixer();
    let rect = ui.available_rect_before_wrap();
    ui.allocate_rect(rect, Sense::hover());
    app.mixer_under_drag(ui.layer_id());
    let p = ui.painter().clone();
    p.rect_filled(rect, 0.0, t::MIXER());
    let (strips, fx) = rect.split_left_right_at_x(rect.right() - FX_W);
    let m = metrics(app.session.view.mixer_layout);
    let (count, selected) = (app.session.project.mixer.len(), app.session.insert);
    // The master is pinned; the lane beside it holds the other strips, as far as they are scrolled.
    let lane = Rect::from_min_max(pos2(strips.left() + m.master + GAP, strips.top()), pos2(strips.right(), strips.bottom() - SCROLL_H));
    let (page, total) = (lane.width().max(1.0), m.strip * count.saturating_sub(1) as f32);
    // The strip an arrow sends the keyboard to comes into sight before the strips are laid out,
    // as the selected one does when it changes.
    let heading = app.focus.heading(grid()).map(|(strip, ..)| strip).filter(|strip| *strip < count);
    let state = &mut app.mixer;
    let selected_now = (std::mem::replace(&mut state.shown, (selected, m.strip)) != (selected, m.strip)).then_some(selected);
    for strip in heading.into_iter().chain(selected_now).filter(|strip| *strip > 0) {
        let x = m.strip * (strip - 1) as f32;
        state.scroll = state.scroll.max(x + m.strip - page).min(x);
    }
    if ui.rect_contains_pointer(lane) && !egui::Popup::is_any_open(ui.ctx()) {
        // There is nothing to scroll up and down here: the wheel goes along the strips either way.
        let delta = ui.input(|i| i.smooth_scroll_delta);
        state.scroll -= delta.x + delta.y;
    }
    state.scroll = state.scroll.clamp(0.0, (total - page).max(0.0));
    let scroll = state.scroll;

    strip(app, ui, 0, Rect::from_min_size(strips.min, vec2(m.master, lane.height())), &m);
    let mut lane_ui = ui.new_child(egui::UiBuilder::new().max_rect(lane));
    lane_ui.set_clip_rect(lane.intersect(ui.clip_rect()));
    let left_of = |i: usize| lane.left() - scroll + m.strip * i.saturating_sub(1) as f32;
    for i in 1..count {
        let strip_rect = Rect::from_min_size(pos2(left_of(i), lane.top()), vec2(m.strip, lane.height()));
        if lane_ui.is_rect_visible(strip_rect) {
            strip(app, &mut lane_ui, i, strip_rect, &m);
        }
    }
    // Where a cable meets strip `i`, and whether that strip is in sight.
    let foot = |i: usize| {
        let x = if i == 0 { strips.left() + m.master / 2.0 } else { left_of(i) + m.strip / 2.0 };
        (if i == 0 { x } else { x.clamp(lane.left(), lane.right()) }, i == 0 || lane.x_range().contains(x))
    };
    cables(app, &p.with_clip_rect(strips), foot, lane.bottom());

    let rail = Rect::from_min_max(lane.left_bottom(), strips.max);
    p.rect_filled(Rect::from_min_max(pos2(strips.left(), lane.bottom()), strips.max), 0.0, t::INSET());
    if let Some(to) = widgets::scrollbar(app, ui, &p, "mixer.scroll", rail, scroll, page, total, "Scroll through the mixer tracks") {
        app.mixer.scroll = to;
    }
    effects(app, ui, fx);
}

fn strip(app: &mut LoopcraftApp, ui: &mut Ui, i: usize, rect: Rect, m: &Metrics) {
    let project = app.session.project.clone();
    let Some(ins) = project.mixer.get(i) else { return };
    // To a screen reader a strip is a group named by its track, and its controls are named by
    // what they are within it: `Volume` in `Insert 3`.
    let strip_ui = widgets::group(app, ui, egui::Id::unique(("mixer.strip", i)), rect, || insert_name(&app.session, i));
    let ui = &strip_ui;
    let p = ui.painter().clone();
    let selected = app.session.insert == i;
    // The faders a drag on this one moves: the tracks selected together when it is one of them.
    let moved = Some(app.session.inserts()).filter(|many| many.contains(&i)).unwrap_or_else(|| vec![i]);
    let id = |what: &str| format!("mixer.{i}.{what}");
    let base = if moved.len() > 1 || selected { t::MIXER_SELECTED() } else { t::MIXER() };
    p.rect_filled(rect.shrink2(vec2(0.5, 0.0)), 0.0, base);
    p.line_segment([rect.right_top(), rect.right_bottom()], line(t::BORDER()));

    let head = Rect::from_min_size(rect.min, vec2(rect.width(), m.head));
    let head_resp = widgets::hit(
        app,
        ui,
        &id("select"),
        head,
        Sense::click(),
        "Mixer track: click to select and see its effects, Ctrl+click or Shift+click to select several and move their faders together, double-click to rename, right-click to move, copy, save or delete it",
    );
    app.focus.cell(ui, head_resp.id, cell(i, 0));
    widgets::access(app, ui, head_resp.id, |node| {
        node.set_label("Select track");
        node.set_selected(moved.len() > 1 || selected);
    });
    if head_resp.clicked() {
        pick(app, i, ui.input(|input| (input.modifiers.command, input.modifiers.shift)));
    }
    head_menu(app, &head_resp, i);
    // The track's number on its colour: lettered to read on whatever colour that is.
    let cap = if selected { t::LED() } else { t::rgb_of(ins.color) };
    widgets::raised(&p, Rect::from_min_size(rect.min, vec2(rect.width(), 16.0)).shrink(1.0), 2.0, cap.gamma_multiply(0.8), false);
    let number = if i == 0 { "M".to_string() } else { i.to_string() };
    p.text(pos2(rect.center().x, rect.top() + 8.0), Align2::CENTER_CENTER, number, font(10.0), widgets::ink(cap));
    let name_color = if project.insert_audible(i) { t::TEXT() } else { t::TEXT_DIM() };
    if m.large {
        widgets::label(&p, Rect::from_min_max(head.min + vec2(4.0, 17.0), head.max - vec2(3.0, 0.0)), &insert_name(&app.session, i), 11.0, name_color);
    } else {
        let galley = p.layout_no_wrap(insert_name(&app.session, i), font(11.0), name_color);
        // Rotated a quarter turn: reads bottom to top.
        let text_pos = pos2(rect.center().x - galley.size().y / 2.0, (head.bottom() - 2.0).min(rect.top() + 20.0 + galley.size().x.min(64.0)));
        p.with_clip_rect(head).add(egui::epaint::TextShape::new(text_pos, galley, t::TEXT()).with_angle(-FRAC_PI_2));
    }

    let cx = rect.center().x;
    let resp = widgets::led(
        app,
        ui,
        &id("mute"),
        Rect::from_center_size(pos2(cx, head.bottom() + 9.0), vec2(13.0, 13.0)),
        project.insert_audible(i),
        if i == 0 {
            "Mute: click to mute the master"
        } else {
            "Mute / solo: click to mute, right-click to solo, Ctrl+click to solo this track alone, Alt+click to solo it with the tracks routed into and out of it"
        },
    );
    app.focus.cell(ui, resp.id, cell(i, 1));
    widgets::access(app, ui, resp.id, |node| node.set_label("Audible"));
    if resp.clicked() {
        let held = ui.input(|input| input.modifiers);
        // The solo clicks do nothing on the master, which is never soloed: they don't mute it either.
        if held.command || held.alt {
            if i > 0 {
                app.exec(if held.command { "mixer.soloOnly" } else { "mixer.soloRouted" }, json!({"insert": i}));
            }
        } else {
            app.exec("mixer.set", json!({"insert": i, "muted": !ins.muted}));
        }
    }
    if resp.secondary_clicked() && i > 0 {
        app.exec("mixer.set", json!({"insert": i, "solo": !ins.solo}));
    }
    if let Some(v) = widgets::knob(
        app,
        ui,
        &id("pan"),
        Rect::from_center_size(pos2(cx, head.bottom() + 32.0), vec2(26.0, 26.0)),
        (ins.pan + 1.0) / 2.0,
        0.5,
        "Mixer track panning",
    ) {
        let key = app.drag_key(&id("pan"));
        app.exec("mixer.set", json!({"insert": i, "pan": v * 2.0 - 1.0, "drag": key}));
    }
    app.focus.cell(ui, egui::Id::unique(id("pan")), cell(i, 2).slider());
    widgets::access(app, ui, egui::Id::unique(id("pan")), |node| {
        node.set_label("Panning");
        node.set_value(pan_reading(ins.pan));
    });
    target_menu(app, ui, &id("pan"), json!({"type": "insert-pan", "insert": i}));

    let mut top = head.bottom() + 50.0;
    let bottom = rect.bottom() - SEND_H;
    let peak_space = PEAK_H + 3.0;
    let last_top = bottom - peak_space - 20.0;
    if top > last_top {
        return;
    }
    // In short panes the track menu carries width so the fader keeps its travel.
    let knob = Rect::from_center_size(pos2(cx, head.bottom() + 59.0), vec2(22.0, 22.0));
    if knob.bottom() + 5.0 <= last_top {
        top = knob.bottom() + 5.0;
        let width_id = id("width");
        let width_control = egui::Id::unique(width_id.as_str());
        let reading = format!("{:.1}%", ins.width * 100.0);
        let hint = format!("Stereo width: {reading} (double-click for 100%)");
        // Clockwise narrows toward mono, counterclockwise widens toward 200%.
        if let Some(v) = widgets::knob_with_direction::<false>(app, ui, &width_id, knob, ins.width / 2.0, 0.5, &hint) {
            let mut params = json!({"insert": i, "width": v * 2.0});
            if ui.ctx().is_being_dragged(width_control) {
                params["drag"] = json!(app.drag_key(&width_id));
            }
            app.exec("mixer.set", params);
        }
        app.focus.cell(ui, width_control, cell(i, 3).slider());
        widgets::access(app, ui, width_control, |node| {
            node.set_label("Stereo width");
            node.set_value(reading);
        });
    }
    let travel = Rect::from_min_max(pos2(rect.left() + 5.0, top + peak_space), pos2(rect.right() - 5.0, bottom));
    let held = peak(app, ui, i, Rect::from_min_max(pos2(rect.left() + 3.0, top), pos2(rect.right() - 3.0, top + PEAK_H)));
    app.focus.cell(ui, egui::Id::unique(id("peak")), cell(i, 4));
    send(app, ui, i, pos2(cx, rect.bottom() - SEND_H + 12.0));
    let slot = Rect::from_min_max(pos2(travel.left() + 6.0, travel.top()), pos2(travel.left() + 9.0, travel.bottom()));
    widgets::sunken(&p, slot.expand2(vec2(1.0, 0.0)), 1.0, t::FADER_SLOT());
    // Scale marks every 6 dB, longer at unity.
    let span = travel.height() - 10.0;
    for db in [6.0f32, 0.0, -6.0, -12.0, -18.0, -24.0, -36.0, -48.0] {
        let y = travel.bottom() - 5.0 - span * gain_to_fader(10f32.powf(db / 20.0));
        let len = if db == 0.0 { 5.0 } else { 3.0 };
        p.line_segment([pos2(slot.left() - 2.0 - len, y), pos2(slot.left() - 2.0, y)], line(t::TEXT_DIM().gamma_multiply(if db == 0.0 { 0.9 } else { 0.45 })));
    }
    let meter = Rect::from_min_max(pos2(travel.right() - m.meter, travel.top()), travel.right_bottom());
    widgets::meter(&p, meter, app.meters.get(i).copied().unwrap_or_default());
    let meter_y = |db: f32| meter.bottom() - 1.0 - (meter.height() - 2.0) * widgets::meter_frac(db);
    // The peak held, as a line across the meter.
    if held > 1e-4 {
        let stroke = line(if held > 1.0 { t::RECORD() } else { t::TEXT() });
        p.hline(meter.shrink(1.0).x_range(), meter_y(20.0 * held.log10()), stroke);
    }
    if i == 0 || m.large {
        // A dB scale beside the meter, where the strip is wide enough to leave room for one.
        for db in [0.0f32, 6.0, 12.0, 18.0, 24.0, 36.0] {
            let y = meter_y(-db);
            p.line_segment([pos2(meter.left() - 3.0, y), pos2(meter.left() - 1.0, y)], line(t::TEXT_DIM().gamma_multiply(0.6)));
            p.text(pos2(meter.left() - 4.0, y), Align2::RIGHT_CENTER, db.to_string(), font(8.0), t::TEXT_DIM());
        }
    }
    let fader = Rect::from_min_max(travel.min, pos2(meter.left() - 2.0, travel.bottom()));
    let reading = format!("Mixer track volume: {} dB (drag, with Alt for fine steps; double-click for 0 dB)", db(ins.volume));
    let resp = widgets::hit(app, ui, &id("volume"), fader, Sense::click_and_drag(), &reading);
    app.focus.cell(ui, resp.id, cell(i, 5).slider());
    let tools = || {
        let [automate, link] = target_items(json!({"type": "insert-volume", "insert": i}));
        [automate, link, ("Reset this track", "mixer.reset", json!({"insert": i}))]
    };
    if let Some((command, params)) = menu(app, &resp, &id("volume"), tools) {
        app.exec(command, params);
    }
    let pos = gain_to_fader(ins.volume);
    let cap = Rect::from_center_size(pos2(slot.center().x, travel.bottom() - 5.0 - span * pos), vec2(15.0, 13.0));
    let cap_color = widgets::tint(if i == 0 { t::LED() } else { t::FADER_CAP() }, 0.3 * widgets::hover(&p, &resp));
    p.rect_filled(cap.translate(vec2(0.0, 2.0)), 2.0, egui::Color32::from_black_alpha(80));
    widgets::raised(&p, cap, 2.0, cap_color, false);
    for dy in [-2.5, 0.0, 2.5] {
        p.line_segment([cap.left_center() + vec2(2.5, dy), cap.right_center() + vec2(-2.5, dy)], line(widgets::tint(cap_color, -0.45)));
    }
    if resp.is_pointer_button_down_on() && ui.input(|input| input.pointer.primary_down()) {
        // The level reads beside the cap while it is held, wherever the pointer strays.
        app.hint = reading;
        let tip = ui.ctx().layer_painter(egui::LayerId::new(egui::Order::Tooltip, egui::Id::unique("mixer.reading")));
        let galley = tip.layout_no_wrap(format!("{} dB", db(ins.volume)), font(11.0), t::TEXT());
        let tag = Rect::from_min_size(pos2(cap.right() + 6.0, cap.center().y - galley.size().y / 2.0 - 3.0), galley.size() + vec2(10.0, 6.0));
        tip.rect_filled(tag, 3.0, t::INSET_DARK());
        tip.rect_stroke(tag, 3.0, line(t::BORDER()), egui::StrokeKind::Inside);
        tip.galley(tag.min + vec2(5.0, 3.0), galley, t::TEXT());
    }
    widgets::access(app, ui, resp.id, |node| {
        focus::slider(node, pos, Some(db_reading(ins.volume)));
        node.set_label("Volume");
    });
    let new = if resp.double_clicked() {
        Some(0.8)
    } else if let Some(nudge) = app.focus.nudge(ui, &resp) {
        Some(nudge.of(pos, 0.8))
    } else if ui.input(|input| input.modifiers.alt) {
        // A tenth of the travel for the same way of the pointer, from where the cap is.
        widgets::drag_amount(ui, &resp, span * 10.0).map(|by| pos + by)
    } else {
        resp.interact_pointer_pos().filter(|_| resp.dragged()).map(|ptr| (travel.bottom() - 5.0 - ptr.y) / span)
    };
    if let Some(pos) = new {
        // Every fader moved goes to the same level at once, in one command.
        let mut params = json!({"insert": i, "volume": fader_to_gain(pos), "drag": app.drag_key(&id("volume"))});
        if moved.len() > 1 {
            params["inserts"] = json!(moved);
        }
        app.exec("mixer.set", params);
    }
}

/// The right-click menu of strip `i`'s name plate (a double-click renames too): what is done to a
/// mixer track as a whole.
fn head_menu(app: &mut LoopcraftApp, resp: &Response, i: usize) {
    let project = app.session.project.clone();
    let Some(ins) = project.mixer.get(i) else { return };
    let last = project.mixer.len().saturating_sub(1);
    let menu = format!("mixer.{i}.menu");
    let (mut rename, mut color, mut picked) = (resp.double_clicked(), None, None);
    resp.context_menu(|ui| {
        rename |= widgets::menu_item(app, ui, &menu, "rename", "Rename…", true);
        color = widgets::color_menu(app, ui, &menu, ins.color, "Mixer track colour");
        ui.separator();
        let channel = app.session.channel;
        let routed = project.channels.get(channel);
        let route = routed.map_or_else(|| "Route selected channel here".to_string(), |ch| format!("Route {} here", ch.name));
        if widgets::menu_item(app, ui, &menu, "routeChannel", &route, routed.is_some_and(|ch| ch.insert != i)) {
            picked = Some(("channel.set", json!({"channel": channel, "insert": i})));
        }
        let entry = widgets::sub_menu(ui, "Copy state to", |ui| {
            egui::ScrollArea::vertical().max_height(320.0).show(ui, |ui| {
                for to in (0..=last).filter(|to| *to != i) {
                    let name = insert_name(&app.session, to);
                    if widgets::menu_item(app, ui, &menu, &format!("copyTo{to}"), &name, true) {
                        picked = Some(("mixer.duplicate", json!({"insert": i, "to": to})));
                    }
                }
            });
        });
        widgets::submenu(app, ui, &format!("{menu}.copyTo"), "Copy state to", &entry);
        let polarity = widgets::MenuRow::new("Reverse polarity").mark(widgets::Mark::Tick(ins.invert));
        if widgets::menu_entry(app, ui, &menu, "polarity", "Reverse polarity", polarity, true) {
            picked = Some(("mixer.set", json!({"insert": i, "invert": !ins.invert})));
        }
        let entry = widgets::sub_menu(ui, "Stereo width", |ui| {
            for (label, width) in [("Mono", 0.0), ("50%", 0.5), ("100%", 1.0), ("150%", 1.5), ("200%", 2.0)] {
                let row = widgets::MenuRow::new(label).mark(widgets::Mark::Radio((ins.width - width).abs() < 1e-3));
                if widgets::menu_entry(app, ui, &menu, &format!("width{}", (width * 100.0) as u32), label, row, true) {
                    picked = Some(("mixer.set", json!({"insert": i, "width": width})));
                }
            }
        });
        widgets::submenu(app, ui, &format!("{menu}.width"), "Stereo width", &entry);
        ui.separator();
        for (label, command, params, enabled) in [
            ("Move left", "mixer.moveInsert", json!({"insert": i, "to": i.saturating_sub(1)}), i > 1),
            ("Move right", "mixer.moveInsert", json!({"insert": i, "to": i + 1}), i > 0 && i < last),
            ("Solo with its routing", "mixer.soloRouted", json!({"insert": i}), i > 0),
            ("Add track after", "mixer.addInsert", json!({"after": i}), true),
            ("Save state…", "mixer.saveState", json!({"insert": i}), true),
            ("Load state…", "mixer.loadState", json!({"insert": i}), true),
            ("Reset", "mixer.reset", json!({"insert": i}), true),
            ("Delete track", "mixer.removeInsert", json!({"insert": i}), i > 0),
        ] {
            if widgets::menu_item(app, ui, &menu, &widgets::menu_id(label), label, enabled) {
                picked = Some((command, params));
            }
        }
    });
    if rename {
        let name = insert_name(&app.session, i);
        app.ask("Rename mixer track", &name, "mixer.set", json!({"insert": i}));
    }
    if let Some(color) = color {
        app.exec("mixer.set", json!({"insert": i, "color": color}));
    }
    let Some((command, mut params)) = picked else { return };
    // The state files are picked in the host's dialog; a programmatic call names its path.
    if let Some(dialog) = FileDialog::of_state(command) {
        let Some(path) = app.pick(dialog) else { return };
        params["path"] = json!(path);
    }
    if !matches!(command, "channel.set" | "mixer.set" | "mixer.saveState" | "mixer.soloRouted") {
        renumbered(app);
    }
    app.exec(command, params);
}

/// The peak readout over strip `i`'s meter: the highest level since it was last clicked, in dB.
/// It stays red once the track went over full scale, until it is clicked. Returns the peak held.
fn peak(app: &mut LoopcraftApp, ui: &Ui, i: usize, rect: Rect) -> f32 {
    let held = app.mixer.held.get(i).copied().unwrap_or(0.0);
    let clipped = held > 1.0;
    let hint = if clipped { "Peak: this track went over 0 dB and clips; click to reset" } else { "Peak level since the last reset, in dB: click to reset" };
    let resp = widgets::hit(app, ui, &format!("mixer.{i}.peak"), rect, Sense::click(), hint);
    // The number it shows is told too, not only painted.
    widgets::access(app, ui, resp.id, |node| node.set_value(db(held)));
    if resp.clicked()
        && let Some(held) = app.mixer.held.get_mut(i)
    {
        *held = 0.0;
    }
    let p = ui.painter();
    widgets::sunken(p, rect, 2.0, if clipped { t::RECORD() } else { t::INSET_DARK() });
    p.with_clip_rect(rect).text(rect.center(), Align2::CENTER_CENTER, db(held), font(9.0), if clipped { t::TEXT_DARK() } else { t::TEXT_DIM() });
    held
}

/// The routing control at the foot of strip `i`: how much of the selected insert it receives (its
/// light is the accent colour when that feeds the sidechain bus), or on the master whether the
/// selected insert feeds it. Right-click for the routing menu. The selected strip and the master's
/// own selection show none.
fn send(app: &mut LoopcraftApp, ui: &Ui, i: usize, center: Pos2) {
    let from = app.session.insert;
    let project = app.session.project.clone();
    let Some(src) = project.mixer.get(from).filter(|_| from != 0 && from != i) else { return };
    let id = format!("mixer.{i}.send");
    let name = insert_name(&app.session, from);
    let only = || ("Route to this track only", "mixer.routeTo", json!({"insert": from, "to": i}));
    if i == 0 {
        let lamp = Rect::from_center_size(center, vec2(13.0, 13.0));
        let resp = widgets::led(app, ui, &id, lamp, src.to_master, &format!("{name} to master: click to switch the route on or off, right-click for routing"));
        app.focus.cell(ui, resp.id, cell(i, 6));
        // In the master's group: where it goes is the group, what comes is the name.
        widgets::access(app, ui, resp.id, |node| node.set_label(format!("Route from {name}")));
        if resp.clicked() {
            app.exec("mixer.route", json!({"insert": from, "to_master": !src.to_master}));
        }
        if let Some((command, params)) = menu(app, &resp, &id, || [only()]) {
            app.exec(command, params);
        }
        return;
    }
    let (level, keyed) = src.sends.iter().find(|s| s.to == i).map_or((0.0, false), |s| (s.level, s.sidechain));
    let knob = Rect::from_center_size(center - vec2(5.0, 0.0), vec2(20.0, 20.0));
    let kind = if keyed { "Sidechain" } else { "Send" };
    let hint = format!("{kind} from {name}: click to connect, drag for the level, down to zero to disconnect, right-click for routing");
    let turned = widgets::knob(app, ui, &id, knob, level, 1.0, &hint);
    app.focus.cell(ui, egui::Id::unique(id.as_str()), cell(i, 6).slider());
    widgets::light(ui.painter(), center + vec2(12.0, 0.0), 2.5, if keyed { t::ACCENT() } else { t::LED() }, level > 0.0);
    let Some(resp) = ui.ctx().read_response(egui::Id::unique(id.as_str())) else { return };
    // A plain send is the sidechain switched off: either way the send is made when it is missing.
    let sidechain = |on: bool| json!({"insert": from, "to": i, "on": on});
    let routes = || [only(), ("Sidechain to this track", "mixer.sidechain", sidechain(true)), ("Send to this track", "mixer.sidechain", sidechain(false))];
    if let Some((command, params)) = menu(app, &resp, &id, routes) {
        app.exec(command, params);
    } else if level == 0.0 && resp.clicked() {
        app.exec("mixer.send", json!({"insert": from, "to": i, "level": 1.0}));
    } else if let Some(v) = turned {
        let key = app.drag_key(&id);
        app.exec("mixer.send", json!({"insert": from, "to": i, "level": v, "drag": key}));
    }
}

/// Where the selected insert goes, as cables along the foot of the strips: from a dot under its
/// own strip to an arrowhead under every track it feeds. Audio runs in the colour of the lights,
/// a sidechain in the accent colour on a rail of its own, and a low send is faint. `foot` is where
/// a cable meets a strip, and whether that strip is in sight (the cable runs on to the edge when
/// it is not).
fn cables(app: &LoopcraftApp, p: &egui::Painter, foot: impl Fn(usize) -> (f32, bool), bottom: f32) {
    let from = app.session.insert;
    let Some(src) = app.session.project.mixer.get(from).filter(|_| from != 0) else { return };
    let (x0, source_shown) = foot(from);
    let top = bottom - 9.0;
    let master = src.to_master.then_some((0, 1.0, false));
    for (to, level, keyed) in src.sends.iter().filter(|send| send.level > 0.0).map(|send| (send.to, send.level, send.sidechain)).chain(master) {
        let (color, y) = if keyed { (t::ACCENT(), bottom - 5.0) } else { (t::LED(), bottom - 2.0) };
        let color = color.gamma_multiply(0.45 + 0.55 * level.clamp(0.0, 1.0));
        let (x1, shown) = foot(to);
        p.add(Shape::line(vec![pos2(x0, top), pos2(x0, y), pos2(x1, y)], Stroke::new(1.5, color)));
        if shown {
            p.add(Shape::convex_polygon(vec![pos2(x1 - 3.5, y + 0.75), pos2(x1 + 3.5, y + 0.75), pos2(x1, top)], color, Stroke::NONE));
        }
    }
    if source_shown {
        p.circle_filled(pos2(x0, top), 2.5, t::LED());
    }
}

/// The kinds on offer for an effect slot, the favourites first.
fn effect_kinds() -> impl Iterator<Item = loopcraft_project::PluginKind> {
    loopcraft_engine::workspace::visible_kinds().into_iter().filter(|kind| !kind.is_generator())
}

fn effects(app: &mut LoopcraftApp, ui: &mut Ui, rect: Rect) {
    let project = app.session.project.clone();
    let insert = app.session.insert;
    let Some(ins) = project.mixer.get(insert) else { return };
    let p = ui.painter().with_clip_rect(rect);
    p.rect_filled(rect, 0.0, t::INSET());
    p.line_segment([rect.left_top(), rect.left_bottom()], line(t::BORDER()));
    let head = Rect::from_min_size(rect.min + vec2(8.0, 2.0), vec2(rect.width() - 14.0, widgets::MIN_HIT));
    let (title, keys) = head.split_left_right_at_x(head.right() - 78.0);
    widgets::label(&p, title.with_max_x(title.right() - 4.0), &format!("Mixer – {}", insert_name(&app.session, insert)), 11.0, t::TEXT());
    let (add, width) = keys.split_left_right_at_x(keys.left() + widgets::MIN_HIT);
    if widgets::icon_button(app, ui, "mixer.addInsert", add, Icon::Plus, false, t::TEXT(), "Add a mixer track after this one").clicked() {
        renumbered(app);
        app.exec("mixer.addInsert", json!({"after": insert}));
    }
    let caption = match app.session.view.mixer_layout {
        MixerLayout::Compact => "Compact",
        MixerLayout::Wide => "Wide",
        MixerLayout::Large => "Large",
    };
    if widgets::text_button(
        app,
        ui,
        "mixer.layout",
        width.with_min_x(width.left() + 4.0),
        caption,
        false,
        "Strip width: compact, wide, or large with taller meters",
    ) {
        app.exec("mixer.layout", json!({}));
    }
    // The rack grows a row past the last effect, up to the most a track holds, and scrolls when
    // its rows run past the foot of the window.
    let rows = SLOTS.max(ins.effects.len() + 1).min(MAX_EFFECTS);
    let body = Rect::from_min_max(rect.min + vec2(0.0, 24.0), rect.max);
    let visible = body.intersect(ui.clip_rect());
    let (page, total) = (visible.height().max(1.0), 4.0 + SLOT_H * rows as f32);
    if ui.rect_contains_pointer(visible) && !egui::Popup::is_any_open(ui.ctx()) {
        app.mixer.rack -= ui.input(|i| i.smooth_scroll_delta.y);
    }
    app.mixer.rack = app.mixer.rack.clamp(0.0, (total - page).max(0.0));
    let (scroll, scrolls) = (app.mixer.rack, total > page);
    let rail = Rect::from_x_y_ranges(body.right() - 8.0..=body.right(), visible.y_range());
    if scrolls
        && rail.intersect(visible).is_positive()
        && let Some(to) = widgets::scrollbar(app, ui, &p, "mixer.rackScroll", rail, scroll, page, total, "Scroll through the effect slots")
    {
        app.mixer.rack = to;
    }
    let right = if scrolls { rail.left() - 2.0 } else { rect.right() - 6.0 };
    let clip = body.with_max_x(right).intersect(visible);
    let mut rack = ui.new_child(egui::UiBuilder::new().max_rect(body));
    rack.set_clip_rect(clip);
    let p = p.with_clip_rect(clip);
    // In the frame a drag is let go, egui no longer counts it as dragged but as stopped.
    let (mut drop_at, dragged) = (None, ui.ctx().dragged_id().or_else(|| ui.ctx().drag_stopped_id()));
    for s in 0..rows {
        let top = visible.top() + 2.0 + SLOT_H * s as f32 - scroll;
        let row = Rect::from_min_max(pos2(rect.left() + 6.0, top), pos2(right, top + SLOT_H - 2.0));
        if !row.intersect(clip).is_positive() {
            // A slot dragged out of sight by the wheel goes on being dragged, and drops where it is let go.
            let id = egui::Id::unique(format!("mixer.slot{s}"));
            if s < ins.effects.len() && dragged == Some(id) {
                let resp = rack.interact(row, id, Sense::click_and_drag());
                drop_at = reorder(app, &resp, (insert, s, ins.effects.len()), row).or(drop_at);
            }
            continue;
        }
        match ins.effects.get(s) {
            Some(fx) => drop_at = slot(app, &rack, &p, (insert, s, ins.effects.len()), fx, row, clip).or(drop_at),
            None => empty_slot(app, &rack, &p, insert, s, row, clip),
        }
    }
    // Where the slot being dragged would land, over whatever rows were drawn after it.
    if let Some(y) = drop_at {
        p.hline(rect.left() + 6.0..=right, y, Stroke::new(2.0, t::ACCENT()));
    }
}

/// The effect in slot `s` of `count` on `insert`: its light, its name (a click opens it, a drag
/// moves it up or down the rack, a right-click lists what else is done to it) and its mix knob.
/// Returns where the line goes that shows a drag's landing place. Of a row cut off by the rack's
/// edge (`clip`), the name answers where it is in sight, and the light and knob only while their
/// middle is.
fn slot(app: &mut LoopcraftApp, ui: &Ui, p: &egui::Painter, (insert, s, count): (usize, usize, usize), fx: &EffectSlot, row: Rect, clip: Rect) -> Option<f32> {
    let id = format!("mixer.slot{s}");
    let name = Rect::from_min_max(row.min + vec2(20.0, 0.0), row.max - vec2(24.0, 0.0));
    let hint = "Effect: click to open, drag to reorder, right-click for presets and more";
    let resp = widgets::hit(app, ui, &id, name.intersect(clip), Sense::click_and_drag(), hint);
    widgets::button_face(p, row, &resp, t::BUTTON(), false);
    let led = Rect::from_center_size(pos2(row.left() + 10.0, row.center().y), vec2(11.0, 11.0));
    if clip.contains(led.center()) && widgets::led(app, ui, &format!("{id}.enabled"), led, fx.enabled, "Switch this effect on or off").clicked() {
        app.exec("mixer.effect", json!({"insert": insert, "slot": s, "enabled": !fx.enabled}));
    }
    widgets::label(p, name.shrink2(vec2(4.0, 0.0)), fx.plugin.kind.label(), 11.0, if fx.enabled { t::TEXT() } else { t::TEXT_DIM() });
    let mix = format!("{id}.mix");
    let knob = Rect::from_center_size(pos2(row.right() - 12.0, row.center().y), vec2(18.0, 18.0));
    if clip.contains(knob.center()) {
        let hint = format!("Effect mix: {:.0}% of the signal goes through the effect", fx.mix * 100.0);
        if let Some(v) = widgets::knob(app, ui, &mix, knob, fx.mix, 1.0, &hint) {
            let key = app.drag_key(&mix);
            app.exec("mixer.effect", json!({"insert": insert, "slot": s, "mix": v, "drag": key}));
        }
        target_menu(app, ui, &mix, json!({"type": "effect-mix", "insert": insert, "slot": s}));
    }
    if resp.clicked() {
        app.open_plugin(PluginTarget::Effect(insert, s));
    }

    let here = json!({"insert": insert, "slot": s});
    let with = |key: &str, value: Value| {
        let mut params = here.clone();
        params[key] = value;
        params
    };
    let (mut picked, mut save) = (None, false);
    resp.context_menu(|ui| {
        let menu = format!("{id}.menu");
        let entry = widgets::sub_menu(ui, "Replace with", |ui| {
            egui::ScrollArea::vertical().max_height(320.0).show(ui, |ui| {
                for kind in effect_kinds() {
                    if widgets::menu_item(app, ui, &menu, &format!("replace.{}", kind.id()), &crate::workspace::kind_label(kind), kind != fx.plugin.kind) {
                        picked = Some(("mixer.replaceEffect", with("kind", json!(kind.id()))));
                    }
                }
            });
        });
        widgets::submenu(app, ui, &format!("{menu}.replace"), "Replace with", &entry);
        let entry = widgets::sub_menu(ui, "Presets", |ui| {
            for preset in presets::of(fx.plugin.kind) {
                if widgets::menu_item(app, ui, &menu, &format!("preset.{}", widgets::menu_id(preset.name)), preset.name, true) {
                    picked = Some(("preset.apply", with("name", json!(preset.name))));
                }
            }
            // The user's own, under the factory ones (renamed and deleted in the effect's window).
            let own = userpresets::of(fx.plugin.kind);
            if !own.is_empty() {
                ui.separator();
            }
            for (n, name) in own.iter().enumerate() {
                if widgets::menu_item(app, ui, &menu, &format!("preset.own{n}"), name, true) {
                    picked = Some(("preset.apply", with("name", json!(name))));
                }
            }
            ui.separator();
            save = widgets::menu_item(app, ui, &menu, "preset.save", "Save preset…", true);
        });
        widgets::submenu(app, ui, &format!("{menu}.presets"), "Presets", &entry);
        ui.separator();
        for (item, label, command, params, enabled) in [
            ("moveUp", "Move up", "mixer.moveEffect", with("to", json!(s.saturating_sub(1))), s > 0),
            ("moveDown", "Move down", "mixer.moveEffect", with("to", json!(s + 1)), s + 1 < count),
            ("bypass", if fx.enabled { "Bypass" } else { "Switch on" }, "mixer.effect", with("enabled", json!(!fx.enabled)), true),
            (
                "smartDisable",
                if fx.smart_disable { "Smart disable: on" } else { "Smart disable: off" },
                "mixer.effect",
                with("smart_disable", json!(!fx.smart_disable)),
                true,
            ),
            ("copy", "Copy", "mixer.copyEffect", here.clone(), true),
            ("paste", "Paste over", "mixer.pasteEffect", here.clone(), true),
            ("delete", "Delete", "mixer.removeEffect", here.clone(), true),
        ] {
            if widgets::menu_item(app, ui, &menu, item, label, enabled) {
                picked = Some((command, params));
            }
        }
    });
    if let Some((command, params)) = picked {
        app.exec(command, params);
    }
    if save {
        app.ask("Save preset", "", "preset.save", here);
    }
    reorder(app, &resp, (insert, s, count), row)
}

/// The drag `resp` of the effect in slot `s` of `count` on `insert`, laid out at `row`: let go, it
/// moves the effect to the slot under the pointer. Returns where the line goes that shows where it lands.
fn reorder(app: &mut LoopcraftApp, resp: &Response, (insert, s, count): (usize, usize, usize), row: Rect) -> Option<f32> {
    let over = resp.interact_pointer_pos().map(|ptr| (s as f32 + ((ptr.y - row.top()) / SLOT_H).floor()).clamp(0.0, count.saturating_sub(1) as f32) as usize);
    let landing = over.filter(|to| *to != s);
    if let Some(to) = landing.filter(|_| resp.drag_stopped()) {
        app.exec("mixer.moveEffect", json!({"insert": insert, "slot": s, "to": to}));
    }
    landing.filter(|_| resp.dragged()).map(|to| row.top() - 1.0 + SLOT_H * (to as f32 - s as f32 + if to > s { 1.0 } else { 0.0 }))
}

/// An empty slot: a click lists the effects, narrowed by what is typed (Enter takes the first),
/// with the copied effect to paste at the top. It answers where it is in sight inside `clip`.
fn empty_slot(app: &mut LoopcraftApp, ui: &Ui, p: &egui::Painter, insert: usize, s: usize, row: Rect, clip: Rect) {
    let id = format!("mixer.slot{s}");
    let resp = widgets::hit(app, ui, &id, row.intersect(clip), Sense::click(), "Empty slot: click to add an effect, or to paste the one copied");
    widgets::sunken(p, row, 2.0, if resp.hovered() { t::WINDOW() } else { t::INSET_DARK() });
    widgets::label(p, row.with_min_x(row.left() + 24.0), &format!("Slot {}", s + 1), 11.0, t::TEXT_DIM().gamma_multiply(0.7));
    if resp.clicked() {
        app.mixer.search.clear();
    }
    let mut picked = None;
    egui::Popup::menu(&resp).close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside).show(|ui| {
        let menu = format!("{id}.menu");
        if widgets::menu_item(app, ui, &menu, "paste", "Paste", true) {
            picked = Some(("mixer.pasteEffect", json!({"insert": insert})));
        }
        ui.separator();
        let edit = ui.add(egui::TextEdit::singleline(&mut app.mixer.search).hint_text("Search effects…").desired_width(150.0).char_limit(40));
        app.register(&format!("{menu}.search"), edit.rect);
        // The caret stays in the search box: the list is typed into, then clicked.
        if !edit.has_focus() {
            edit.request_focus();
        }
        let query = app.mixer.search.trim().to_lowercase();
        let found: Vec<_> = effect_kinds().filter(|kind| kind.label().to_lowercase().contains(&query)).collect();
        if let Some(first) = found.first().filter(|_| ui.input(|input| input.key_pressed(egui::Key::Enter))) {
            picked = Some(("mixer.addEffect", json!({"insert": insert, "kind": first.id()})));
            ui.close();
        }
        egui::ScrollArea::vertical().max_height(260.0).show(ui, |ui| {
            for kind in &found {
                if widgets::menu_item(app, ui, &menu, kind.id(), &crate::workspace::kind_label(*kind), true) {
                    picked = Some(("mixer.addEffect", json!({"insert": insert, "kind": kind.id()})));
                }
            }
            if found.is_empty() {
                ui.weak("No effect has that in its name.");
            }
        });
    });
    if let Some((command, params)) = picked {
        app.exec(command, params);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::{Event, Modifiers, PointerButton};

    type Harness = egui_kittest::Harness<'static, LoopcraftApp>;

    fn harness() -> Harness {
        // Without the browser: what a command asks of it waits process-wide for the first browser
        // to draw, and the browser's own test must be the one to take it.
        let mut session = Session::default();
        session.view.browser = false;
        crate::rig::tiled(&mut session);
        let mut h = egui_kittest::Harness::builder().with_size(vec2(1400.0, 860.0)).build_eframe(|_| LoopcraftApp::new(session));
        h.run_steps(3);
        h
    }

    fn rect(h: &Harness, id: &str) -> Rect {
        h.state().last_widgets.iter().rev().find(|(w, _)| w == id).unwrap_or_else(|| panic!("no control '{id}' on screen")).1
    }

    fn shown(h: &Harness, id: &str) -> bool {
        h.state().last_widgets.iter().any(|(w, _)| w == id)
    }

    fn press(h: &mut Harness, at: Pos2, pressed: bool) {
        h.event(Event::PointerButton { pos: at, button: PointerButton::Primary, pressed, modifiers: Modifiers::NONE });
    }

    /// A click on the control `id`, whole within one frame (see the pickers' tests), with `held` down.
    fn click(h: &mut Harness, id: &str, held: Modifiers) {
        let at = rect(h, id).center();
        h.event(Event::ModifiersChanged(held));
        h.event(Event::PointerMoved(at));
        press(h, at, true);
        press(h, at, false);
        h.run_steps(3);
        h.event(Event::ModifiersChanged(Modifiers::NONE));
        h.run_steps(1);
    }

    /// A drag from `from` by `by`, a frame for each step of the way.
    fn drag(h: &mut Harness, from: Pos2, by: egui::Vec2) {
        h.event(Event::PointerMoved(from));
        press(h, from, true);
        h.run_steps(1);
        for step in 1..=4 {
            h.event(Event::PointerMoved(from + by * (step as f32 / 4.0)));
            h.run_steps(1);
        }
        press(h, from + by, false);
        h.run_steps(3);
    }

    fn run(h: &mut Harness, id: &str, p: Value) {
        h.state_mut().session.execute(id, &p).unwrap_or_else(|e| panic!("{id} {p}: {e}"));
        h.run_steps(3);
    }

    #[test]
    fn stereo_width_knob_adjusts_between_presets_resets_and_reads_the_saved_value() {
        let dir = crate::rig::sandbox("mixer-width");
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("width.loopproj");
        let mut session = Session::default();
        session.view.browser = false;
        let mut rig = crate::rig::Rig::with(session, 1.0 / 60.0);
        let id = "mixer.1.width";
        let knob = rig.rect(id).center();
        // Turning it up (clockwise) narrows toward mono.
        rig.drag(knob, knob - vec2(0.0, 20.0));
        let width = rig.app().session.project.mixer[1].width;
        assert!(width > 0.5 && width < 1.0, "{width}");
        rig.double_click(id);
        assert_eq!(rig.app().session.project.mixer[1].width, 1.0);
        rig.run("edit.undo", json!({}));
        assert_eq!(rig.app().session.project.mixer[1].width, width);
        rig.run("file.save", json!({"path": path}));
        rig.run("edit.undo", json!({}));
        assert_eq!(rig.app().session.project.mixer[1].width, 1.0);
        rig.run("file.open", json!({"path": path}));
        let listed = rig.send("ui.widgets", json!({}));
        let control = listed.as_array().unwrap().iter().find(|w| w["id"] == id).unwrap();
        assert_eq!(control["value"], format!("{:.1}%", width * 100.0));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn accessible_width_starts_at_mono_and_increases() {
        use egui::accesskit::{Action, ActionData, ActionRequest, Role};
        use egui_kittest::kittest::{NodeT, Queryable};

        let mut rig = crate::rig::Rig::with(Session::default(), 1.0 / 60.0);
        let slider = |rig: &crate::rig::Rig| {
            let group = rig.h.get_by_role_and_label(Role::Group, "Insert 1");
            let node = group.get_by_role_and_label(Role::Slider, "Stereo width");
            (node.accesskit_node().locate(), node.accesskit_node().numeric_value(), node.value())
        };
        let ((target_node, target_tree), _, _) = slider(&rig);
        for (action, data, numeric, reading) in [(Action::SetValue, Some(ActionData::NumericValue(0.0)), 0.0, "0.0%"), (Action::Increment, None, 1.0, "2.0%")] {
            rig.h.event(Event::AccessKitActionRequest(ActionRequest { action, data, target_node, target_tree }));
            rig.frames(3);
            let (_, position, text) = slider(&rig);
            assert_eq!(position, Some(numeric));
            assert_eq!(text.as_deref(), Some(reading));
        }
    }

    #[test]
    fn short_docked_strips_keep_the_fader_and_send_usable() {
        let mut h = harness();
        run(&mut h, "view.channelRack", json!({"open": false}));
        run(&mut h, "mixer.select", json!({"insert": 1}));
        let strip_height = |h: &Harness| rect(h, "mixer.scroll").top() - rect(h, "mixer.0.select").top();
        h.set_size(vec2(1400.0, 860.0 - strip_height(&h) + 215.0));
        h.run_steps(3);
        assert!((strip_height(&h) - 215.0).abs() < 1.0);
        for (layout, target) in [("compact", 2), ("wide", 3)] {
            run(&mut h, "mixer.layout", json!({"layout": layout}));
            let fader = rect(&h, &format!("mixer.{target}.volume"));
            let before = h.state().session.project.mixer[target].volume;
            drag(&mut h, fader.center(), vec2(0.0, 10.0));
            assert!(h.state().session.project.mixer[target].volume < before);
            click(&mut h, &format!("mixer.{target}.send"), Modifiers::NONE);
            assert!(h.state().session.project.mixer[1].sends.iter().any(|s| s.to == target && s.level > 0.0));
        }
    }

    #[test]
    fn peaks_held_go_when_the_tracks_are_renumbered_by_any_path() {
        let mut h = harness();
        h.state_mut().session.with_renderer(|r| r.render(&mut [0.0; 64]));
        h.run_steps(1);
        // Track 2 went over full scale: its readout stays red until it is clicked.
        let clip = |h: &mut Harness| {
            let mut levels = vec![[0.0, 0.0]; h.state().session.project.mixer.len()];
            levels[2] = [1.5, 1.5];
            h.state_mut().mixer.hold(&levels);
            h.run_steps(3);
            assert_eq!(h.state().mixer.held[2], 1.5);
        };
        let cleared = |h: &Harness| h.state().mixer.held.iter().all(|peak| *peak == 0.0);
        clip(&mut h);
        // An edit that leaves every track in its place keeps it.
        run(&mut h, "mixer.set", json!({"insert": 1, "volume": 0.5}));
        assert_eq!(h.state().mixer.held[2], 1.5);
        // Whatever renumbers the tracks takes it, or it would show on a track that never went over:
        // a command from outside the mixer (the control channel, a script), an undo, a redo.
        run(&mut h, "mixer.removeInsert", json!({"insert": 1}));
        assert!(cleared(&h), "a track deleted");
        clip(&mut h);
        h.key_press_modifiers(Modifiers::COMMAND, egui::Key::Z);
        h.run_steps(3);
        assert_eq!(h.state().session.project.mixer.len(), 21, "the delete is undone");
        assert!(cleared(&h), "the delete undone");
        clip(&mut h);
        run(&mut h, "mixer.moveInsert", json!({"insert": 3, "to": 1}));
        assert!(cleared(&h), "a track moved");
    }

    #[test]
    fn a_track_moved_from_the_control_channel_shows_no_old_peak_on_the_first_frame_drawn() {
        let mut session = Session::default();
        session.view.browser = false;
        crate::rig::tiled(&mut session);
        let mut rig = crate::rig::Rig::sized(session, 1.0 / 60.0, vec2(1400.0, 860.0), 1.0, |app| app);
        rig.h.state_mut().session.with_renderer(|r| r.render(&mut [0.0; 64]));
        rig.frames(1);
        let mut levels = vec![[0.0, 0.0]; rig.h.state().session.project.mixer.len()];
        levels[2] = [1.5, 1.5];
        rig.h.state_mut().mixer.hold(&levels);
        rig.frames(1);
        assert_eq!(rig.h.state().mixer.held[2], 1.5);
        // The request is carried out after the frame took its meter levels, before the strips are drawn.
        let replies = rig.post("engine.execute", json!({"command": "mixer.moveInsert", "params": {"insert": 2, "to": 4}}));
        rig.frames(1);
        assert_eq!(replies.try_recv().unwrap()["ok"], true);
        assert!(rig.h.state().mixer.held.iter().all(|peak| *peak == 0.0), "{:?}", rig.h.state().mixer.held);
    }

    #[test]
    fn strips_hold_peaks_solo_alone_scroll_beside_the_master_and_change_width() {
        let mut h = harness();
        // A peak is held until its readout is clicked, however the meter falls. (There is a meter
        // for every track once the first block has been rendered.)
        h.state_mut().session.with_renderer(|r| r.render(&mut [0.0; 64]));
        h.run_steps(1);
        h.state_mut().mixer.hold(&[[0.0, 0.0], [0.2, 1.5], [0.5, 0.1]]);
        h.run_steps(3);
        assert_eq!(h.state().mixer.held[..3], [0.0, 1.5, 0.5]);
        click(&mut h, "mixer.1.peak", Modifiers::NONE);
        assert_eq!(h.state().mixer.held[..3], [0.0, 0.0, 0.5]);

        // Ctrl+click solos a track alone, and again lets everything play; a plain click mutes.
        run(&mut h, "mixer.set", json!({"insert": 3, "solo": true}));
        let solos = |h: &Harness| h.state().session.project.mixer.iter().enumerate().filter(|(_, ins)| ins.solo).map(|(i, _)| i).collect::<Vec<_>>();
        click(&mut h, "mixer.2.mute", Modifiers::COMMAND);
        assert_eq!(solos(&h), [2]);
        click(&mut h, "mixer.2.mute", Modifiers::COMMAND);
        assert!(solos(&h).is_empty() && !h.state().session.project.mixer[2].muted);
        click(&mut h, "mixer.2.mute", Modifiers::NONE);
        assert!(h.state().session.project.mixer[2].muted);
        // Alt+click, Alt+S and the track menu solo a track with what is routed into and out of it.
        run(&mut h, "mixer.set", json!({"insert": 2, "muted": false}));
        run(&mut h, "mixer.routeTo", json!({"insert": 1, "to": 2}));
        click(&mut h, "mixer.2.mute", Modifiers::ALT);
        assert_eq!(solos(&h), [1, 2]);
        // On the master they do nothing: it is neither soloed nor muted.
        for held in [Modifiers::ALT, Modifiers::COMMAND] {
            click(&mut h, "mixer.0.mute", held);
        }
        assert!(!h.state().session.project.mixer[0].muted && solos(&h) == [1, 2]);
        run(&mut h, "mixer.select", json!({"insert": 1}));
        h.key_press_modifiers(Modifiers::ALT, egui::Key::S);
        h.run_steps(3);
        assert!(solos(&h).is_empty());
        let head = rect(&h, "mixer.2.select").center();
        h.event(Event::PointerMoved(head));
        for pressed in [true, false] {
            h.event(Event::PointerButton { pos: head, button: PointerButton::Secondary, pressed, modifiers: Modifiers::NONE });
        }
        h.run_steps(3);
        click(&mut h, "mixer.2.menu.soloWithItsRouting", Modifiers::NONE);
        assert_eq!(solos(&h), [1, 2]);
        run(&mut h, "mixer.routeTo", json!({"insert": 1, "to": 0}));

        // With more tracks than fit, a newly selected one scrolls into view; the master stays put.
        let master = rect(&h, "mixer.0.select");
        for _ in 0..40 {
            run(&mut h, "mixer.addInsert", json!({}));
        }
        let last = h.state().session.project.mixer.len() - 1;
        assert_eq!(h.state().session.insert, last);
        assert!(h.state().mixer.scroll > 0.0 && shown(&h, &format!("mixer.{last}.volume")) && !shown(&h, "mixer.1.select"));
        assert_eq!(rect(&h, "mixer.0.select"), master);
        assert!(rect(&h, &format!("mixer.{last}.select")).left() > master.right());
        // The scroll bar takes the strips back to the start.
        let rail = rect(&h, "mixer.scroll");
        drag(&mut h, rail.right_center() - vec2(20.0, 0.0), vec2(-rail.width(), 0.0));
        assert!(h.state().mixer.scroll == 0.0 && shown(&h, "mixer.1.select"));

        // The key in the rack's head goes through the layouts: wider strips, then a low name plate.
        // The selected track stays in sight through it.
        run(&mut h, "mixer.select", json!({"insert": 1}));
        let compact = rect(&h, "mixer.1.select").size();
        click(&mut h, "mixer.layout", Modifiers::NONE);
        let wide = rect(&h, "mixer.1.select").size();
        click(&mut h, "mixer.layout", Modifiers::NONE);
        let large = rect(&h, "mixer.1.select").size();
        assert_eq!(h.state().session.view.mixer_layout, MixerLayout::Large);
        assert!(compact.x < wide.x && wide.x < large.x && large.y < wide.y, "{compact} {wide} {large}");
        assert!(rect(&h, "mixer.1.volume").height() > 40.0, "the fader keeps its travel");
    }

    #[test]
    fn faders_of_tracks_selected_together_move_as_one() {
        let mut h = harness();
        for insert in 1..=3 {
            run(&mut h, "mixer.set", json!({"insert": insert, "volume": 0.5}));
        }
        let levels = |h: &Harness| h.state().session.project.mixer[1..=3].iter().map(|ins| ins.volume).collect::<Vec<_>>();
        let lower = |h: &mut Harness, insert: usize| {
            let at = rect(h, &format!("mixer.{insert}.volume")).center();
            drag(h, at, vec2(0.0, 25.0));
        };

        let selected = |h: &Harness| (h.state().session.insert, h.state().session.inserts());

        // The first and third tracks selected, a drag on either fader takes both to one new level.
        click(&mut h, "mixer.1.select", Modifiers::NONE);
        click(&mut h, "mixer.3.select", Modifiers::COMMAND);
        assert_eq!(selected(&h), (3, vec![1, 3]));
        lower(&mut h, 1);
        let [first, middle, third] = levels(&h)[..] else { panic!() };
        assert!(first < 0.5 && first == third && middle == 0.5, "{first} {middle} {third}");
        // One undo puts both back, and ends the group (an undo may renumber the tracks).
        run(&mut h, "edit.undo", json!({}));
        assert_eq!((levels(&h), selected(&h)), (vec![0.5, 0.5, 0.5], (3, vec![3])));

        // Ctrl+click takes a track out again; Shift+click selects the run up to the one clicked,
        // and Ctrl+Shift+click one track more, as Ctrl+click does.
        click(&mut h, "mixer.1.select", Modifiers::COMMAND);
        assert_eq!(selected(&h), (1, vec![1, 3]));
        click(&mut h, "mixer.3.select", Modifiers::COMMAND);
        assert_eq!(selected(&h), (1, vec![1]));
        click(&mut h, "mixer.3.select", Modifiers::SHIFT);
        assert_eq!(selected(&h), (3, vec![1, 2, 3]));
        click(&mut h, "mixer.1.select", Modifiers::NONE);
        click(&mut h, "mixer.3.select", Modifiers::COMMAND | Modifiers::SHIFT);
        assert_eq!(selected(&h), (3, vec![1, 3]));

        // Selecting one track elsewhere (the pickers send this) ends it, though it was one of them.
        h.state_mut().exec("mixer.select", json!({"insert": 1}));
        h.run_steps(3);
        assert_eq!(selected(&h), (1, vec![1]));
        // So does a plain click: the fader moves its own track alone.
        click(&mut h, "mixer.3.select", Modifiers::COMMAND);
        click(&mut h, "mixer.3.select", Modifiers::NONE);
        assert_eq!(selected(&h), (3, vec![3]));
        lower(&mut h, 3);
        let [first, middle, third] = levels(&h)[..] else { panic!() };
        assert!(first == 0.5 && middle == 0.5 && third < 0.5, "{first} {middle} {third}");
    }

    #[test]
    fn slots_take_effects_from_the_list_reorder_by_a_drag_and_carry_a_mix_knob() {
        let mut h = harness();
        let kinds = |h: &Harness| h.state().session.project.mixer[2].effects.iter().map(|fx| fx.plugin.kind.id()).collect::<Vec<_>>();
        run(&mut h, "mixer.select", json!({"insert": 2}));
        // A click on an empty slot lists the effects; typing narrows the list and Enter takes the first.
        click(&mut h, "mixer.slot0", Modifiers::NONE);
        assert!(shown(&h, "mixer.slot0.menu.search") && shown(&h, "mixer.slot0.menu.reverb"));
        h.event(Event::Text("chor".into()));
        h.run_steps(3);
        assert!(shown(&h, "mixer.slot0.menu.chorus") && !shown(&h, "mixer.slot0.menu.reverb"));
        h.key_press(egui::Key::Enter);
        h.run_steps(3);
        assert_eq!(kinds(&h), ["chorus"]);
        assert!(!shown(&h, "mixer.slot0.menu.search"), "the list closes on a pick");
        // The next empty slot's list starts over, and a click takes from it.
        click(&mut h, "mixer.slot1", Modifiers::NONE);
        assert_eq!(h.state().mixer.search, "");
        click(&mut h, "mixer.slot1.menu.delay", Modifiers::NONE);
        run(&mut h, "mixer.addEffect", json!({"insert": 2, "kind": "filter"}));
        assert_eq!(kinds(&h), ["chorus", "delay", "filter"]);
        // An effect added by hand opens its editor; one added by a command does not.
        assert_eq!(h.state().plugin_windows, [PluginTarget::Effect(2, 0), PluginTarget::Effect(2, 1)]);
        h.state_mut().plugin_windows.clear();
        h.run_steps(3);

        // Dragging the first slot onto the third puts it there, as one undo step.
        let (from, to) = (rect(&h, "mixer.slot0").center(), rect(&h, "mixer.slot2").center());
        drag(&mut h, from, to - from);
        assert_eq!(kinds(&h), ["delay", "filter", "chorus"]);
        run(&mut h, "edit.undo", json!({}));
        assert_eq!(kinds(&h), ["chorus", "delay", "filter"]);
        // A drag that ends where it began moves nothing.
        drag(&mut h, from, vec2(30.0, 3.0));
        assert_eq!(kinds(&h), ["chorus", "delay", "filter"]);

        // The knob on a slot is its mix; a click on its name still opens the editor.
        let knob = rect(&h, "mixer.slot1.mix").center();
        drag(&mut h, knob, vec2(0.0, 70.0));
        let mix = h.state().session.project.mixer[2].effects[1].mix;
        assert!((mix - 0.5).abs() < 0.05, "{mix}");
        click(&mut h, "mixer.slot1", Modifiers::NONE);
        assert_eq!(h.state().plugin_windows, [PluginTarget::Effect(2, 1)]);

        // The editor's presets are a menu like the others: every entry goes by its id.
        click(&mut h, "plugin.Effect(2, 1).presets", Modifiers::NONE);
        click(&mut h, "plugin.Effect(2, 1).presets.menu.pingPong", Modifiers::NONE);
        let delay = &h.state().session.project.mixer[2].effects[1].plugin;
        assert_eq!(delay.kind.param_index("ping_pong").map(|bounce| delay.get(bounce)), Some(1.0));
        // The editor stays on its effect as the rack changes under it, by whatever path (here as
        // the control channel runs a command), and closes with it.
        run(&mut h, "mixer.moveEffect", json!({"insert": 2, "slot": 1, "to": 0}));
        assert_eq!(h.state().plugin_windows, [PluginTarget::Effect(2, 0)]);
        run(&mut h, "edit.undo", json!({}));
        assert_eq!(h.state().plugin_windows, [PluginTarget::Effect(2, 1)]);
        run(&mut h, "mixer.removeEffect", json!({"insert": 2, "slot": 1}));
        assert!(h.state().plugin_windows.is_empty());
    }

    /// The wheel turned over the control `id`, `dy` points down, and the rack let settle.
    fn wheel(h: &mut Harness, id: &str, dy: f32) {
        let at = rect(h, id).center();
        h.event(Event::PointerMoved(at));
        let (phase, source) = (egui::TouchPhase::Move, egui::MouseWheelSource::Unknown);
        h.event(Event::MouseWheel { unit: egui::MouseWheelUnit::Point, delta: vec2(0.0, -dy), phase, modifiers: Modifiers::NONE, source });
        h.run_steps(30);
    }

    #[test]
    fn clipped_floating_rack_scrolls_to_the_last_mix_knob() {
        let mut h = harness();
        let view = &mut h.state_mut().session.view;
        view.layout = loopcraft_engine::views::Layout::Windows;
        view.channel_rack = false;
        view.playlist = false;
        view.floating.mixer = true;
        view.frames.mixer.rect = Some([40.0, 80.0, 960.0, 480.0]);
        for _ in 0..MAX_EFFECTS {
            h.state_mut().session.execute("mixer.addEffect", &json!({"insert": 2, "kind": "delay"})).unwrap();
        }
        run(&mut h, "mixer.select", json!({"insert": 2}));
        let title = rect(&h, "panel.mixer.titlebar").center();
        let rail = rect(&h, "mixer.rackScroll");
        let down = 860.0 - rail.bottom() + SLOT_H * 5.0;
        drag(&mut h, title, vec2(0.0, down));
        let clipped = rect(&h, "mixer.rackScroll");
        assert!(clipped.top() > rail.top() && clipped.height() < rail.height() - SLOT_H * 3.0 && clipped.bottom() <= 860.0);
        wheel(&mut h, "mixer.rackScroll", 10_000.0);
        let knob = rect(&h, "mixer.slot24.mix").center();
        assert!(clipped.y_range().contains(knob.y));
        drag(&mut h, knob, vec2(0.0, 25.0));
        assert!(h.state().session.project.mixer[2].effects[24].mix < 1.0);
    }

    #[test]
    fn the_rack_grows_a_slot_at_a_time_to_25_and_scrolls_to_the_last() {
        let mut h = harness();
        run(&mut h, "mixer.select", json!({"insert": 2}));
        let kinds = |h: &Harness| h.state().session.project.mixer[2].effects.iter().map(|fx| fx.plugin.kind.id()).collect::<Vec<_>>();
        // Ten slots to start with, and nothing to scroll while they fit.
        assert!(shown(&h, "mixer.slot9") && !shown(&h, "mixer.slot10") && !shown(&h, "mixer.rackScroll"));
        for _ in 0..10 {
            run(&mut h, "mixer.addEffect", json!({"insert": 2, "kind": "delay"}));
        }
        // A full rack shows an eleventh slot under the last effect, which takes one from its list.
        wheel(&mut h, "mixer.slot0", 1000.0);
        click(&mut h, "mixer.slot10", Modifiers::NONE);
        click(&mut h, "mixer.slot10.menu.chorus", Modifiers::NONE);
        assert_eq!((kinds(&h).len(), kinds(&h)[10]), (11, "chorus"));
        h.state_mut().plugin_windows.clear();
        run(&mut h, "mixer.copyEffect", json!({"insert": 2, "slot": 10}));
        for _ in 11..MAX_EFFECTS {
            run(&mut h, "mixer.pasteEffect", json!({"insert": 2}));
        }
        assert!(h.state_mut().session.execute("mixer.pasteEffect", &json!({"insert": 2})).is_err());
        assert_eq!(kinds(&h).len(), MAX_EFFECTS);

        // The 25 run past the foot of the mixer: at the top the last is out of sight; scrolled to
        // the foot it is in sight and no slot follows it.
        wheel(&mut h, "mixer.rackScroll", -10_000.0);
        assert!(shown(&h, "mixer.slot0") && !shown(&h, "mixer.slot24"));
        wheel(&mut h, "mixer.rackScroll", 10_000.0);
        let last = rect(&h, "mixer.slot24");
        assert!(!shown(&h, "mixer.slot0") && last.bottom() <= rect(&h, "mixer.rackScroll").bottom() && !shown(&h, "mixer.slot25"));
        // Its mix turns, it moves up a slot, and the move undoes.
        let knob = rect(&h, "mixer.slot24.mix").center();
        drag(&mut h, knob, vec2(0.0, 70.0));
        let mix = h.state().session.project.mixer[2].effects[24].mix;
        assert!((mix - 0.5).abs() < 0.05, "{mix}");
        run(&mut h, "mixer.replaceEffect", json!({"insert": 2, "slot": 24, "kind": "reverb"}));
        let from = rect(&h, "mixer.slot24").center();
        drag(&mut h, from, vec2(0.0, -SLOT_H));
        assert_eq!((kinds(&h)[23], kinds(&h)[24], h.state().session.project.mixer[2].effects[23].mix), ("reverb", "chorus", mix));
        run(&mut h, "edit.undo", json!({}));
        assert_eq!((kinds(&h)[23], kinds(&h)[24]), ("chorus", "reverb"));

        // A drag goes on while the wheel takes its slot out of sight, and drops where it is let go.
        let before = h.state().session.project.mixer[2].effects.clone();
        let from = rect(&h, "mixer.slot24").center();
        h.event(Event::PointerMoved(from));
        press(&mut h, from, true);
        h.run_steps(1);
        for step in 1..=4 {
            h.event(Event::PointerMoved(from - vec2(0.0, 3.0 * step as f32)));
            h.run_steps(1);
        }
        wheel(&mut h, "mixer.rackScroll", -10_000.0);
        assert!(!shown(&h, "mixer.slot24"));
        let to = rect(&h, "mixer.slot0").center();
        h.event(Event::PointerMoved(to));
        h.run_steps(1);
        press(&mut h, to, false);
        h.run_steps(3);
        let moved = &h.state().session.project.mixer[2].effects;
        assert_eq!((&moved[0], &moved[1..], moved.len()), (&before[24], &before[..24], MAX_EFFECTS));
        run(&mut h, "edit.undo", json!({}));
        assert_eq!(h.state().session.project.mixer[2].effects, before);

        // A row cut off by the foot of the rack answers by the part in sight; its knob, not in sight, is not listed.
        let rail = rect(&h, "mixer.rackScroll");
        h.state_mut().mixer.rack = rail.top() + 2.0 + SLOT_H * 24.0 - (rail.bottom() - 4.0);
        h.state_mut().plugin_windows.clear();
        h.run_steps(3);
        let cut = rect(&h, "mixer.slot24");
        assert!(cut.height() < 5.0 && rail.y_range().contains(cut.center().y) && !shown(&h, "mixer.slot24.mix"), "{cut}");
        click(&mut h, "mixer.slot24", Modifiers::NONE);
        assert_eq!(h.state().plugin_windows, [PluginTarget::Effect(2, 24)]);
    }
}
