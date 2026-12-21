//! Automation curves on screen: where a curve lies, how it is painted, what of it is under the
//! pointer, what a drag of a point or of a stretch's handle does, and the menu of a point. The
//! playlist's automation clips and the automation editor both draw and edit their curves here.

use egui::{Color32, Pos2, Rangef, Shape, Stroke, Ui, pos2};
use loopcraft_project::{AutoPoint, AutomationClip, CurveMode, MAX_POINTS};
use serde_json::json;

use crate::theme as t;
use crate::{LoopcraftApp, snap, widgets};

/// How close the pointer has to be to a point or a handle to take it.
const GRAB: f32 = 7.0;
/// The least a stretch has to span on screen to show its handle.
const HANDLE_SPAN: f32 = 26.0;
/// The pixels between two samples of a curve, and the most samples one stretch is drawn with.
const STEP_PX: f32 = 1.5;
const MAX_SAMPLES: f32 = 2048.0;
/// The step counts the menu of a stairs or pulse stretch offers.
const STEPS: [u8; 8] = [2, 3, 4, 6, 8, 12, 16, 32];

/// The grid line nearest `tick`.
pub fn nearest(tick: f32, grid: u32) -> u32 {
    snap(tick + grid.max(1) as f32 / 2.0, grid.max(1))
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

/// What the playlist remembers of its curves between frames.
#[derive(Default)]
pub struct Picked {
    /// The point (automation clip, index) the open point menu is for.
    pub menu: Option<(usize, usize)>,
    /// The point the last click added: a double-click opens the editor and takes it back.
    pub added: Option<AddedPoint>,
}

/// The first click can resize the clip under the pointer. Keep its original
/// bounds until the second click, and only cancel this particular edit.
pub struct AddedPoint {
    pub clip: usize,
    pub rect: egui::Rect,
    pub revision: u64,
    pub drag: String,
}

/// Where a curve lies on screen.
#[derive(Clone, Copy)]
pub struct Frame {
    /// The x of the curve's tick 0, and the pixels a tick takes.
    pub origin: f32,
    pub ppt: f32,
    /// The y of level 0 and of level 1.
    pub floor: f32,
    pub ceiling: f32,
}

impl Frame {
    pub fn x(&self, tick: f64) -> f32 {
        self.origin + tick as f32 * self.ppt
    }

    pub fn y(&self, level: f32) -> f32 {
        self.floor + (self.ceiling - self.floor) * level
    }

    pub fn pos(&self, point: &AutoPoint) -> Pos2 {
        pos2(self.x(f64::from(point.tick)), self.y(point.value))
    }

    /// The tick under `x`; none before the curve's start.
    pub fn tick(&self, x: f32) -> f32 {
        ((x - self.origin) / self.ppt.max(1e-6)).max(0.0)
    }

    pub fn level(&self, y: f32) -> f32 {
        ((y - self.floor) / (self.ceiling - self.floor).min(-1e-3)).clamp(0.0, 1.0)
    }

    /// Where the handle of the stretch from `a` to `b` sits: on the curve, half way along. None
    /// for a stretch too short to show one, or one that holds (it has nothing to bend).
    fn handle(&self, a: &AutoPoint, b: &AutoPoint) -> Option<Pos2> {
        let (from, to) = (self.pos(a), self.pos(b));
        (to.x - from.x >= HANDLE_SPAN && !a.mode.held()).then(|| pos2((from.x + to.x) / 2.0, self.y(a.value + (b.value - a.value) * a.shape(0.5))))
    }
}

/// What of a curve the pointer is on: a point, or the handle of the stretch after one.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Hit {
    Point(usize),
    Handle(usize),
}

/// The points and the stretches' handles of a curve: (which, where).
fn handles<'a>(frame: &'a Frame, points: &'a [AutoPoint]) -> impl Iterator<Item = (Hit, Pos2)> + 'a {
    let stretches = points.windows(2).enumerate().filter_map(|(i, pair)| Some((Hit::Handle(i), frame.handle(pair.first()?, pair.get(1)?)?)));
    points.iter().enumerate().map(|(i, point)| (Hit::Point(i), frame.pos(point))).chain(stretches)
}

/// What of `auto` is under `pos`: the nearest point within reach, else the nearest handle.
pub fn hit(frame: &Frame, auto: &AutomationClip, pos: Pos2) -> Option<Hit> {
    let near = |points: bool| {
        let reached = handles(frame, &auto.points).filter(|(hit, at)| matches!(hit, Hit::Point(_)) == points && at.distance(pos) < GRAB);
        reached.min_by(|a, b| a.1.distance(pos).total_cmp(&b.1.distance(pos))).map(|(hit, _)| hit)
    };
    near(true).or_else(|| near(false))
}

/// Paints `auto` between the screen columns of `span`: the curve, flat beyond its ends, with a
/// handle on every point (`selected` ones lit) and a smaller one on every stretch that can be
/// bent. With its LFO on, the drawn curve is faint under what the song hears.
pub fn paint(p: &egui::Painter, frame: &Frame, auto: &AutomationClip, span: Rangef, tempo: f32, selected: &[usize], ink: Color32) {
    let (Some(first), Some(last)) = (auto.points.first(), auto.points.last()) else { return };
    let (from, to) = (f64::from(frame.tick(span.min)), f64::from(frame.tick(span.max)));
    let lfo = auto.lfo.on;
    let (mut drawn, mut heard) = (Vec::new(), Vec::new());
    // A stretch of the curve, sampled closely enough to follow its shape (and the LFO's wave).
    let mut stretch = |start: f64, end: f64, level: &dyn Fn(f64) -> f32| {
        let (start, end) = (start.max(from), end.min(to));
        if start > end {
            return;
        }
        let samples = ((end - start) as f32 * frame.ppt / STEP_PX).ceil().clamp(1.0, MAX_SAMPLES) as u32;
        for n in 0..=samples {
            // Just short of its end: there the next stretch begins, and may begin somewhere else.
            let tick = start + (end - start) * (f64::from(n) / f64::from(samples)).min(0.999_999);
            let (x, level) = (frame.x(tick), level(tick));
            drawn.push(pos2(x, frame.y(level)));
            if lfo {
                heard.push(pos2(x, frame.y(auto.lfo.apply(level, tick, tempo))));
            }
        }
    };
    stretch(from, f64::from(first.tick), &|_| first.value);
    for pair in auto.points.windows(2) {
        let (Some(a), Some(b)) = (pair.first(), pair.get(1)) else { continue };
        if a.mode == CurveMode::ReversedHold && a.tick < b.tick {
            stretch(f64::from(a.tick), f64::from(a.tick), &|_| a.value);
            stretch(f64::from(a.tick), f64::from(b.tick), &|_| b.value);
        } else {
            stretch(f64::from(a.tick), f64::from(b.tick), &|tick| a.level_at(b, tick));
        }
    }
    stretch(f64::from(last.tick), to, &|_| last.value);
    p.add(Shape::line(drawn, Stroke::new(1.5, if lfo { ink.gamma_multiply(0.4) } else { ink })));
    if lfo {
        p.add(Shape::line(heard, Stroke::new(1.5, ink)));
    }
    for (hit, at) in handles(frame, &auto.points).filter(|(_, at)| span.contains(at.x)) {
        match hit {
            Hit::Point(i) => {
                p.circle_filled(at, 3.5, t::BORDER());
                p.circle_filled(at, 2.5, if selected.contains(&i) { t::ACCENT() } else { ink });
            }
            Hit::Handle(_) => {
                p.circle_filled(at, 2.5, t::BORDER());
                p.circle_stroke(at, 2.5, Stroke::new(1.0, ink.gamma_multiply(0.7)));
            }
        }
    }
}

/// Follows a drag of `hit` to `pos`: a point goes where the pointer is (its tick on the `grid`,
/// between its neighbours), a stretch bends until its handle is level with the pointer.
pub fn drag(app: &mut LoopcraftApp, frame: &Frame, automation: usize, hit: Hit, pos: Pos2, grid: u32, key: &str) {
    let level = frame.level(pos.y);
    match hit {
        Hit::Point(index) => {
            let tick = if grid > 1 { nearest(frame.tick(pos.x), grid) as f32 } else { frame.tick(pos.x) };
            app.exec("automation.point", json!({"automation": automation, "index": index, "tick": tick, "value": level, "drag": key}));
        }
        Hit::Handle(index) => {
            let points = app.session.project.automation.get(automation).map_or(&[][..], |auto| &auto.points);
            let (Some(a), Some(b)) = (points.get(index), points.get(index + 1)) else { return };
            // Between two points at one level there is nothing to be half way up: the handle is a slider then.
            let rise = b.value - a.value;
            let mid = if rise.abs() > 1e-3 { (level - a.value) / rise } else { 0.5 + (pos.y - frame.y(a.value)) / 80.0 };
            app.exec("automation.shape", json!({"automation": automation, "index": index, "tension": AutoPoint::tension_for(mid), "drag": key}));
        }
    }
}

/// The right-click menu of point `index`: the shape of the stretch after it, its level typed in
/// or copied and pasted, and Delete. Its entries are `<menu>.<item>` for agents.
pub fn point_menu(app: &mut LoopcraftApp, ui: &mut Ui, menu: &str, automation: usize, index: usize) {
    let project = app.session.project.clone();
    let Some((auto, point)) = project.automation.get(automation).and_then(|auto| Some((auto, auto.points.get(index)?))) else { return ui.close() };
    let at = json!({"automation": automation, "index": index});
    let with = |key: &str, value: serde_json::Value| {
        let mut params = at.clone();
        params[key] = value;
        params
    };
    let mode = widgets::sub_menu(ui, "Mode", |ui| {
        for mode in CurveMode::ALL {
            let id = json!(mode);
            if widgets::menu_item(app, ui, menu, &format!("mode.{}", id.as_str().unwrap_or_default()), mode.label(), point.mode != mode) {
                app.exec("automation.shape", with("mode", id));
            }
        }
    });
    widgets::submenu(app, ui, &format!("{menu}.mode"), "Mode", &mode);
    if point.mode.stepped() {
        let steps = widgets::sub_menu(ui, "Steps", |ui| {
            for steps in STEPS {
                if widgets::menu_item(app, ui, menu, &format!("steps.{steps}"), &steps.to_string(), point.stairs() != steps) {
                    app.exec("automation.shape", with("steps", json!(steps)));
                }
            }
        });
        widgets::submenu(app, ui, &format!("{menu}.steps"), "Steps", &steps);
    }
    if widgets::menu_item(app, ui, menu, "straighten", "Reset tension", point.bend() != 0.0) {
        app.exec("automation.shape", with("tension", json!(0)));
    }
    ui.separator();
    if widgets::menu_item(app, ui, menu, "typeValue", "Type in value…", true) {
        let shown = loopcraft_engine::autoedit::readout(&project, &auto.target, point.value);
        app.ask("Point value", &shown, "automation.pointValue", at.clone());
    }
    if widgets::menu_item(app, ui, menu, "copyValue", "Copy value", true) {
        app.exec("automation.copyValue", at.clone());
    }
    if widgets::menu_item(app, ui, menu, "pasteValue", "Paste value", app.session.view.automation.value.is_some()) {
        app.exec("automation.pasteValue", at.clone());
    }
    ui.separator();
    if widgets::menu_item(app, ui, menu, "delete", "Delete", true) {
        app.exec("automation.removePoint", at);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reversed_hold_draws_a_vertical_jump_at_the_point() {
        let a = AutoPoint { mode: CurveMode::ReversedHold, ..AutoPoint::at(12, 0.9) };
        let b = AutoPoint::at(24, 0.1);
        let auto = AutomationClip { points: vec![a, b], ..AutomationClip::default() };
        let frame = Frame { origin: 5.0, ppt: 2.0, floor: 100.0, ceiling: 0.0 };
        let mut output = egui::Context::default().run_ui(egui::RawInput::default(), |ui| {
            paint(ui.painter(), &frame, &auto, Rangef::new(0.0, 100.0), 120.0, &[], Color32::WHITE);
        });
        output.textures_delta.clear();
        let from = frame.pos(&a);
        let to = pos2(from.x, frame.y(b.value));
        assert!(output.shapes.iter().any(|s| matches!(&s.shape, Shape::Path(line) if line.points.windows(2).any(|pair| pair == [from, to]))));
    }
}
