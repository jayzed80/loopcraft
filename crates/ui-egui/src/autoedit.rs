//! The automation editor: one automation clip's curve at full size, with a pencil and a line
//! tool, a selection that moves as one, and a key for every edit; and the automation clip
//! properties, which hold the clip's LFO.
//!
//! What both show is `Session::view.automation` (so `inspect` shows it too), and every edit is an
//! `automation.*` command. The curve itself is drawn, hit and dragged by [`crate::autocurve`], as
//! it is in the playlist.

use egui::{Align2, Key, Modifiers, PointerButton, Pos2, Rect, Sense, Stroke, StrokeKind, Ui, pos2, vec2};
use loopcraft_engine::autoedit::{Tool, readout};
use loopcraft_project::{AutomationClip, ClipSource, LFO_BEATS, LFO_HZ_RANGE, LfoShape, Project, STEP};
use serde_json::{Value, json};

use crate::autocurve::{self, Frame, Hit};
use crate::theme::{self as t, font, line};
use crate::{LoopcraftApp, widgets};

const SIZE: egui::Vec2 = vec2(940.0, 430.0);
const PROPS: egui::Vec2 = vec2(430.0, 236.0);
const PAD: f32 = 10.0;
const ROW: f32 = 24.0;
const GAP: f32 = 6.0;
const RULER_H: f32 = 18.0;
/// The gutter that names the levels, and the room the curve keeps from the top and the foot of its well.
const SCALE_W: f32 = 74.0;
const MARGIN: f32 = 9.0;
/// How far the editor zooms in on a curve that fills it.
const MAX_ZOOM: f32 = 64.0;
/// The least a bar must span on screen to be marked, and to be numbered.
const BAR_PX: (f32, f32) = (6.0, 34.0);
/// How far apart the pencil's points are with snap off.
const PENCIL_STEP: u32 = STEP / 4;
/// What Simplify may be set to let a point be off by, and what Scale levels offers.
const TOLERANCES: [f32; 5] = [0.005, 0.01, 0.02, 0.05, 0.1];
const SCALES: [f32; 6] = [0.25, 0.5, 0.75, 1.25, 1.5, 2.0];

/// How much of the curve the editor shows: kept with the window, not with the session.
#[derive(Clone, Copy)]
struct Lens {
    zoom: f32,
    /// The tick at the left edge.
    scroll: f32,
}

/// What a press on the curve took hold of.
#[derive(Clone, Copy)]
enum Drag {
    /// A point or a stretch's handle.
    Curve(Hit),
    /// The selection, held by the point at this place in it.
    Move(usize),
    /// A box from this corner.
    Band(Pos2),
    /// The pencil: the tick and level it last wrote.
    Pencil(u32, f32),
    /// The line tool: where the line starts.
    Line(u32, f32),
}

pub fn show(app: &mut LoopcraftApp, ctx: &egui::Context, workspace: Rect, frame: egui::Frame) {
    let project = app.session.project.clone();
    let shown = app.session.view.automation.clone();
    type Body = fn(&mut LoopcraftApp, &mut Ui, &Project, usize, &AutomationClip);
    let windows: [(Option<usize>, &str, &str, &str, egui::Vec2, Body); 2] = [
        (shown.clip, "autoedit", "Automation editor", "automation.edit", SIZE, editor),
        (shown.props, "autoprops", "Automation clip", "automation.props", PROPS, properties),
    ];
    for (clip, id, title, command, size, body) in windows {
        let Some(clip) = clip else { continue };
        // The engine closes both with their clip; this is for a clip that went some other way.
        let Some(auto) = project.automation.get(clip) else {
            app.exec(command, json!({"open": false}));
            continue;
        };
        let title = format!("{title}: {}", auto.name);
        if !widgets::window(app, ctx, egui::Id::unique(id), &title, workspace.center() - size / 2.0, workspace, frame, |app, ui| {
            body(app, ui, &project, clip, auto)
        }) {
            app.exec(command, json!({"open": false}));
        }
    }
}

/// `params` with the clip they are for.
fn of(clip: usize, mut params: Value) -> Value {
    params["automation"] = json!(clip);
    params
}

fn percent(part: f32) -> String {
    format!("{}%", (part * 1000.0).round() / 10.0)
}

/// The next key of a row of them: `width` wide from `left`, which moves on past it.
fn slot(left: &mut f32, top: f32, width: f32) -> Rect {
    let key = Rect::from_min_size(pos2(*left, top), vec2(width, ROW));
    *left = key.right() + 4.0;
    key
}

/// What a stretch of the pencil's stroke writes, from where it last wrote to where it is: a point
/// on every grid line `step` apart it crosses along the straight way, and one where it is. No more
/// than `room(from, to)` allows over the stretch it replaces: it stops at the last that fits.
/// Answers the points, where the stroke got to, and whether it was stopped short.
fn pencil(from: (u32, f32), to: (u32, f32), step: u32, room: impl Fn(u32, u32) -> usize) -> (Vec<[f64; 2]>, (u32, f32), bool) {
    let crossed = autocurve::crossings((from.0 as f32, from.1), (to.0 as f32, to.1), autocurve::every(step));
    let mut way: Vec<(u32, f32)> = crossed.into_iter().filter(|(on, _)| *on != to.0).collect();
    way.push(to);
    let whole = way.len();
    // With the point it starts from, unless the way ends on its tick.
    let fits = |way: &[(u32, f32)]| way.last().is_some_and(|end| way.len() + usize::from(end.0 != from.0) <= room(from.0, end.0));
    while !way.is_empty() && !fits(&way) {
        way.pop();
    }
    let end = way.last().copied().unwrap_or(from);
    let mut points: Vec<[f64; 2]> = way.iter().map(|(on, at)| [f64::from(*on), f64::from(*at)]).collect();
    if !points.is_empty() && end.0 != from.0 {
        points.push([f64::from(from.0), f64::from(from.1)]);
    }
    (points, end, way.len() < whole)
}

/// A tick as the song counts it: `bar 2 · beat 3 · +12`.
fn position(project: &Project, tick: u32) -> String {
    let (bar, beat) = (project.bar_ticks().max(1), project.beat_ticks().max(1));
    format!("bar {} · beat {} · +{}", tick / bar + 1, tick % bar / beat + 1, tick % bar % beat)
}

fn editor(app: &mut LoopcraftApp, ui: &mut Ui, project: &Project, clip: usize, auto: &AutomationClip) {
    let (rect, _) = ui.allocate_exact_size(SIZE, Sense::hover());
    let p = ui.painter().clone();
    p.rect_filled(rect, egui::CornerRadius { nw: 0, ne: 0, sw: 4, se: 4 }, t::RACK());
    let inner = rect.shrink(PAD);
    let bar = Rect::from_min_size(inner.min, vec2(inner.width(), ROW));
    let keys = Rect::from_min_max(pos2(inner.left(), inner.bottom() - ROW), inner.max);
    let well = Rect::from_min_max(pos2(inner.left(), bar.bottom() + GAP), pos2(inner.right(), keys.top() - GAP));
    let (ruler, below) = well.shrink(1.0).split_top_bottom_at_y(well.top() + 1.0 + RULER_H);
    let (scale, area) = below.split_left_right_at_x(below.left() + SCALE_W);
    let state = app.session.view.automation.clone();
    // An undo may have left the selection naming points that are gone.
    let selected: Vec<usize> = state.selected.iter().copied().filter(|i| *i < auto.points.len()).collect();

    // The bar: the tools, snap, and what the pointer is on.
    let mut left = bar.left();
    for (tool, id, caption, hint) in Tool::ALL {
        if widgets::text_button(app, ui, &format!("autoedit.tool.{id}"), slot(&mut left, bar.top(), 54.0), caption, state.tool == tool, hint) {
            app.exec("automation.edit", json!({"tool": id}));
        }
    }
    left += 8.0;
    if widgets::text_button(app, ui, "autoedit.snap", slot(&mut left, bar.top(), 50.0), "Snap", state.snap, "Points land on the grid the snap setting names") {
        app.exec("automation.edit", json!({"snap": !state.snap}));
    }
    if widgets::text_button(app, ui, "autoedit.slide", slot(&mut left, bar.top(), 50.0), "Slide", state.slide, "A dragged point takes the later ones along") {
        app.exec("automation.edit", json!({"slide": !state.slide}));
    }
    widgets::access(app, ui, egui::Id::unique("autoedit.slide"), |node| node.set_toggled(state.slide.into()));
    let about = Rect::from_min_max(pos2(left + 10.0, bar.top()), bar.max);

    let hint = Tool::ALL.iter().find(|(tool, ..)| *tool == state.tool).map_or("", |(.., hint)| hint);
    let hint = format!("{hint}. Drag a stretch's handle to bend it. Right-click a point for its menu, a handle to straighten it. Ctrl+scroll zooms");
    let resp = widgets::hit(app, ui, "autoedit.curve", area, Sense::click_and_drag(), &hint);
    // The whole curve fits at zoom 1: as far as its last point or the longest clip that plays it, and no less than four bars.
    let bar_ticks = project.bar_ticks().max(1);
    let drag_scale = ui.scope_id().with(("drag scale", clip));
    let held_scale = ui.data(|d| d.get_temp::<f32>(drag_scale)).filter(|_| resp.dragged_by(PointerButton::Primary) && !resp.drag_started());
    let total = held_scale.unwrap_or_else(|| {
        let played = project.clips.iter().filter(|c| c.source == ClipSource::Automation { index: clip }).map(|c| c.offset.saturating_add(c.len)).max();
        auto.end().max(played.unwrap_or(0)).max(4 * bar_ticks) as f32 * 1.03
    });
    if resp.drag_started_by(PointerButton::Primary) {
        ui.data_mut(|d| d.insert_temp(drag_scale, total));
    }
    let lens_id = ui.scope_id().with("lens");
    let mut lens = ui.data(|d| d.get_temp::<Lens>(lens_id)).unwrap_or(Lens { zoom: 1.0, scroll: 0.0 });
    let ppt = area.width() / total * lens.zoom;
    lens.scroll = lens.scroll.clamp(0.0, (total - area.width() / ppt).max(0.0));
    let frame = Frame { origin: area.left() - lens.scroll * ppt, ppt, floor: area.bottom() - MARGIN, ceiling: area.top() + MARGIN };
    let grid = if state.snap { app.snap_grid(STEP, bar_ticks) } else { 1 };
    let at = |pos: Pos2| (autocurve::nearest(frame.tick(pos.x), grid), frame.level(pos.y));

    // The well: bars along the ruler and down the curve, the target's own numbers up the side.
    widgets::sunken(&p, well, 3.0, t::INSET_DARK());
    p.rect_filled(ruler, 0.0, t::RULER());
    let r = p.with_clip_rect(ruler.with_min_x(area.left()));
    let g = p.with_clip_rect(area);
    let bar_px = bar_ticks as f32 * ppt;
    if bar_px >= BAR_PX.0 {
        for n in (lens.scroll / bar_ticks as f32) as u32.. {
            let x = frame.x(f64::from(n.saturating_mul(bar_ticks)));
            if x > area.right() {
                break;
            }
            r.vline(x, ruler.y_range(), line(t::GRID_BAR()));
            g.vline(x, area.y_range(), line(t::GRID_BAR()));
            if bar_px >= BAR_PX.1 {
                r.text(pos2(x + 3.0, ruler.center().y), Align2::LEFT_CENTER, (n + 1).to_string(), font(10.0), t::TEXT_DIM());
            }
        }
    }
    for level in [0.0, 0.25, 0.5, 0.75, 1.0] {
        let y = frame.y(level);
        g.hline(area.x_range(), y, line(t::GRID_LINE()));
        p.text(pos2(scale.right() - 6.0, y), Align2::RIGHT_CENTER, readout(project, &auto.target, level), font(10.0), t::TEXT_DIM());
    }
    p.vline(scale.right(), below.y_range(), line(t::BORDER()));
    autocurve::paint(&g, &frame, auto, area.x_range(), project.tempo, &selected, t::TEXT());
    // The playhead, while the song is inside a clip that plays this curve.
    let song = app.transport.tick;
    let under = project.clips.iter().find(|c| c.source == ClipSource::Automation { index: clip } && f64::from(c.start) <= song && song < f64::from(c.end()));
    if let Some(c) = under.filter(|_| app.session.song_mode) {
        g.vline(frame.x(song - f64::from(c.start) + f64::from(c.offset)), area.y_range(), Stroke::new(1.0, t::PLAYHEAD()));
    }

    let (memory, key) = (resp.id.with("drag"), app.drag_key("autoedit"));
    let draw = |app: &mut LoopcraftApp, points: Value| app.exec("automation.draw", json!({"automation": clip, "points": points, "drag": key}));
    if resp.drag_started_by(PointerButton::Primary)
        && let Some(origin) = ui.input(|i| i.pointer.press_origin())
    {
        let (tick, level) = at(origin);
        let drag = match (state.tool, autocurve::hit(&frame, auto, origin)) {
            (Tool::Select, Some(Hit::Point(i))) => {
                let selection = if selected.contains(&i) { selected.as_slice() } else { std::slice::from_ref(&i) };
                if selection != state.selected {
                    app.exec("automation.edit", json!({"select": selection}));
                }
                if state.slide && selection.len() == 1 { Drag::Curve(Hit::Point(i)) } else { Drag::Move(selection.iter().position(|s| *s == i).unwrap_or(0)) }
            }
            (_, Some(hit)) => Drag::Curve(hit),
            (Tool::Select, None) => Drag::Band(origin),
            (Tool::Line, None) => Drag::Line(tick, level),
            (Tool::Draw, None) => {
                draw(app, json!([[tick, level]]));
                Drag::Pencil(tick, level)
            }
        };
        ui.data_mut(|d| d.insert_temp(memory, drag));
    }
    let held = ui.data(|d| d.get_temp::<Drag>(memory));
    if let (Some(pos), Some(drag)) = (resp.interact_pointer_pos().filter(|_| resp.dragged_by(PointerButton::Primary)), held) {
        let (tick, level) = at(pos);
        match drag {
            Drag::Curve(hit) => autocurve::drag(app, &frame, clip, hit, pos, grid, &key),
            Drag::Move(place) => {
                // The point held goes under the pointer and the rest of the selection with it.
                let now = &app.session;
                let point = now.view.automation.selected.get(place).and_then(|i| now.project.automation.get(clip)?.points.get(*i)).copied();
                if let Some((dtick, dvalue)) = point.map(|pt| (i64::from(tick) - i64::from(pt.tick), level - pt.value)).filter(|moved| *moved != (0, 0.0)) {
                    app.exec("automation.movePoints", json!({"automation": clip, "dtick": dtick, "dvalue": dvalue, "drag": key}));
                }
            }
            Drag::Band(origin) => {
                let band = Rect::from_two_pos(origin, pos);
                g.rect_filled(band, 2.0, t::ACCENT().gamma_multiply(0.15));
                g.rect_stroke(band, 2.0, line(t::ACCENT()), StrokeKind::Inside);
                let inside: Vec<usize> = auto.points.iter().enumerate().filter(|(_, pt)| band.contains(frame.pos(pt))).map(|(i, _)| i).collect();
                if inside != selected {
                    app.exec("automation.edit", json!({"select": inside}));
                }
            }
            Drag::Pencil(from, was) if (tick, level) != (from, was) => {
                let step = if grid > 1 { grid } else { PENCIL_STEP };
                let curve = app.session.project.automation.get(clip).map_or(&[][..], |auto| &auto.points);
                let (points, end, short) = pencil((from, was), (tick, level), step, |a, b| autocurve::room(curve, a, b));
                if !points.is_empty() {
                    draw(app, json!(points));
                }
                ui.data_mut(|d| d.insert_temp(memory, Drag::Pencil(end.0, end.1)));
                if short {
                    autocurve::full(app);
                }
            }
            Drag::Pencil(..) => {}
            Drag::Line(from, was) => {
                g.line_segment([pos2(frame.x(f64::from(from)), frame.y(was)), pos2(frame.x(f64::from(tick)), frame.y(level))], Stroke::new(1.5, t::ACCENT()));
            }
        }
    }
    if resp.drag_stopped() {
        if let (Some(Drag::Line(from, was)), Some((tick, level))) = (held, resp.interact_pointer_pos().map(at))
            && tick != from
        {
            draw(app, json!([[from, was], [tick, level]]));
        }
        ui.data_mut(|d| d.remove::<Drag>(memory));
    }
    if let Some(pos) = resp.interact_pointer_pos().filter(|_| resp.clicked()) {
        let (tick, level) = at(pos);
        match (state.tool, autocurve::hit(&frame, auto, pos)) {
            // Shift adds a point to the selection or takes it out; without, the point is the selection.
            (Tool::Select, Some(Hit::Point(i))) => {
                let mut now = if ui.input(|i| i.modifiers.shift) { selected.clone() } else { Vec::new() };
                match now.iter().position(|s| *s == i) {
                    Some(place) => drop(now.remove(place)),
                    None => now.push(i),
                }
                app.exec("automation.edit", json!({"select": now}));
            }
            (Tool::Select, _) => drop(app.exec("automation.edit", json!({"select": []}))),
            (_, None) => drop(app.exec("automation.point", json!({"automation": clip, "tick": tick, "value": level}))),
            _ => {}
        }
    }
    // Right-click: a point's menu, or a stretch straightened.
    let menu = resp.id.with("menu");
    if let Some(pos) = resp.interact_pointer_pos().filter(|_| resp.secondary_clicked()) {
        let hit = autocurve::hit(&frame, auto, pos);
        if let Some(Hit::Handle(i)) = hit {
            app.exec("automation.shape", json!({"automation": clip, "index": i, "tension": 0}));
        }
        ui.data_mut(|d| match hit {
            Some(Hit::Point(i)) => drop(d.insert_temp(menu, i)),
            _ => d.remove::<usize>(menu),
        });
    }
    let on_point = ui.data(|d| d.get_temp::<usize>(menu));
    resp.context_menu(|ui| match on_point {
        Some(i) => autocurve::point_menu(app, ui, "autoedit.point", clip, i),
        None => ui.close(),
    });

    // Under the pointer: where and what level, in the target's own units; the wheel moves along and zooms.
    let mut reading = format!("{} points", auto.points.len());
    if let Some(pos) = resp.hover_pos() {
        let (tick, level) = at(pos);
        reading = format!("{}  ·  {}", position(project, tick), readout(project, &auto.target, level));
        let (delta, by) = ui.input(|i| (i.smooth_scroll_delta, i.zoom_delta()));
        if by != 1.0 {
            // The tick under the pointer stays under it.
            let zoom = (lens.zoom * by).clamp(1.0, MAX_ZOOM);
            lens = Lens { zoom, scroll: frame.tick(pos.x) - (pos.x - area.left()) / (area.width() / total * zoom) };
        } else if delta != egui::Vec2::ZERO {
            lens.scroll -= (delta.x + delta.y) / ppt;
        }
        if !ui.ctx().text_edit_focused() {
            let pressed = |modifiers: Modifiers, key: Key| ui.input_mut(|i| i.consume_key(modifiers, key));
            if pressed(Modifiers::COMMAND, Key::A) {
                app.exec("automation.edit", json!({"select": (0..auto.points.len()).collect::<Vec<_>>()}));
            }
            if !selected.is_empty() && (pressed(Modifiers::NONE, Key::Delete) || pressed(Modifiers::NONE, Key::Backspace)) {
                app.exec("automation.removePoints", of(clip, json!({})));
            }
        }
    }
    lens.scroll = lens.scroll.max(0.0);
    ui.data_mut(|d| d.insert_temp(lens_id, lens));
    p.with_clip_rect(about).text(about.right_center(), Align2::RIGHT_CENTER, reading, font(12.0), t::TEXT());

    // The keys: an edit each, on the selected points or, with none selected, on the whole curve.
    left = keys.left();
    let edits = [
        (
            "simplify",
            "Simplify",
            70.0,
            "Drops the points a straight line between their neighbours already says, within the tolerance",
            "automation.simplify",
            json!({}),
        ),
        ("flipV", "Flip vertically", 104.0, "Turns the levels over: what was high is low", "automation.flip", json!({"axis": "vertical"})),
        ("flipH", "Flip horizontally", 116.0, "Turns the curve around in time, shapes and all", "automation.flip", json!({"axis": "horizontal"})),
        ("copy", "Copy", 50.0, "Copies the points", "automation.copyPoints", json!({})),
        ("paste", "Paste", 52.0, "Pastes the copied points after the curve's end, and selects them", "automation.pastePoints", json!({})),
        ("delete", "Delete", 56.0, "Deletes the selected points (Delete)", "automation.removePoints", json!({})),
    ];
    for (id, caption, width, hint, command, params) in edits {
        if widgets::text_button(app, ui, &format!("autoedit.{id}"), slot(&mut left, keys.top(), width), caption, false, hint) {
            app.exec(command, of(clip, params));
        }
    }
    let labels = |parts: &[f32]| parts.iter().map(|part| percent(*part)).collect::<Vec<_>>();
    let (tolerances, scales) = (labels(&TOLERANCES), labels(&SCALES));
    let pick = |app: &mut LoopcraftApp, id: &str, key: Rect, shown: &str, options: &[String], current: Option<usize>, hint: &str| {
        let options: Vec<&str> = options.iter().map(String::as_str).collect();
        widgets::dropdown(app, ui, &format!("autoedit.{id}"), key, shown, &options, current, hint)
    };
    left += 8.0;
    let current = TOLERANCES.iter().position(|tolerance| *tolerance == state.tolerance);
    let shown = format!("Within {}", percent(state.tolerance));
    if let Some(tolerance) =
        pick(app, "tolerance", slot(&mut left, keys.top(), 104.0), &shown, &tolerances, current, "How far off the curve Simplify lets a point be")
            .and_then(|n| TOLERANCES.get(n))
    {
        app.exec("automation.edit", json!({"tolerance": tolerance}));
    }
    let hint = "Scale levels: makes the curve's swings about its middle larger or smaller";
    if let Some(levels) = pick(app, "scale", slot(&mut left, keys.top(), 112.0), "Scale levels", &scales, None, hint).and_then(|n| SCALES.get(n)) {
        app.exec("automation.scale", of(clip, json!({"levels": levels})));
    }
    let lfo = Rect::from_min_max(pos2(keys.right() - 60.0, keys.top()), keys.max);
    if widgets::text_button(app, ui, "autoedit.lfo", lfo, "LFO…", auto.lfo.on, "The clip's properties: an LFO on top of the drawn curve") {
        app.exec("automation.props", of(clip, json!({})));
    }
}

/// A cycle length in beats as its drop-down names it.
fn beats_label(beats: f32) -> String {
    if beats < 1.0 {
        format!("1/{} beat", (1.0 / beats).round())
    } else if beats == 1.0 {
        "1 beat".into()
    } else {
        format!("{beats} beats")
    }
}

/// Where a rate in Hz sits on its knob (the knob's travel is even in octaves), and back.
fn hz_knob(hz: f32) -> f32 {
    (hz.clamp(LFO_HZ_RANGE.0, LFO_HZ_RANGE.1) / LFO_HZ_RANGE.0).ln() / (LFO_HZ_RANGE.1 / LFO_HZ_RANGE.0).ln()
}

fn knob_hz(at: f32) -> f32 {
    LFO_HZ_RANGE.0 * (LFO_HZ_RANGE.1 / LFO_HZ_RANGE.0).powf(at.clamp(0.0, 1.0))
}

fn properties(app: &mut LoopcraftApp, ui: &mut Ui, project: &Project, clip: usize, auto: &AutomationClip) {
    let (rect, _) = ui.allocate_exact_size(PROPS, Sense::hover());
    let p = ui.painter().clone();
    p.rect_filled(rect, egui::CornerRadius { nw: 0, ne: 0, sw: 4, se: 4 }, t::RACK());
    let inner = rect.shrink(PAD);
    let lfo = auto.lfo;
    let set = |app: &mut LoopcraftApp, params: Value| app.exec("automation.lfo", of(clip, params));

    // What the song hears, over the drawn curve: the whole clip at a glance.
    let well = Rect::from_min_size(inner.min, vec2(inner.width(), 72.0));
    widgets::sunken(&p, well, 3.0, t::INSET_DARK());
    let view = well.shrink(1.0);
    let length = auto.end().max(project.bar_ticks()) as f32;
    let frame = Frame { origin: view.left(), ppt: view.width() / length, floor: view.bottom() - MARGIN, ceiling: view.top() + MARGIN };
    autocurve::paint(&p.with_clip_rect(view), &frame, auto, view.x_range(), project.tempo, &[], t::TEXT());

    // The LFO: its switch and wave, how it is timed, and how far and from where it swings.
    let row = Rect::from_min_size(pos2(inner.left(), well.bottom() + GAP + 2.0), vec2(inner.width(), ROW));
    let mut left = row.left();
    let slot = |left: &mut f32, width: f32| slot(left, row.top(), width);
    if widgets::led(app, ui, "autoprops.lfo.on", slot(&mut left, ROW), lfo.on, "LFO: an oscillation on top of the drawn curve").clicked() {
        set(app, json!({"on": !lfo.on}));
    }
    p.text(pos2(left, row.center().y), Align2::LEFT_CENTER, "LFO", t::font(13.0), t::TEXT());
    left += 38.0;
    let shapes = LfoShape::ALL.map(LfoShape::label);
    let current = LfoShape::ALL.iter().position(|shape| *shape == lfo.shape);
    if let Some(shape) = widgets::dropdown(app, ui, "autoprops.lfo.shape", slot(&mut left, 118.0), lfo.shape.label(), &shapes, current, "The LFO's wave")
        .and_then(|n| LfoShape::ALL.get(n))
    {
        set(app, json!({"shape": shape}));
    }
    if widgets::text_button(app, ui, "autoprops.lfo.sync", slot(&mut left, 52.0), "Sync", lfo.sync, "Timed by the song's beats; off, by the clock in Hz") {
        set(app, json!({"sync": !lfo.sync}));
    }
    let hint = "Multiply: the LFO takes away from the drawn curve instead of swinging about it";
    if widgets::text_button(app, ui, "autoprops.lfo.multiply", slot(&mut left, 74.0), "Multiply", lfo.multiply, hint) {
        set(app, json!({"multiply": !lfo.multiply}));
    }

    // Rate, depth and phase, each under its name and over its value.
    let dials = Rect::from_min_max(pos2(inner.left(), row.bottom() + GAP), inner.max);
    let cell = |n: f32| Rect::from_min_size(pos2(dials.left() + 132.0 * n, dials.top()), vec2(124.0, dials.height()));
    let dial = |app: &mut LoopcraftApp, n: f32, id: &str, name: &str, at: f32, default: f32, shown: String, hint: &str| {
        let cell = cell(n);
        p.text(cell.center_top() + vec2(0.0, 7.0), Align2::CENTER_CENTER, name, font(11.0), t::TEXT_DIM());
        p.text(cell.center_bottom() - vec2(0.0, 7.0), Align2::CENTER_CENTER, shown, font(11.0), t::TEXT());
        widgets::knob(app, ui, &format!("autoprops.lfo.{id}"), Rect::from_center_size(cell.center(), egui::Vec2::splat(40.0)), at, default, hint)
    };
    let key = app.drag_key("lfo");
    if lfo.sync {
        let rate = cell(0.0);
        p.text(rate.center_top() + vec2(0.0, 7.0), Align2::CENTER_CENTER, "Rate", font(11.0), t::TEXT_DIM());
        let labels: Vec<String> = LFO_BEATS.iter().map(|beats| beats_label(*beats)).collect();
        let options: Vec<&str> = labels.iter().map(String::as_str).collect();
        let drop = Rect::from_center_size(rate.center(), vec2(112.0, ROW));
        let current = LFO_BEATS.iter().position(|beats| *beats == lfo.beats);
        let picked = widgets::dropdown(app, ui, "autoprops.lfo.beats", drop, &beats_label(lfo.beats), &options, current, "How long one cycle of the LFO takes");
        if let Some(beats) = picked.and_then(|n| LFO_BEATS.get(n)) {
            set(app, json!({"beats": beats}));
        }
    } else if let Some(at) = dial(app, 0.0, "hz", "Rate", hz_knob(lfo.hz), hz_knob(2.0), format!("{:.2} Hz", lfo.hz), "How fast the LFO runs") {
        set(app, json!({"hz": knob_hz(at), "drag": key}));
    }
    if let Some(depth) = dial(app, 1.0, "depth", "Depth", lfo.depth, 0.5, format!("{:.0}%", lfo.depth * 100.0), "How far the LFO swings") {
        set(app, json!({"depth": depth, "drag": key}));
    }
    if let Some(phase) = dial(app, 2.0, "phase", "Phase", lfo.phase, 0.0, format!("{:.0}°", lfo.phase * 360.0), "Where in its cycle the LFO starts") {
        set(app, json!({"phase": phase, "drag": key}));
    }
}

#[cfg(test)]
mod tests {
    use loopcraft_engine::Session;
    use loopcraft_project::{AutoPoint, CurveMode};

    use super::*;
    use crate::rig::Rig;

    /// The app on a tempo curve from 0.2 up to 0.8 and down to 0.4 over two bars, placed at the
    /// start of the first playlist track.
    trait Curve: Sized {
        fn new() -> Self {
            Self::paced(0.25)
        }
        /// As [`Curve::new`], with `step` seconds from one frame to the next.
        fn paced(step: f32) -> Self;
        fn clip(&self) -> &AutomationClip;
        fn ticks(&self) -> Vec<u32>;
        fn state(&self) -> &loopcraft_engine::autoedit::State;
        fn in_editor(&self, tick: f32, level: f32) -> Pos2;
        fn in_playlist(&self, tick: f32, level: f32) -> Pos2;
    }

    impl Curve for Rig {
        fn paced(step: f32) -> Rig {
            let mut session = Session::default();
            session.view.browser = false;
            session.execute("automation.add", &json!({"target": {"type": "tempo"}, "place": true, "points": [[0, 0.2], [384, 0.8], [768, 0.4]]})).unwrap();
            Rig::with(session, step)
        }

        fn clip(&self) -> &AutomationClip {
            &self.h.state().session.project.automation[0]
        }

        fn ticks(&self) -> Vec<u32> {
            self.clip().points.iter().map(|pt| pt.tick).collect()
        }

        fn state(&self) -> &loopcraft_engine::autoedit::State {
            &self.h.state().session.view.automation
        }

        /// Where the editor draws `tick` at `level`: the curve is two bars long, the editor shows four.
        fn in_editor(&self, tick: f32, level: f32) -> Pos2 {
            let area = self.rect("autoedit.curve");
            let frame = Frame { origin: area.left(), ppt: area.width() / (1536.0 * 1.03), floor: area.bottom() - MARGIN, ceiling: area.top() + MARGIN };
            pos2(frame.x(f64::from(tick)), frame.y(level))
        }

        /// Where the playlist draws it, inside the clip.
        fn in_playlist(&self, tick: f32, level: f32) -> Pos2 {
            let clip = self.rect("playlist.clip0");
            let frame = Frame { origin: clip.left(), ppt: clip.width() / 768.0, floor: clip.bottom() - 3.0, ceiling: clip.top() + 13.0 };
            pos2(frame.x(f64::from(tick)), frame.y(level))
        }
    }

    /// The pencil writes every grid line it crosses, however many in one move, and where it is;
    /// short of room it writes what fits and stops at the last of it.
    #[test]
    fn the_pencil_writes_each_line_crossed_as_far_as_the_curve_has_room() {
        let all = |_: u32, _: u32| loopcraft_project::MAX_POINTS;
        let ticks = |points: &[[f64; 2]]| points.iter().map(|p| p[0] as u32).collect::<Vec<_>>();
        let (points, end, short) = pencil((0, 0.0), (96, 1.0), 24, all);
        assert_eq!((ticks(&points), end, short), (vec![24, 48, 72, 96, 0], (96, 1.0), false));
        assert_eq!(points[1], [48.0, 0.5]);
        // Far more than a frame used to take.
        let (points, end, short) = pencil((0, 0.0), (2000, 1.0), 1, all);
        assert_eq!((points.len(), end, short), (2001, (2000, 1.0), false));
        // Room for three points over the stretch: two lines and the start; the stroke goes on from there.
        let (points, end, short) = pencil((0, 0.0), (96, 1.0), 24, |a, b| if (a, b) == (0, 48) { 3 } else { 2 });
        assert_eq!((ticks(&points), end, short), (vec![24, 48, 0], (48, 0.5), true));
        let (points, end, short) = pencil((0, 0.0), (96, 1.0), 24, |_, _| 0);
        assert_eq!((points.len(), end, short), (0, (0, 0.0), true));
    }

    fn close(a: f32, b: f32) -> bool {
        (a - b).abs() < 0.02
    }

    #[test]
    fn select_slides_a_single_point_without_refitting_under_the_held_pointer() {
        use egui::accesskit::{Role, Toggled};
        use egui_kittest::kittest::{NodeT, Queryable};

        let mut rig = Rig::new();
        rig.run("automation.points", json!({"automation": 0, "points": [[0, 0.2], [768, 0.8], [1536, 0.4]]}));
        rig.run("automation.edit", json!({"automation": 0, "tool": "select"}));
        let slide = rig.h.get_by_role_and_label(Role::Button, "Slide");
        assert_eq!(slide.accesskit_node().toggled(), Some(Toggled::False));
        slide.focus();
        rig.frames(3);
        rig.key("Enter");
        assert_eq!(rig.h.get_by_role_and_label(Role::Button, "Slide").accesskit_node().toggled(), Some(Toggled::True));

        let (from, to) = (rig.in_editor(768.0, 0.8), rig.in_editor(1152.0, 0.8));
        let button = |pos, pressed| egui::Event::PointerButton { pos, button: PointerButton::Primary, pressed, modifiers: Modifiers::NONE };
        rig.h.event(egui::Event::PointerMoved(from));
        rig.h.event(button(from, true));
        rig.h.event(egui::Event::PointerMoved(to));
        rig.frames(4);
        assert_eq!(rig.ticks(), [0, 1152, 1920]);
        assert_eq!(rig.state().selected, [1]);
        rig.h.event(button(to, false));
        rig.frames(2);
        rig.run("edit.undo", json!({}));
        assert_eq!(rig.ticks(), [0, 768, 1536]);
    }

    #[test]
    fn select_slides_the_remaining_selected_point_after_undo() {
        let mut rig = Rig::new();
        rig.run("automation.points", json!({"automation": 0, "points": [[0, 0.2], [48, 0.8], [96, 0.4], [144, 0.6]]}));
        rig.run("automation.point", json!({"automation": 0, "tick": 192, "value": 0.3}));
        rig.run("automation.edit", json!({"automation": 0, "tool": "select", "slide": true, "select": [1, 4]}));
        rig.run("edit.undo", json!({}));
        assert_eq!(rig.state().selected, [1, 4]);
        rig.drag(rig.in_editor(48.0, 0.8), rig.in_editor(72.0, 0.8));
        assert_eq!(rig.ticks(), [0, 72, 120, 168]);
        rig.run("edit.undo", json!({}));
        assert_eq!(rig.ticks(), [0, 48, 96, 144]);
    }

    #[test]
    fn the_editor_draws_bends_selects_and_types_levels() {
        let mut rig = Rig::new();
        rig.run("automation.edit", json!({"automation": 0}));
        // The pencil: a click adds a point on the grid, a drag on a point moves it.
        let at = rig.in_editor(1150.0, 0.6);
        rig.click_at(at, json!({}));
        assert!(rig.ticks() == [0, 384, 768, 1152] && close(rig.clip().points[3].value, 0.6), "{:?}", rig.clip().points);
        let (from, to) = (rig.in_editor(384.0, 0.8), rig.in_editor(470.0, 0.5));
        rig.drag(from, to);
        assert!(rig.ticks()[1] == 480 && close(rig.clip().points[1].value, 0.5), "{:?}", rig.clip().points);
        // Slide: the points after a dragged one go along with it.
        rig.click("autoedit.slide");
        let (from, to) = (rig.in_editor(480.0, 0.5), rig.in_editor(576.0, 0.5));
        rig.drag(from, to);
        assert_eq!((rig.ticks(), rig.state().slide), (vec![0, 576, 864, 1248], true));
        rig.run("edit.undo", json!({}));
        rig.click("autoedit.slide");
        assert!(rig.ticks() == [0, 480, 768, 1152] && !rig.state().slide);

        // The handle half way along a stretch bends it: the curve follows the pointer. A right-click straightens it.
        let (from, to) = (rig.in_editor(240.0, 0.35), rig.in_editor(240.0, 0.25));
        rig.drag(from, to);
        assert!(rig.clip().points[0].tension > 0.2 && close(rig.clip().curve_at(240.0).unwrap(), 0.25), "{:?}", rig.clip().points[0]);
        rig.click_at(to, json!({"button": "secondary"}));
        assert_eq!(rig.clip().points[0].tension, 0.0);

        // A point's menu: the shape of the stretch after it, its level typed in the target's units, copied and pasted.
        let (first, second) = (rig.in_editor(0.0, 0.2), rig.in_editor(480.0, 0.5));
        rig.pick(second, "autoedit.point", "mode.hold");
        assert_eq!(rig.clip().points[1].mode, CurveMode::Hold);
        rig.pick(second, "autoedit.point", "typeValue");
        rig.send("ui.key", json!({"key": "A", "ctrl": true}));
        rig.send("ui.text", json!({"text": "138 BPM"}));
        rig.send("ui.key", json!({"key": "Enter"}));
        assert!(close(rig.clip().points[1].value, 0.25), "{:?} ({})", rig.clip().points[1], rig.h.state().status);
        let second = rig.in_editor(480.0, 0.25);
        rig.pick(second, "autoedit.point", "copyValue");
        rig.pick(first, "autoedit.point", "pasteValue");
        assert_eq!(rig.clip().points[0].value, rig.clip().points[1].value);
        let first = rig.in_editor(0.0, 0.25);
        rig.pick(first, "autoedit.point", "delete");
        assert_eq!(rig.ticks(), [480, 768, 1152]);

        // The line tool lays a straight line over what was under it.
        rig.click("autoedit.tool.line");
        let (from, to) = (rig.in_editor(600.0, 0.9), rig.in_editor(1000.0, 0.1));
        rig.drag(from, to);
        assert_eq!((rig.ticks(), rig.state().tool), (vec![480, 600, 1008, 1152], Tool::Line));
        // The pencil writes a point on every grid line it passes, as one step to undo.
        rig.click("autoedit.tool.draw");
        let steps = rig.h.state().session.history().0.len();
        let (from, to) = (rig.in_editor(1200.0, 0.2), rig.in_editor(1400.0, 0.6));
        rig.drag(from, to);
        let drawn: Vec<AutoPoint> = rig.clip().points.iter().copied().filter(|pt| pt.tick >= 1200).collect();
        assert_eq!(drawn.iter().map(|pt| pt.tick).collect::<Vec<_>>(), (1200..=1392).step_by(24).collect::<Vec<_>>());
        assert!(drawn.windows(2).all(|w| w[0].value < w[1].value) && close(drawn[0].value, 0.2) && close(drawn[8].value, 0.6), "{drawn:?}");
        assert_eq!(rig.h.state().session.history().0.len(), steps + 1);

        // Select: a box takes the points inside it, and a drag on one of them moves them all.
        rig.click("autoedit.tool.select");
        let (from, to) = (rig.in_editor(550.0, 1.0), rig.in_editor(1050.0, 0.0));
        rig.drag(from, to);
        assert_eq!(rig.state().selected, [1, 2]);
        let (from, to) = (rig.in_editor(600.0, 0.9), rig.in_editor(650.0, 0.85));
        rig.drag(from, to);
        let moved = &rig.clip().points;
        assert!((moved[1].tick, moved[2].tick) == (648, 1056) && close(moved[1].value, 0.85) && close(moved[2].value, 0.05), "{moved:?}");
        // The keys work on the selection: Delete takes it away, Ctrl+A takes everything.
        rig.send("ui.key", json!({"key": "Delete"}));
        assert_eq!((rig.ticks().len(), rig.state().selected.len()), (11, 0));
        rig.send("ui.key", json!({"key": "A", "ctrl": true}));
        assert_eq!(rig.state().selected.len(), 11);
        let before: Vec<f32> = rig.clip().points.iter().map(|pt| pt.value).collect();
        rig.click("autoedit.flipV");
        assert!(rig.clip().points.iter().zip(&before).all(|(now, was)| close(now.value, 1.0 - was)));
        rig.click("autoedit.simplify");
        assert!(rig.ticks().len() < 6, "the pencil's ramp is two points again: {:?}", rig.ticks());
        rig.click("autoedit.snap");
        assert!(!rig.state().snap);

        // The LFO key opens the clip's properties, where the LFO is set.
        rig.click("autoedit.lfo");
        assert_eq!(rig.state().props, Some(0));
        for key in ["on", "sync", "multiply"] {
            rig.click(&format!("autoprops.lfo.{key}"));
        }
        rig.click("autoprops.lfo.shape");
        rig.click("autoprops.lfo.shape.3");
        let lfo = rig.clip().lfo;
        assert!(lfo.on && !lfo.sync && lfo.multiply && lfo.shape == LfoShape::Square, "{lfo:?}");
        // Unsynced, the rate is a knob in Hz; synced, a choice of beats.
        let knob = rig.rect("autoprops.lfo.hz").center();
        rig.drag(knob, knob - vec2(0.0, 40.0));
        assert!(rig.clip().lfo.hz > 2.5);
        rig.click("autoprops.lfo.sync");
        rig.click("autoprops.lfo.beats");
        rig.click("autoprops.lfo.beats.0");
        assert_eq!(rig.clip().lfo.beats, LFO_BEATS[0]);
        for command in ["automation.props", "automation.edit"] {
            rig.run(command, json!({"open": false}));
        }
        assert!(!rig.h.state().last_widgets.iter().any(|(id, _)| id.starts_with("autoedit.") || id.starts_with("autoprops.")));
    }

    #[test]
    fn double_clicking_after_the_last_point_restores_the_whole_placement() {
        let mut rig = Rig::paced(1.0 / 60.0);
        rig.run("automation.point", json!({"automation": 0, "index": 2, "tick": 1536, "value": 0.4, "slide": true}));
        rig.run("automation.point", json!({"automation": 0, "index": 2, "tick": 768, "value": 0.4, "slide": false}));
        let before = rig.app().session.project.clone();
        assert_eq!(before.clips[0].len, 1536);
        let history = rig.app().session.history();
        let clip = rig.rect("playlist.clip0");
        let at = pos2(clip.left() + clip.width() * 0.75, clip.bottom() - 6.0);
        for first in [true, false] {
            rig.h.event(egui::Event::PointerMoved(at));
            for pressed in [true, false] {
                rig.h.event(egui::Event::PointerButton { pos: at, button: PointerButton::Primary, pressed, modifiers: Modifiers::NONE });
            }
            rig.h.step();
            if first {
                assert_eq!(rig.ticks().len(), 4);
                assert!(rig.app().session.project.clips[0].len < 1536);
            }
        }
        rig.h.run_steps(3);
        assert_eq!(rig.state().clip, Some(0));
        assert_eq!(rig.app().session.project, before);
        assert_eq!(rig.app().session.history(), history);
    }

    #[test]
    fn the_playlist_bends_curves_opens_point_menus_and_the_editor() {
        // At a screen's pace: a double-click is two clicks within a third of a second.
        let mut rig = Rig::paced(1.0 / 60.0);
        // A point's menu opens on a right-click; Delete is in it.
        let top = rig.in_playlist(384.0, 0.8);
        rig.pick(top, "playlist.point", "mode.smooth");
        assert_eq!(rig.clip().points[1].mode, CurveMode::Smooth);
        rig.pick(top, "playlist.point", "delete");
        assert_eq!(rig.ticks(), [0, 768]);
        // The handle of the stretch that is left bends it; a right-click on it straightens it.
        let (from, to) = (rig.in_playlist(384.0, 0.3), rig.in_playlist(384.0, 0.95));
        rig.drag(from, to);
        assert!(rig.clip().points[0].tension < -0.2, "{:?}", rig.clip().points[0]);
        let handle = rig.in_playlist(384.0, rig.clip().curve_at(384.0).unwrap());
        rig.click_at(handle, json!({"button": "secondary"}));
        assert_eq!((rig.clip().points[0].tension, rig.h.state().session.project.clips.len()), (0.0, 1));

        // The clip menu leads to the properties and the editor.
        let empty = rig.in_playlist(192.0, 0.9);
        rig.click_at(empty, json!({"button": "secondary", "alt": true}));
        rig.click("playlist.menu.properties");
        assert_eq!(rig.state().props, Some(0));
        rig.run("automation.props", json!({"open": false}));
        // A click on the clip adds a point; a double-click opens the editor instead, and leaves none behind.
        rig.click_at(empty, json!({}));
        assert_eq!(rig.ticks().len(), 3);
        let history = rig.app().session.history();
        let other = rig.in_playlist(576.0, 0.9);
        for click in 0..2 {
            // Each event takes a frame: the clicks are a twentieth of a second apart.
            rig.h.event(egui::Event::PointerMoved(other));
            for pressed in [true, false] {
                rig.h.event(egui::Event::PointerButton { pos: other, button: PointerButton::Primary, pressed, modifiers: Modifiers::NONE });
            }
            rig.h.step();
            assert_eq!(rig.ticks().len(), 4 - click, "the first click adds a point, the second takes it back");
        }
        rig.h.run_steps(3);
        assert_eq!((rig.ticks().len(), rig.state().clip), (3, Some(0)));
        assert_eq!(rig.app().session.history(), history);
        rig.rect("autoedit.curve");
    }
}
