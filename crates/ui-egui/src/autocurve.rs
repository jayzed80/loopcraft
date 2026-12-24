//! Automation curves as data for the framework's value line: the points, keys, sampled trace and bends of an
//! automation clip ([`line`]), the commands each edit of the line runs ([`apply`], [`straighten`]), and the menu of a
//! point. The playlist's automation clips and the automation editor both host the line over this data, so the pencil,
//! bend, point menu and straighten rules exist once.

use craft::behavior::{EditEvent, EditEvents};
use craft::time::Tick;
use craft::timeline::ui::ValueLineEdit;
use craft::timeline::{ValueBend, ValueKey, ValueLineInfo};
use craft::ui::contract::{Props as _, Show as _};
use craft::ui::display::Divider;
use craft::ui::menu::{Menu, MenuItem};
use egui::Ui;
use loopcraft_engine::autoedit::Tool;
use loopcraft_project::{AutoPoint, AutomationClip, CurveMode, MAX_POINTS, Project, STEP};
use serde_json::{Value, json};

use crate::autoedit::{PENCIL_STEP, pencil};
use crate::{LoopcraftApp, gesture, grid};

/// The ticks between two samples of a curve's trace, and the most samples one stretch is drawn with.
const STEP_TICKS: f32 = 1.5;
const MAX_SAMPLES: f32 = 2048.0;
/// Full travel in points for a flat segment's bend slider, independent of the lane height.
const SLIDER_TRAVEL: f32 = 80.0;
/// The step counts the menu of a stairs or pulse stretch offers.
const STEPS: [u8; 8] = [2, 3, 4, 6, 8, 12, 16, 32];

/// The grid line nearest `tick`.
pub fn nearest(tick: f32, grid: u32) -> u32 {
    grid::snap(tick + grid.max(1) as f32 / 2.0, grid.max(1))
}

/// What the playlist remembers of its curves between frames.
#[derive(Default)]
pub struct Picked {
    /// The point (automation clip, index) the open point menu is for.
    pub menu: Option<(usize, usize)>,
    /// The point the last click added: a double-click opens the editor and takes it back.
    pub added: Option<AddedPoint>,
    /// The point of the automation editor's clip its open point menu is for: the editor's own, so a playlist clip of
    /// the same curve opens no menu with it.
    pub point: Option<usize>,
}

/// The first click can resize the clip under the pointer. Keep its original
/// bounds until the second click, and only cancel this particular edit.
pub struct AddedPoint {
    pub clip: usize,
    pub rect: egui::Rect,
    pub revision: u64,
    pub drag: String,
}

/// An automation clip's curve as data: the owned points and keys, the trace sampled from the curve the clip draws (and,
/// with its LFO on, the one the song hears), one bend per stretch that can be bent, and the line's automation key. A
/// host lends it to the framework's value line through [`Line::info`].
pub(crate) struct Line {
    points: Vec<(Tick, f32)>,
    keys: Vec<ValueKey>,
    trace: Vec<(Tick, f32)>,
    heard: Option<Vec<(Tick, f32)>>,
    bends: Vec<ValueBend>,
    key: String,
}

impl Line {
    /// Lends the line as the framework's `ValueLineInfo`: the drawn curve as its trace, the heard one over it while the
    /// LFO is on, and the bends. The selection is the host's to chain (`selected`).
    pub(crate) fn info(&self) -> ValueLineInfo<'_> {
        let info = ValueLineInfo::new(&self.points, &self.keys, &self.key).trace(&self.trace).bends(&self.bends);
        match &self.heard {
            Some(heard) => info.heard(heard),
            None => info,
        }
    }

    /// Extend the editor preview to the right edge. Only the drawn level holds after the last
    /// point. The LFO continues in clip time, including when a placement runs past that point.
    pub(crate) fn held_to(mut self, end: Tick, auto: &AutomationClip, tempo: f32) -> Line {
        let Some(&(at, level)) = self.trace.last() else {
            return self;
        };
        if at >= end {
            return self;
        }
        self.trace.push((end, level));
        if let Some(heard) = &mut self.heard {
            let span = grid::app_tick(end - at);
            let samples = sample_count(span);
            for n in 1..=samples {
                let offset = span * (n as f32 / samples as f32);
                let tick = f64::from(auto.end()) + f64::from(offset);
                let x = if n == samples { end } else { at + grid::tick(offset) };
                heard.push((x, auto.lfo.apply(level, tick, tempo)));
            }
        }
        self
    }
}

/// The line of automation clip `automation`, keyed `key`, with the curve's time `origin` ticks along its host's axis
/// (a playlist clip's start less its offset; zero in the editor): an empty line for a clip that is gone.
pub(crate) fn line(project: &Project, automation: usize, key: &str, origin: Tick) -> Line {
    let mut line = Line { points: Vec::new(), keys: Vec::new(), trace: Vec::new(), heard: None, bends: Vec::new(), key: key.to_owned() };
    let Some(auto) = project.automation.get(automation) else {
        return line;
    };
    line.points = auto.points.iter().map(|point| (grid::tick(point.tick as f32) + origin, point.value)).collect();
    line.keys = line.points.iter().map(|&(at, position)| ValueKey::new(at, position)).collect();
    let (trace, heard) = sampled(auto, project.tempo, origin);
    line.trace = trace;
    line.heard = auto.lfo.on.then_some(heard);
    line.bends = auto
        .points
        .windows(2)
        .enumerate()
        .filter_map(|(segment, pair)| {
            let (a, b) = (pair.first()?, pair.get(1)?);
            // A stretch that holds has nothing to bend.
            (!a.mode.held()).then(|| {
                let at = grid::tick((a.tick as f32 + b.tick as f32) / 2.0) + origin;
                ValueBend::new(segment, at, a.value + (b.value - a.value) * a.shape(0.5))
            })
        })
        .collect();
    line
}

/// Keep the same sampling limit for a stretch between points and the editor's tail.
fn sample_count(span: f32) -> u32 {
    (span / STEP_TICKS).ceil().clamp(1.0, MAX_SAMPLES) as u32
}

/// The curve of `auto` from its first point to its last, sampled closely enough in ticks to follow each stretch's
/// shape (and the LFO's wave): the drawn levels and the levels the song hears at the same ticks, placed `origin` along.
fn sampled(auto: &AutomationClip, tempo: f32, origin: Tick) -> (Vec<(Tick, f32)>, Vec<(Tick, f32)>) {
    let (mut drawn, mut heard) = (Vec::new(), Vec::new());
    let mut push = |tick: f64, level: f32| {
        let at = grid::tick(tick as f32) + origin;
        drawn.push((at, level));
        if auto.lfo.on {
            heard.push((at, auto.lfo.apply(level, tick, tempo)));
        }
    };
    for pair in auto.points.windows(2) {
        let (Some(a), Some(b)) = (pair.first(), pair.get(1)) else {
            continue;
        };
        let start = f64::from(a.tick);
        let span = b.tick.saturating_sub(a.tick);
        let samples = sample_count(span as f32);
        // Both sides of a reversed hold start at the same tick. Without the second vertex
        // the framework would join the points with a ramp as wide as the sampling interval.
        push(start, a.value);
        if a.mode == CurveMode::ReversedHold && span > 0 {
            push(start, b.value);
        }
        // The next stretch or the final point supplies the endpoint.
        for n in 1..samples {
            let tick = start + f64::from(span) * f64::from(n) / f64::from(samples);
            push(tick, a.level_at(b, tick));
        }
    }
    if let Some(last) = auto.points.last() {
        push(f64::from(last.tick), last.value);
    }
    (drawn, heard)
}

/// The host that ran a line, which says how the line's reports read.
#[derive(Clone, Copy)]
pub(crate) enum LineHost<'a> {
    /// A playlist clip's lane: a key's move names the key by its place in time order, and a stroke is the pencil's.
    Lane,
    /// The automation editor under `tool`, its selection `selected`: under Select a key's move names the held key's
    /// place in `selected` and moves the whole selection, and under Line a stroke lays one straight line.
    Editor { tool: Tool, selected: &'a [usize] },
}

/// The line an edit is for: automation clip `automation`, its curve `origin` ticks along the host's axis, as `host`
/// ran it.
#[derive(Clone, Copy)]
struct Target<'a> {
    automation: usize,
    origin: Tick,
    host: LineHost<'a>,
}

/// Runs the automation commands for one edit of a playlist lane's line of automation clip `automation`, whose curve
/// starts `origin` ticks along the lane (`line`). Returns the drag key to cancel if a click adds
/// a point and the next click opens the editor.
pub(crate) fn apply(app: &mut LoopcraftApp, automation: usize, edit: &EditEvent<ValueLineEdit>, key: &str, origin: Tick) -> Option<String> {
    apply_as(app, automation, edit, key, origin, LineHost::Lane)
}

/// Runs the automation commands for one edit of the line of automation clip `automation` that `host` ran, its curve
/// `origin` ticks along the host's axis, its undo merge key made of `key` and the edit's gesture (`gesture::steps`): a
/// key's move, a bend, or a stroke of the pencil or the line tool.
pub(crate) fn apply_as(
    app: &mut LoopcraftApp,
    automation: usize,
    edit: &EditEvent<ValueLineEdit>,
    key: &str,
    origin: Tick,
    host: LineHost<'_>,
) -> Option<String> {
    let mut events = EditEvents::new();
    events.push(edit.clone());
    let click = matches!(edit, EditEvent::Set { .. });
    let commit = matches!(edit, EditEvent::Commit { .. });
    let target = Target { automation, origin, host };
    let mut added = None;
    for (step, drag) in gesture::steps(&events, key) {
        added = run(app, target, &step, drag, click, commit);
    }
    added
}

/// Straightens the stretch after point `segment` of automation clip `automation`: the menu of a bend handle.
pub(crate) fn straighten(app: &mut LoopcraftApp, automation: usize, segment: usize) {
    app.exec("automation.shape", json!({"automation": automation, "index": segment, "tension": 0}));
}

/// `params` with the merge key `drag` when the step has one.
pub(crate) fn merged(mut params: Value, drag: &Option<String>) -> Value {
    if let Some(drag) = drag {
        params["drag"] = json!(drag);
    }
    params
}

/// A playlist click is its own undo step. A second click can cancel it in full, including any
/// placement lengths it changed. The editor adds a point without a pending double-click.
fn add_point(app: &mut LoopcraftApp, target: Target<'_>, tick: u32, value: f32) -> Option<String> {
    let drag = matches!(target.host, LineHost::Lane).then(|| format!("playlist.point#{}", app.session.revision));
    let params = json!({"automation": target.automation, "tick": tick, "value": value});
    app.exec("automation.point", merged(params, &drag))?;
    drag
}

/// One step of a line edit as commands. `click` marks a one-step stroke (a click with no drag), `commit` the end of
/// a gesture.
fn run(app: &mut LoopcraftApp, target: Target<'_>, edit: &ValueLineEdit, drag: Option<String>, click: bool, commit: bool) -> Option<String> {
    let Target { automation, origin, host } = target;
    let snap = app.session.view.automation.snap;
    let bar = app.session.project.bar_ticks().max(1);
    // The line reports frame-snapped ticks on the host's axis; points land on the nearest line of the snap grid in the
    // curve's own time.
    let grid = if snap { app.snap_grid(STEP, bar) } else { 1 };
    let at = |t: Tick| nearest(grid::app_tick(t - origin), grid);
    let points = app.session.project.automation.get(automation).map(|auto| auto.points.clone()).unwrap_or_default();
    match edit {
        ValueLineEdit::MoveKey { to, position, index, .. } => match host {
            // The point held goes under the pointer and the rest of the selection with it.
            LineHost::Editor { tool: Tool::Select, selected } if !(app.session.view.automation.slide && selected.len() == 1) => {
                let point = points.get(*selected.get(*index)?)?;
                let (dtick, dvalue) = (i64::from(at(*to)) - i64::from(point.tick), position - point.value);
                if (dtick, dvalue) != (0, 0.0) {
                    app.exec("automation.movePoints", merged(json!({"automation": automation, "dtick": dtick, "dvalue": dvalue}), &drag));
                }
            }
            // With Slide on, a lone point held moves as one point does, and automation.point takes the later ones along.
            LineHost::Editor { tool: Tool::Select, selected } => {
                let &point = selected.get(*index)?;
                app.exec("automation.point", merged(json!({"automation": automation, "index": point, "tick": at(*to), "value": position}), &drag));
            }
            _ => {
                let params = json!({"automation": automation, "index": index, "tick": at(*to), "value": position});
                app.exec("automation.point", merged(params, &drag));
            }
        },
        ValueLineEdit::Bend { segment, position, travel, .. } => {
            let (a, b) = (points.get(*segment)?, points.get(segment + 1)?);
            let rise = b.value - a.value;
            // The tension that puts the middle of the stretch where the pointer is.
            let mid = if rise.abs() > 1e-3 { (position - a.value) / rise } else { 0.5 + travel / SLIDER_TRAVEL };
            let params = json!({"automation": automation, "index": segment, "tension": AutoPoint::tension_for(mid)});
            app.exec("automation.shape", merged(params, &drag));
        }
        // A key the line adds where it was clicked (the pencil's click on a clip's body or name band): a point there.
        ValueLineEdit::AddKey { at: added, position, .. } => {
            return add_point(app, target, at(*added), position.clamp(0.0, 1.0));
        }
        // Delete on a focused key.
        ValueLineEdit::DeleteKey { at: gone, .. } => {
            if let Some(index) = points.iter().position(|point| grid::tick(point.tick as f32) + origin == *gone) {
                match host {
                    // A key of the editor's selection takes the whole selection with it.
                    LineHost::Editor { selected, .. } if selected.contains(&index) => {
                        app.exec("automation.removePoints", json!({"automation": automation}));
                    }
                    _ => {
                        app.exec("automation.removePoint", json!({"automation": automation, "index": index}));
                    }
                }
            }
        }
        ValueLineEdit::Stroke { points: stroke, .. } => {
            let placed: Vec<(u32, f32)> = stroke.iter().map(|&(t, level)| (at(t), level.clamp(0.0, 1.0))).collect();
            match placed.as_slice() {
                [] => {}
                // A click with no drag adds a point.
                [(tick, level)] if click => return add_point(app, target, *tick, *level),
                // The line tool lays its line once, at the release, in place of what lay under it.
                [first, .., last] if matches!(host, LineHost::Editor { tool: Tool::Line, .. }) => {
                    if commit && first.0 != last.0 {
                        let line = json!([[first.0, first.1], [last.0, last.1]]);
                        app.exec("automation.draw", merged(json!({"automation": automation, "points": line}), &drag));
                    }
                }
                _ => {
                    // The pencil writes the stroke's newest stretches. The one before the newest is written again:
                    // the stroke's first stretch arrives with its second, and writing a stretch again changes nothing.
                    let from = placed.len().saturating_sub(3);
                    let tail = placed.get(from..).unwrap_or_default();
                    let step = if grid > 1 { grid } else { PENCIL_STEP };
                    let mut prev = None;
                    for (index, &to) in tail.iter().enumerate() {
                        let from = prev.unwrap_or(to);
                        prev = Some(to);
                        if tail.len() > 1 && index == 0 {
                            continue;
                        }
                        let Some(curve) = app.session.project.automation.get(automation) else {
                            break;
                        };
                        let (written, _, short) = pencil(from, to, step, |a, b| room(&curve.points, a, b));
                        if !written.is_empty() {
                            app.exec("automation.draw", merged(json!({"automation": automation, "points": written}), &drag));
                        }
                        if short {
                            full(app);
                            break;
                        }
                    }
                }
            }
        }
        _ => {}
    }
    None
}

/// The grid lines `step` ticks apart: the one at or before a tick, and the one after it.
pub fn every(step: u32) -> impl Fn(u32) -> (u32, u32) {
    let step = step.max(1);
    move |tick| {
        let at = tick - tick % step;
        (at, at.saturating_add(step))
    }
}

/// The grid lines a stroke of the pencil crosses going from `from` to `to` (each a tick and a
/// level), in the order it meets them: past `from`, as far as `to` and that one too, each with the
/// level the straight line between them has there. `lines(tick)` is the grid line at or before a
/// tick and the one after it. No more than a curve holds: a stroke past that could not be kept.
pub fn crossings(from: (f32, f32), to: (f32, f32), lines: impl Fn(u32) -> (u32, u32)) -> Vec<(u32, f32)> {
    let ((a, was), (b, now)) = (from, to);
    let mut crossed = Vec::new();
    if b > a {
        let mut line = lines(a as u32).1;
        while line as f32 <= b && crossed.len() < MAX_POINTS {
            crossed.push(line);
            let next = lines(line).1;
            if next <= line {
                break;
            }
            line = next;
        }
    } else {
        let mut at = a.ceil() as u32;
        while at > 0 && crossed.len() < MAX_POINTS {
            let line = lines(at - 1).0;
            if (line as f32) < b {
                break;
            }
            crossed.push(line);
            at = line;
        }
    }
    // (With no way gone there is no line crossed, and nothing to divide by.)
    crossed.into_iter().map(|line| (line, was + (now - was) * (line as f32 - a) / (b - a))).collect()
}

/// How many points a stroke may write over `from..=to` of a curve: what a curve holds, less the
/// points it keeps outside that stretch.
pub fn room(points: &[AutoPoint], from: u32, to: u32) -> usize {
    let (from, to) = (from.min(to), from.max(to));
    let kept = points.partition_point(|pt| pt.tick < from) + points.len().saturating_sub(points.partition_point(|pt| pt.tick <= to));
    MAX_POINTS.saturating_sub(kept)
}

/// Says that a stroke stopped where the curve ran out of room: what it wrote up to there stays.
pub fn full(app: &mut LoopcraftApp) {
    app.status = format!("The curve is full: an automation clip holds at most {MAX_POINTS} points, and the stroke stops there");
}

/// The right-click menu of point `index`: the shape of the stretch after it, its level typed in or copied and
/// pasted, and Delete. Its entries are `<menu>.<item>` for agents.
pub fn point_menu(app: &mut LoopcraftApp, ui: &mut Ui, menu: &str, automation: usize, index: usize) {
    let project = app.session.project.clone();
    let Some((auto, point)) = project.automation.get(automation).and_then(|auto| Some((auto, *auto.points.get(index)?))) else {
        return;
    };
    let at = json!({"automation": automation, "index": index});
    let with = |key: &str, value: Value| {
        let mut params = at.clone();
        params[key] = value;
        params
    };
    let row = |ui: &mut Ui, item: &str, label: &str, enabled: bool| {
        MenuItem::new(label.to_owned()).enabled(enabled).automation_key(format!("{menu}.{item}")).show(ui).ran
    };
    let mut shape = None;
    let _ = Menu::submenu_row_keyed(ui, "Mode", format!("{menu}.mode"), true, None, |ui, _| {
        for mode in CurveMode::ALL {
            let id = json!(mode);
            if row(ui, &format!("mode.{}", id.as_str().unwrap_or_default()), mode.label(), point.mode != mode) {
                shape = Some(with("mode", id));
            }
        }
    });
    if point.mode.stepped() {
        let _ = Menu::submenu_row_keyed(ui, "Steps", format!("{menu}.steps"), true, None, |ui, _| {
            for steps in STEPS {
                if row(ui, &format!("steps.{steps}"), &steps.to_string(), point.stairs() != steps) {
                    shape = Some(with("steps", json!(steps)));
                }
            }
        });
    }
    if row(ui, "straighten", "Reset tension", point.bend() != 0.0) {
        shape = Some(with("tension", json!(0)));
    }
    if let Some(params) = shape {
        app.exec("automation.shape", params);
    }
    let _ = Divider::horizontal().show(ui);
    if row(ui, "typeValue", "Type in value…", true) {
        let shown = loopcraft_engine::autoedit::readout(&project, &auto.target, point.value);
        app.ask("Point value", &shown, "automation.pointValue", at.clone());
    }
    if row(ui, "copyValue", "Copy value", true) {
        app.exec("automation.copyValue", at.clone());
    }
    if row(ui, "pasteValue", "Paste value", app.session.view.automation.value.is_some()) {
        app.exec("automation.pasteValue", at.clone());
    }
    let _ = Divider::horizontal().show(ui);
    if row(ui, "delete", "Delete", true) {
        app.exec("automation.removePoint", at);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use loopcraft_project::{Lfo, LfoShape};

    #[test]
    fn reversed_hold_draws_a_vertical_jump_at_the_point() {
        let a = AutoPoint { mode: CurveMode::ReversedHold, ..AutoPoint::at(12, 0.9) };
        let b = AutoPoint::at(24, 0.1);
        let auto = AutomationClip { points: vec![a, b], ..AutomationClip::default() };
        let project = Project { automation: vec![auto], ..Project::default() };
        let origin = grid::tick(5.0);
        let at = origin + grid::tick(a.tick as f32);
        let curve = line(&project, 0, "curve", origin);
        assert!(curve.trace.windows(2).any(|pair| pair == [(at, a.value), (at, b.value)]));
        assert!(curve.bends.is_empty());
    }

    #[test]
    fn the_editor_holds_the_drawn_level_and_keeps_the_lfo_running_after_the_last_point() {
        for lfo in
            [Lfo { on: true, sync: false, hz: 3.0, shape: LfoShape::Square, ..Lfo::default() }, Lfo { on: true, sync: true, beats: 0.125, ..Lfo::default() }]
        {
            // End the ramp partway through a cycle so restarting the phase also fails.
            let clip = AutomationClip { points: vec![AutoPoint::at(0, 0.2), AutoPoint::at(51, 0.4)], lfo, ..AutomationClip::default() };
            let project = Project { tempo: 130.0, automation: vec![clip], ..Project::default() };
            let auto = &project.automation[0];
            let end = grid::tick(243.0);
            let curve = line(&project, 0, "curve", Tick::ZERO).held_to(end, auto, project.tempo);
            let last = grid::tick(auto.end() as f32);
            let heard = curve.heard.as_ref().unwrap();
            assert_eq!(curve.trace.last().copied(), Some((end, auto.points.last().unwrap().value)));
            assert_eq!(heard.last().map(|p| p.0), Some(end));
            let mut varies = false;
            for &(at, level) in heard.iter().filter(|(at, _)| *at > last) {
                let expected = auto.value_at(f64::from(grid::app_tick(at)), project.tempo).unwrap();
                assert!((level - expected).abs() < 1e-5, "{lfo:?} at {at:?}");
                varies |= at < end && (level - heard.last().unwrap().1).abs() > 1e-3;
            }
            assert!(varies, "the heard line keeps moving past the last point for {lfo:?}");
        }
    }
}
