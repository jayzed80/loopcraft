//! Automation depth: the shape of a curve between its points, the LFO of a clip, the automation
//! editor's state and its edits (draw, move, scale, flip, simplify, copy and paste), levels read
//! and typed in the target's own units, and recording the moves of a parameter into its curve.
//!
//! The commands that take points take `automation?` (the clip the editor is open on when left
//! out) and `index?` or `indexes?` (the editor's selection, else every point, when left out).
//!
//! **Recording.** With `options.recordAutomation` on, Record armed and the song playing, a command
//! that sets a parameter, including a linked controller move, also writes the level into its
//! automation clip under the playhead (`follow`, which `Session::execute` runs after every
//! command, creates a clip for a parameter without one). `automation.record` is the same write
//! by name. Points are thinned as they
//! are written: none while the level stays within [`EPSILON`] of the last one, and at most one a
//! sixteenth note that stays (in between, one point follows the hand, so the last level is kept).
//! The newest point holds its level until the curve's next point, as the control it was recorded
//! from does. Everything written between two moves of the transport is one pass, and one step to
//! undo, with the moves that were recorded.

use std::sync::Arc;

use loopcraft_project::{
    AutoPoint, ClipSource, CurveMode, LFO_BEAT_RANGE, LFO_HZ_RANGE, LfoShape, MAX_STEPS, MAX_TICK, Project, STEP, Scale, Target, Tick, simplify as thin,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::commands::{
    Command, as_flag, automation_add, cmd, describe, drag_start, fits_track, flag, free_track, index, missing, no_history, num, parse_target, points_of,
    set_f32, text, tick,
};
use crate::{Error, Result, Session, controllers};

pub use loopcraft_project::MAX_POINTS;
/// How far a recorded parameter has to move from the last point written for it to get another.
pub const EPSILON: f32 = 0.004;
/// The most parameters one pass keeps track of.
const MAX_TAKES: usize = 256;

macro_rules! picking {
    ($rest:literal) => {
        concat!("automation? (the editor's clip), index? | indexes? (the editor's selection, else every point)", $rest)
    };
}

pub const COMMANDS: &[Command] = &[
    cmd(
        "automation.shape",
        "Curve shape",
        "",
        "",
        picking!(", tension? (-1–1), mode? (single|hold|smooth|half-sine|stairs|pulse), steps? (1–64, of stairs and pulses): the stretch after each point"),
        shape,
    ),
    cmd(
        "automation.pointValue",
        "Type in value",
        "",
        "",
        picking!(", one of: level (0–1), value (in the units automation.edit's read-out shows), name (the same, typed: \"-6 dB\", \"50% left\", \"on\")"),
        point_value,
    ),
    no_history(cmd("automation.copyValue", "Copy value", "", "", picking!(""), copy_value)),
    cmd("automation.pasteValue", "Paste value", "", "", picking!(""), paste_value),
    cmd("automation.range", "Automation clip range", "", "", "automation?, min?, max? (0–1 after the LFO, min above max inverts the curve)", range),
    cmd(
        "automation.lfo",
        "Automation clip LFO",
        "",
        "",
        "automation?, on?, shape? (sine|triangle|saw|square|random), sync? (timed by the song, else by the clock), beats? (a cycle, synced), hz? (unsynced), depth? (0–1), phase? (0–1), multiply? (scales the curve instead of adding to it)",
        lfo,
    ),
    no_history(cmd(
        "automation.edit",
        "Edit automation clip",
        "",
        "",
        "automation?, open? (false closes the editor), tool? (draw|line|select), snap?, slide? (a dragged point takes the later ones along), select? (point indexes), tolerance? (0–1, what Simplify lets a point be off by)",
        edit,
    )),
    no_history(cmd("automation.props", "Automation clip properties", "", "", "automation?, open? (false closes them)", props)),
    cmd(
        "automation.draw",
        "Draw automation",
        "",
        "",
        "automation?, points ([[tick, value 0–1], …]: they take the place of the points between the first and the last of them), from?, to? (ticks: a wider stretch to replace)",
        draw,
    ),
    cmd("automation.movePoints", "Move automation points", "", "", picking!(", dtick?, dvalue? (the points move as one and stop at the edges)"), move_points),
    cmd(
        "automation.scale",
        "Scale levels",
        "",
        "",
        picking!(", levels? (factor, negative turns them over), center? (0–1, the level that stays; 0.5), time? (factor, from the first point)"),
        scale,
    ),
    cmd("automation.flip", "Flip automation", "", "", picking!(", axis? (vertical|horizontal; vertical)"), flip),
    cmd("automation.simplify", "Simplify", "", "", picking!(", tolerance? (0–1; the editor's)"), simplify),
    cmd("automation.removePoints", "Delete automation points", "", "", "automation?, index? | indexes? (the editor's selection)", remove_points),
    no_history(cmd("automation.copyPoints", "Copy automation points", "", "", picking!(""), copy_points)),
    cmd(
        "automation.pastePoints",
        "Paste automation points",
        "",
        "",
        "automation?, tick? (where the first lands; after the curve's end when omitted)",
        paste_points,
    ),
    cmd(
        "automation.record",
        "Record automation",
        "",
        "",
        "target (as automation.add takes it), level? (0–1; where the parameter stands when omitted), tick? (song position; the playhead of the playing song when omitted)",
        record,
    ),
];

/// What the pointer does in the automation editor.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Tool {
    /// Click adds a point, a drag on empty space writes points along its path.
    #[default]
    Draw,
    /// A drag lays a straight line in place of what was under it.
    Line,
    /// A drag on empty space selects points; a drag on a selected point moves them all.
    Select,
}

impl Tool {
    /// Each tool with the name `automation.edit` takes, its caption and its hint.
    pub const ALL: [(Tool, &str, &str, &str); 3] = [
        (Tool::Draw, "draw", "Draw", "Draw: click to add a point, drag one to move it, drag on empty space to write points along the way"),
        (Tool::Line, "line", "Line", "Line: drag to lay a straight line in place of what was under it"),
        (Tool::Select, "select", "Select", "Select: drag a box around points, drag a selected point to move them all, click empty space to let them go"),
    ];
}

/// The automation editor and the clip properties: `view.automation` in `inspect`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct State {
    /// The automation clip the editor is open on.
    pub clip: Option<usize>,
    /// The automation clip whose range and LFO are shown.
    pub props: Option<usize>,
    pub tool: Tool,
    /// Points land on the grid.
    pub snap: bool,
    /// A dragged point takes the points after it along, keeping their spacing.
    pub slide: bool,
    /// The selected points of `clip`.
    pub selected: Vec<usize>,
    /// What Simplify lets a point be off by.
    pub tolerance: f32,
    /// The level copied from a point, and the points copied in the editor (from tick 0).
    pub value: Option<f32>,
    pub copied: Vec<AutoPoint>,
}

impl Default for State {
    fn default() -> Self {
        State { clip: None, props: None, tool: Tool::Draw, snap: true, slide: false, selected: Vec::new(), tolerance: 0.02, value: None, copied: Vec::new() }
    }
}

/// A pass of automation recording: what was written since the transport last moved.
#[derive(Default)]
pub(crate) struct Take {
    pass: u64,
    /// Where the song was at the last write: a write before it belongs to the next pass (the song looped).
    at: f64,
    /// Per parameter: the curve and its range, the last point that stays, and the last drawn level.
    last: Vec<(Target, (usize, Scale), Tick, f32)>,
    /// The command that is running is part of the pass.
    wrote: bool,
}

impl Take {
    pub(crate) fn end(&mut self) {
        self.pass = self.pass.wrapping_add(1);
        self.at = 0.0;
        self.last.clear();
    }
}

// ---- what a command addresses ----

fn index_list(p: &Value, key: &str) -> Result<Option<Vec<usize>>> {
    let Some(list) = p.get(key).filter(|v| !v.is_null()) else { return Ok(None) };
    let indexes = list.as_array().and_then(|list| list.iter().map(crate::commands::whole).collect::<Option<Vec<_>>>());
    indexes.map(Some).ok_or_else(|| Error::BadParam(format!("'{key}' must be a list of point indexes")))
}

/// A parameter that is one of an enum's names.
fn named<T: serde::de::DeserializeOwned>(p: &Value, key: &str) -> Result<Option<T>> {
    let Some(value) = p.get(key).filter(|v| !v.is_null()) else { return Ok(None) };
    serde_json::from_value(value.clone()).map(Some).map_err(|e| Error::BadParam(format!("'{key}': {e}")))
}

/// The automation clip a command names; the one the editor is open on when it names none.
fn clip_index(s: &Session, p: &Value) -> Result<usize> {
    let open = || s.view.automation.clip.ok_or_else(|| Error::BadParam("'automation' is required while the automation editor is closed".into()));
    let i = if p.get("automation").is_some_and(|v| !v.is_null()) { index(p, "automation", 0)? } else { open()? };
    if i < s.project.automation.len() { Ok(i) } else { Err(missing("automation clip", i)) }
}

/// The clip and the points of it a command works on, sorted. `named` is whether the command or
/// the editor's selection picked them, rather than every point being taken for want of either.
fn picked(s: &Session, p: &Value) -> Result<(usize, Vec<usize>, bool)> {
    let clip = clip_index(s, p)?;
    let len = s.project.automation.get(clip).map_or(0, |a| a.points.len());
    let asked = match index_list(p, "indexes")? {
        Some(list) => Some(list),
        None if p.get("index").is_some_and(|v| !v.is_null()) => Some(vec![index(p, "index", 0)?]),
        None => None,
    };
    if let Some(gone) = asked.iter().flatten().find(|i| **i >= len) {
        return Err(missing("point", *gone));
    }
    // An undo may have left the selection naming points that are gone.
    let state = &s.view.automation;
    let selected = || Some(state.selected.iter().copied().filter(|i| *i < len).collect::<Vec<_>>()).filter(|sel| state.clip == Some(clip) && !sel.is_empty());
    let (mut points, named) = match asked.or_else(selected) {
        Some(points) => (points, true),
        None => ((0..len).collect(), false),
    };
    points.sort_unstable();
    points.dedup();
    Ok((clip, points, named))
}

fn points_mut(s: &mut Session, clip: usize) -> Result<&mut Vec<AutoPoint>> {
    s.edit().automation.get_mut(clip).map(|a| &mut a.points).ok_or_else(|| missing("automation clip", clip))
}

/// The editor's selection after an edit of `clip` that moved its points about.
fn select(s: &mut Session, clip: usize, points: Vec<usize>) {
    if s.view.automation.clip == Some(clip) {
        s.view.automation.selected = points;
    }
}

/// Changes the `picked` points where they are.
fn each(points: &mut [AutoPoint], picked: &[usize], mut change: impl FnMut(&mut AutoPoint)) {
    for i in picked {
        if let Some(pt) = points.get_mut(*i) {
            change(pt);
        }
    }
}

/// Changes the `picked` points with `change`, puts the curve back in order and answers where the
/// picked points are now. Points that share a tick keep the order they had.
fn rearrange(points: &mut Vec<AutoPoint>, picked: &[usize], mut change: impl FnMut(&mut AutoPoint)) -> Vec<usize> {
    let mut tagged: Vec<(bool, AutoPoint)> = points.iter().enumerate().map(|(i, pt)| (picked.binary_search(&i).is_ok(), *pt)).collect();
    tagged.iter_mut().filter(|(picked, _)| *picked).for_each(|(_, pt)| change(pt));
    tagged.sort_by_key(|(_, pt)| pt.tick);
    *points = tagged.iter().map(|(_, pt)| *pt).collect();
    tagged.iter().enumerate().filter(|(_, (picked, _))| *picked).map(|(i, _)| i).collect()
}

/// Puts `new` (sorted) in place of the points from tick `from` through `to`, and answers where
/// its first point went.
fn splice(points: &mut Vec<AutoPoint>, from: Tick, to: Tick, new: Vec<AutoPoint>) -> Result<usize> {
    let lo = points.partition_point(|pt| pt.tick < from);
    let hi = points.partition_point(|pt| pt.tick <= to).max(lo);
    if points.len() - (hi - lo) + new.len() > MAX_POINTS {
        return Err(Error::BadParam(format!("an automation clip holds at most {MAX_POINTS} points")));
    }
    points.splice(lo..hi, new);
    Ok(lo)
}

// ---- levels in the target's own units ----

/// How a target's number is shown and typed.
enum Shown {
    Percent,
    Pan,
    Decibels,
    Switch,
    Choice(&'static [&'static str]),
    Plain(&'static str),
}

fn shown(project: &Project, target: &Target) -> Shown {
    let of = |kind: Option<loopcraft_project::PluginKind>, param: usize| {
        let choices = kind.and_then(|kind| kind.params().get(param)).map_or(&[][..], |d| d.choices);
        if choices.is_empty() { Shown::Plain("") } else { Shown::Choice(choices) }
    };
    match *target {
        Target::ChannelVolume { .. }
        | Target::EffectMix { .. }
        | Target::SendLevel { .. }
        | Target::ChannelPluginParam { .. }
        | Target::EffectPluginParam { .. } => Shown::Percent,
        Target::ChannelPan { .. } | Target::InsertPan { .. } => Shown::Pan,
        Target::InsertVolume { .. } => Shown::Decibels,
        Target::EffectEnabled { .. } => Shown::Switch,
        Target::ChannelPitch { .. } => Shown::Plain(" st"),
        Target::Tempo => Shown::Plain(" BPM"),
        Target::ChannelSetting { .. } => Shown::Plain(""),
        Target::ChannelParam { channel, param } => of(project.channels.iter().find(|c| c.id == channel).map(|c| c.plugin.kind), param),
        Target::EffectParam { insert, slot, param } => of(project.mixer.get(insert).and_then(|i| i.effects.get(slot)).map(|fx| fx.plugin.kind), param),
    }
}

/// What a curve level (0–1) of `target` stands for, as the target's own control would show it.
pub fn readout(project: &Project, target: &Target, level: f32) -> String {
    let Some(units) = project.automation_scale(target).map(|scale| scale.units(level)) else { return "(gone)".into() };
    match shown(project, target) {
        Shown::Percent => format!("{:.0}%", units * 100.0),
        Shown::Pan if units.abs() < 0.005 => "Centre".into(),
        Shown::Pan => format!("{:.0}% {}", units.abs() * 100.0, if units < 0.0 { "left" } else { "right" }),
        Shown::Decibels if units <= 1e-5 => "-inf dB".into(),
        Shown::Decibels => format!("{:+.1} dB", 20.0 * units.log10()),
        Shown::Switch => if units >= 0.5 { "On" } else { "Off" }.into(),
        Shown::Choice(choices) => choices.get(units.round() as usize).copied().unwrap_or("?").into(),
        Shown::Plain(unit) => format!("{units:.2}{unit}"),
    }
}

/// The curve level that `value`, a number as [`readout`] shows it, stands for.
pub fn level_of(project: &Project, target: &Target, value: f32) -> Result<f32> {
    let scale = project.automation_scale(target).ok_or_else(|| Error::NotFound("what the automation clip drives is gone".into()))?;
    Ok(scale.level(match shown(project, target) {
        Shown::Percent | Shown::Pan => value / 100.0,
        Shown::Decibels => 10f32.powf(value / 20.0),
        Shown::Switch | Shown::Choice(_) | Shown::Plain(_) => value,
    }))
}

/// The number in a typed level: `-6 dB`, `50% left`, `on`, `centre`, `-inf`.
fn typed(text: &str) -> Option<f32> {
    let text = text.trim().to_ascii_lowercase();
    match text.as_str() {
        "on" => return Some(1.0),
        "off" | "centre" | "center" => return Some(0.0),
        _ if text.starts_with("-inf") => return Some(f32::NEG_INFINITY),
        _ => {}
    }
    let digits = text.find(|c: char| !(c.is_ascii_digit() || matches!(c, '.' | '-' | '+'))).unwrap_or(text.len());
    let number: f32 = text.get(..digits)?.parse().ok().filter(|n: &f32| n.is_finite())?;
    Some(if text.ends_with("left") || text.ends_with(" l") { -number.abs() } else { number })
}

/// The curve level that `text`, typed as [`readout`] shows it, stands for: a choice by its name
/// (or its number), anything else by its [`typed`] number.
fn typed_level(project: &Project, target: &Target, text: &str) -> Result<f32> {
    if let Shown::Choice(choices) = shown(project, target)
        && let Some(index) = choices.iter().position(|name| name.eq_ignore_ascii_case(text.trim()))
        && let Some(scale) = project.automation_scale(target)
    {
        let value = index as f32;
        if !(scale.min..=scale.max).contains(&value) {
            return Err(Error::BadParam(format!("'{text}' is outside the target's automation range")));
        }
        return Ok(scale.level(value));
    }
    level_of(project, target, typed(text).ok_or_else(|| Error::BadParam(format!("'{text}' is not a number")))?)
}

// ---- commands ----

fn shape(s: &mut Session, p: &Value) -> Result<Value> {
    let (clip, picked, _) = picked(s, p)?;
    let (tension, mode, steps) = (num(p, "tension"), named::<CurveMode>(p, "mode")?, num(p, "steps"));
    each(points_mut(s, clip)?, &picked, |pt| {
        pt.tension = tension.map_or(pt.tension, |tension| (tension as f32).clamp(-1.0, 1.0));
        pt.mode = mode.unwrap_or(pt.mode);
        pt.steps = steps.map_or(pt.steps, |steps| steps.clamp(1.0, f64::from(MAX_STEPS)) as u8);
    });
    Ok(json!({"points": picked.len()}))
}

fn set_levels(s: &mut Session, clip: usize, picked: &[usize], level: f32) -> Result<Value> {
    each(points_mut(s, clip)?, picked, |pt| pt.value = level.clamp(0.0, 1.0));
    Ok(json!({"level": level.clamp(0.0, 1.0), "points": picked.len()}))
}

fn point_value(s: &mut Session, p: &Value) -> Result<Value> {
    let (clip, picked, _) = picked(s, p)?;
    let target = &s.project.automation.get(clip).ok_or_else(|| missing("automation clip", clip))?.target;
    let level = match (num(p, "level"), num(p, "value"), text(p, "name")) {
        (Some(level), ..) => level as f32,
        (_, Some(value), _) => level_of(&s.project, target, value as f32)?,
        (_, _, Some(text)) => typed_level(&s.project, target, text)?,
        _ => return Err(Error::BadParam("one of 'level' (0–1), 'value' (in the target's units) or 'name' (the same, typed) is required".into())),
    };
    set_levels(s, clip, &picked, level)
}

fn copy_value(s: &mut Session, p: &Value) -> Result<Value> {
    let (clip, picked, _) = picked(s, p)?;
    let level = picked.first().and_then(|i| s.project.automation.get(clip)?.points.get(*i)).map(|pt| pt.value);
    s.view.automation.value = Some(level.ok_or_else(|| Error::NotFound("the automation clip has no points".into()))?);
    Ok(json!({"level": level}))
}

fn paste_value(s: &mut Session, p: &Value) -> Result<Value> {
    let (clip, picked, _) = picked(s, p)?;
    let level = s.view.automation.value.ok_or_else(|| Error::BadParam("no value has been copied (automation.copyValue)".into()))?;
    set_levels(s, clip, &picked, level)
}

fn range(s: &mut Session, p: &Value) -> Result<Value> {
    let clip = clip_index(s, p)?;
    let auto = s.edit().automation.get_mut(clip).ok_or_else(|| missing("automation clip", clip))?;
    for (key, endpoint) in [("min", &mut auto.min), ("max", &mut auto.max)] {
        if p.get(key).is_some() {
            *endpoint = crate::commands::need(p, key)?.clamp(0.0, 1.0) as f32;
        }
    }
    Ok(json!({"min": auto.min, "max": auto.max}))
}

fn lfo(s: &mut Session, p: &Value) -> Result<Value> {
    let (clip, wave) = (clip_index(s, p)?, named::<LfoShape>(p, "shape")?);
    let lfo = &mut s.edit().automation.get_mut(clip).ok_or_else(|| missing("automation clip", clip))?.lfo;
    for (key, switch) in [("on", &mut lfo.on), ("sync", &mut lfo.sync), ("multiply", &mut lfo.multiply)] {
        *switch = flag(p, key)?.unwrap_or(*switch);
    }
    lfo.shape = wave.unwrap_or(lfo.shape);
    set_f32(p, "beats", &mut lfo.beats, LFO_BEAT_RANGE.0, LFO_BEAT_RANGE.1);
    set_f32(p, "hz", &mut lfo.hz, LFO_HZ_RANGE.0, LFO_HZ_RANGE.1);
    set_f32(p, "depth", &mut lfo.depth, 0.0, 1.0);
    set_f32(p, "phase", &mut lfo.phase, 0.0, 1.0);
    Ok(json!(lfo))
}

pub(crate) fn edit(s: &mut Session, p: &Value) -> Result<Value> {
    let (snap, slide) = (flag(p, "snap")?, flag(p, "slide")?);
    if flag(p, "open")? == Some(false) {
        (s.view.automation.clip, s.view.automation.selected) = (None, Vec::new());
        return Ok(json!({"open": false}));
    }
    let (clip, tool, selected) = (clip_index(s, p)?, named::<Tool>(p, "tool")?, index_list(p, "select")?);
    let len = s.project.automation.get(clip).map_or(0, |a| a.points.len());
    if let Some(gone) = selected.iter().flatten().find(|i| **i >= len) {
        return Err(missing("point", *gone));
    }
    let state = &mut s.view.automation;
    if state.clip != Some(clip) {
        state.selected.clear();
    }
    state.clip = Some(clip);
    state.tool = tool.unwrap_or(state.tool);
    state.snap = snap.unwrap_or(state.snap);
    state.slide = slide.unwrap_or(state.slide);
    set_f32(p, "tolerance", &mut state.tolerance, 0.0, 1.0);
    if let Some(mut selected) = selected {
        selected.sort_unstable();
        selected.dedup();
        state.selected = selected;
    }
    Ok(json!({"open": true, "automation": clip}))
}

fn props(s: &mut Session, p: &Value) -> Result<Value> {
    s.view.automation.props = if flag(p, "open")? == Some(false) { None } else { Some(clip_index(s, p).or_else(|e| s.view.automation.props.ok_or(e))?) };
    Ok(json!({"open": s.view.automation.props.is_some(), "automation": s.view.automation.props}))
}

fn draw(s: &mut Session, p: &Value) -> Result<Value> {
    let (clip, new) = (clip_index(s, p)?, points_of(p)?);
    let (Some(first), Some(last)) = (new.first().map(|pt| pt.tick), new.last().map(|pt| pt.tick)) else {
        return Err(Error::BadParam("'points' is empty".into()));
    };
    let (from, to, count) = (tick(p, "from").map_or(first, |from| from.min(first)), tick(p, "to").map_or(last, |to| to.max(last)), new.len());
    let at = splice(points_mut(s, clip)?, from, to, new)?;
    select(s, clip, Vec::new());
    Ok(json!({"index": at, "points": count}))
}

fn move_points(s: &mut Session, p: &Value) -> Result<Value> {
    let (clip, picked, _) = picked(s, p)?;
    let (dtick, dvalue) = (num(p, "dtick").unwrap_or(0.0), num(p, "dvalue").unwrap_or(0.0) as f32);
    let points = points_mut(s, clip)?;
    // The points move as one: no further than its first to the start, or any of them to the floor or the ceiling.
    let moved = || picked.iter().filter_map(|i| points.get(*i));
    let (first, last) = (moved().map(|pt| pt.tick).min().unwrap_or(0), moved().map(|pt| pt.tick).max().unwrap_or(0));
    let (low, high) = moved().fold((1.0f32, 0.0f32), |(low, high), pt| (low.min(pt.value), high.max(pt.value)));
    let dtick = dtick.round().min(f64::from(MAX_TICK.saturating_sub(last))).max(-f64::from(first)) as i64;
    let dvalue = dvalue.min(1.0 - high).max(-low);
    let now = rearrange(points, &picked, |pt| {
        pt.tick = u32::try_from(i64::from(pt.tick) + dtick).unwrap_or(0);
        pt.value = (pt.value + dvalue).clamp(0.0, 1.0);
    });
    select(s, clip, now.clone());
    Ok(json!({"indexes": now}))
}

fn scale(s: &mut Session, p: &Value) -> Result<Value> {
    let (clip, picked, _) = picked(s, p)?;
    let factor = |key: &str, min: f64, max: f64| num(p, key).unwrap_or(1.0).clamp(min, max);
    let (levels, time, center) = (factor("levels", -16.0, 16.0) as f32, factor("time", 0.0, 64.0), num(p, "center").unwrap_or(0.5).clamp(0.0, 1.0) as f32);
    let points = points_mut(s, clip)?;
    let origin = picked.first().and_then(|i| points.get(*i)).map_or(0, |pt| pt.tick);
    let now = rearrange(points, &picked, |pt| {
        pt.value = (center + (pt.value - center) * levels).clamp(0.0, 1.0);
        pt.tick = origin.saturating_add((f64::from(pt.tick.saturating_sub(origin)) * time).round().min(f64::from(MAX_TICK)) as u32).min(MAX_TICK);
    });
    select(s, clip, now.clone());
    Ok(json!({"indexes": now}))
}

fn flip(s: &mut Session, p: &Value) -> Result<Value> {
    let (clip, picked, _) = picked(s, p)?;
    let points = points_mut(s, clip)?;
    match text(p, "axis").unwrap_or("vertical") {
        "vertical" => each(points, &picked, |pt| pt.value = 1.0 - pt.value.clamp(0.0, 1.0)),
        "horizontal" => {
            // The stretch from the first picked point to the last is turned around, with every point in it.
            let span = picked.first().zip(picked.last()).and_then(|(lo, hi)| points.get_mut(*lo..=*hi)).unwrap_or(&mut []);
            let old = span.to_vec();
            let (start, end) = (old.first().map_or(0, |pt| pt.tick), old.last().map_or(0, |pt| pt.tick));
            for (i, (pt, from)) in span.iter_mut().zip(old.iter().rev()).enumerate() {
                // A point shapes the stretch after it: turned around, that is the stretch that ended at it,
                // bent the other way. The last point's stretch leaves the span and stays as it was.
                let shape = old
                    .len()
                    .checked_sub(i + 2)
                    .and_then(|before| old.get(before))
                    .map_or_else(|| *old.last().unwrap_or(from), |shape| AutoPoint { mode: shape.mode.mirrored(), tension: -shape.tension, ..*shape });
                *pt = AutoPoint { tick: start.saturating_add(end.saturating_sub(from.tick)).min(MAX_TICK), value: from.value, exact: from.exact, ..shape };
            }
            for jump in span.chunk_by_mut(|a, b| a.tick == b.tick) {
                if let [first, rest @ .., last] = jump {
                    // The former last point is now first. A second flip restores the default ownership.
                    first.exact |= !last.exact && !rest.iter().any(|pt| pt.exact);
                    last.exact = false;
                }
            }
        }
        other => return Err(Error::BadParam(format!("'axis' is vertical or horizontal, not '{other}'"))),
    }
    Ok(json!({"points": picked.len()}))
}

fn simplify(s: &mut Session, p: &Value) -> Result<Value> {
    let (clip, picked, _) = picked(s, p)?;
    let tolerance = num(p, "tolerance").map_or(s.view.automation.tolerance, |t| t as f32).clamp(0.0, 1.0);
    let points = points_mut(s, clip)?;
    let (Some(lo), Some(hi)) = (picked.first().copied(), picked.last().copied()) else { return Ok(json!({"removed": 0, "points": 0})) };
    let (keep, before) = (thin(points.get(lo..=hi).unwrap_or(&[]), tolerance), points.len());
    let mut at = 0..;
    points.retain(|_| at.next().is_none_or(|i| i < lo || keep.get(i - lo) != Some(&false)));
    let left = points.len();
    select(s, clip, Vec::new());
    Ok(json!({"removed": before - left, "points": left}))
}

fn remove_points(s: &mut Session, p: &Value) -> Result<Value> {
    let (clip, picked, named) = picked(s, p)?;
    if !named {
        return Err(Error::BadParam("no points are selected: name them with 'index' or 'indexes'".into()));
    }
    let mut at = 0..;
    points_mut(s, clip)?.retain(|_| at.next().is_none_or(|i| picked.binary_search(&i).is_err()));
    select(s, clip, Vec::new());
    Ok(json!({"removed": picked.len()}))
}

fn copy_points(s: &mut Session, p: &Value) -> Result<Value> {
    let (clip, picked, _) = picked(s, p)?;
    let points = s.project.automation.get(clip).map_or(&[][..], |a| &a.points);
    let origin = picked.first().and_then(|i| points.get(*i)).map_or(0, |pt| pt.tick);
    let copied: Vec<AutoPoint> = picked.iter().filter_map(|i| points.get(*i)).map(|pt| AutoPoint { tick: pt.tick.saturating_sub(origin), ..*pt }).collect();
    s.view.automation.copied = copied;
    Ok(json!({"copied": s.view.automation.copied.len()}))
}

fn paste_points(s: &mut Session, p: &Value) -> Result<Value> {
    let clip = clip_index(s, p)?;
    let copied = s.view.automation.copied.clone();
    let Some(span) = copied.last().map(|pt| pt.tick) else { return Err(Error::BadParam("no points have been copied (automation.copyPoints)".into())) };
    let at =
        tick(p, "tick").unwrap_or_else(|| s.project.automation.get(clip).map_or(0, |a| a.end().saturating_add(if a.points.is_empty() { 0 } else { STEP })));
    let new: Vec<AutoPoint> = copied.iter().map(|pt| AutoPoint { tick: at.saturating_add(pt.tick).min(MAX_TICK), ..*pt }).collect();
    let first = splice(points_mut(s, clip)?, at, at.saturating_add(span), new)?;
    let now: Vec<usize> = (first..first + copied.len()).collect();
    select(s, clip, now.clone());
    Ok(json!({"indexes": now}))
}

// ---- recording ----

/// The playhead of the playing song.
fn playhead(s: &Session) -> Option<f64> {
    s.with_renderer(|r| r.playing.then(|| r.pos_ticks())).filter(|_| s.song_mode)
}

/// The automation clip of `target` that plays at song position `song`, and the tick in it.
fn placed(s: &Session, target: &Target, song: f64) -> Option<(usize, Tick)> {
    // An empty placement has no playback value yet. It can still receive
    // the first recorded point if no audible curve controls the parameter.
    let placed = loopcraft_audio::automation_clip_at(&s.project, song, target).map(|(clip, _)| clip).or_else(|| {
        s.project.clips.iter().rev().find(|clip| {
            !clip.muted && f64::from(clip.start) <= song && song < f64::from(clip.end()) && s.project.track_audible(clip.track)
                && matches!(clip.source, ClipSource::Automation { index } if s.project.automation.get(index).is_some_and(|a| a.target == *target && a.points.is_empty()))
        })
    })?;
    let ClipSource::Automation { index } = placed.source else { return None };
    Some((index, (song - f64::from(placed.start) + f64::from(placed.offset)).min(f64::from(MAX_TICK)) as Tick))
}

/// Writes `level` of `target` into the target's automation clip at song position `song`, thinned
/// (see the module notes). A target without a clip is given one, lying where the parameter stood
/// (`before`, else `level`). Answers whether a point was written: not while the level has not
/// changed enough, and not where none of the target's clips plays.
fn write(s: &mut Session, target: &Target, level: f32, before: Option<f32>, song: f64) -> Result<bool> {
    let level = level.clamp(0.0, 1.0);
    if !s.project.automation.iter().any(|a| a.target == *target) {
        // A new curve goes on a track that plays (on a muted one it could not take the move) and takes it.
        let (track, curves) = (free_track(&s.project), s.project.automation.len());
        if !s.project.track_audible(track) || fits_track(&s.project, track, &ClipSource::Automation { index: curves }).is_err() {
            return Ok(false);
        }
        let flat = before.unwrap_or(level).clamp(0.0, 1.0);
        // (Flat, and as long as `automation.add` makes a new clip.) A curve it could not place is not kept.
        if let Err(error) = automation_add(s, &json!({"target": target, "place": true})) {
            s.edit().automation.truncate(curves);
            return Err(error);
        }
        if let Some(points) = s.edit().automation.last_mut().map(|clip| &mut clip.points) {
            points.iter_mut().for_each(|point| point.value = flat);
        }
    }
    let Some((clip, at)) = placed(s, target, song) else { return Ok(false) };
    let curve = s.project.automation.get(clip).ok_or_else(|| missing("automation clip", clip))?;
    let range = curve.output_range();
    let drawn = range.level(level);
    let take = &mut s.live.automation;
    if song < take.at {
        take.end();
    }
    take.at = song;
    let known = take.last.iter().position(|(of, ..)| of == target);
    // A different curve or range cannot anchor or suppress this write.
    let last =
        known.and_then(|i| take.last.get(i)).filter(|(_, key, stays, _)| *key == (clip, range) && *stays <= at).map(|(_, _, stays, level)| (*stays, *level));
    if last.is_some_and(|(_, was)| (was - drawn).abs() <= EPSILON) {
        return Ok(false);
    }
    let held = curve.curve_at(f64::from(at)).unwrap_or(drawn);
    let points = points_mut(s, clip)?;
    // The newest point holds its level, as the control does, until the curve's next point.
    let newest = AutoPoint { mode: CurveMode::Hold, ..AutoPoint::at(at, drawn) };
    let stays = match last {
        // A straight line from the last point that stays to here, over what the curve held between
        // them and over the point that followed the hand since.
        Some((stays, _)) => {
            let first = splice(points, stays.saturating_add(1).min(at), at, vec![newest])?;
            points[..first].iter_mut().rev().take_while(|pt| pt.tick == stays).for_each(|pt| pt.mode = CurveMode::Single);
            if at - stays >= STEP { at } else { stays }
        }
        // The first of a pass: the curve keeps what it held right up to the move.
        None => {
            let hold = at.checked_sub(1).map(|just_before| AutoPoint::at(just_before, held));
            splice(points, at.saturating_sub(1), at, hold.into_iter().chain([newest]).collect())?;
            at
        }
    };
    let take = &mut s.live.automation;
    if let Some(entry) = known.and_then(|i| take.last.get_mut(i)) {
        (entry.1, entry.2, entry.3) = ((clip, range), stays, drawn);
    } else if take.last.len() < MAX_TAKES {
        take.last.push((target.clone(), (clip, range), stays, drawn));
    }
    take.wrote = true;
    Ok(true)
}

fn record(s: &mut Session, p: &Value) -> Result<Value> {
    let target = parse_target(p)?;
    describe(s, &target)?;
    let standing = || s.project.automation_level(&target).ok_or_else(|| Error::NotFound("the parameter is gone".into()));
    let level = num(p, "level").map_or_else(standing, |level| Ok(level as f32))?;
    let Some(song) = num(p, "tick").filter(|tick| tick.is_finite() && *tick >= 0.0).or_else(|| playhead(s)) else {
        return Ok(json!({"recorded": false}));
    };
    Ok(json!({"recorded": write(s, &target, level, standing().ok(), song)?}))
}

/// Follow point edits once, after the command succeeds. Recording and whole-curve
/// replacement write into an existing span rather than setting its length.
fn resize_placements(s: &mut Session, id: &str, p: &Value, before: &Arc<Project>) {
    let Some(edit) = id.strip_prefix("automation.") else { return };
    let keep_length = match edit {
        "point" if p.get("cancel").and_then(as_flag) != Some(true) => {
            !p["index"].is_null() && !p.get("slide").and_then(as_flag).unwrap_or(s.view.automation.slide)
        }
        "draw" | "movePoints" | "pastePoints" | "scale" | "shape" | "flip" | "simplify" | "pointValue" | "pasteValue" | "removePoints" | "removePoint" => false,
        _ => return,
    };
    let Some(index) = num(p, "automation").map(|i| i as usize).or(s.view.automation.clip) else { return };
    let span = |project: &Project| project.automation.get(index).map(|curve| (curve.end(), curve.playback_end()));
    let Some((end, length)) = span(&s.project) else { return };
    if span(before) == Some((end, length)) {
        return;
    }

    // Always compare with the first frame, including when a drag returns to its start.
    let start = drag_start(s, id, p).unwrap_or(before).clone();
    let Some((old_end, old_length)) = span(&start) else { return };
    let restore = if end == old_end { length == old_length } else { keep_length };
    let source = ClipSource::Automation { index };
    let playlists = std::iter::once((&start.markers, &start.clips)).chain(start.arrangements.iter().map(|a| (&a.markers, &a.clips)));
    for ((markers, original), clips) in playlists.zip(s.edit().clip_lists()) {
        let bars = start.bars_for(markers);
        for (was, clip) in original.iter().zip(clips) {
            if clip.source != source || clip.offset != 0 || clip.audio.automation_trimmed != Some(false) {
                continue;
            }
            if restore {
                clip.len = was.len;
                clip.audio.automation_tail = was.audio.automation_tail;
                continue;
            }
            // A vertical edit can jump inside time retained by a non-sliding move.
            let bar = bars.at(clip.start).len;
            let added = if end == old_end { was.audio.automation_tail.map_or(was.len, |(_, at)| at).max(end) } else { end };
            clip.len = length.max(bar);
            clip.audio.automation_tail = (length > added.max(bar)).then_some((end, added));
        }
    }
}

/// Runs after every command, with the project as it was `before`. A parameter that the command
/// set is recorded into its curve when automation is being recorded; the editor and the clip
/// properties follow their clips when clips were added or removed; a move of the transport ends
/// the pass. Answers the undo key of the pass when the command wrote to a curve: everything a
/// pass writes, with the moves that were recorded, is one step.
pub(crate) fn follow(s: &mut Session, id: &str, p: &Value, before: &Arc<Project>) -> Option<String> {
    resize_placements(s, id, p, before);
    let clocked = id == "controller.clock" && p["message"] != "tempo";
    if clocked || matches!(id, "transport.play" | "transport.stop" | "transport.toggle" | "transport.seek") {
        s.live.automation.end();
    }
    if before.automation.len() != s.project.automation.len() {
        let (project, state) = (&s.project, &mut s.view.automation);
        for shown in [&mut state.clip, &mut state.props] {
            // (A clip the project did not have before is one the command made and opened itself.)
            *shown = shown.and_then(|i| match before.automation.get(i) {
                Some(clip) => project.automation.iter().position(|now| now == clip),
                None => Some(i).filter(|i| *i < project.automation.len()),
            });
        }
    }
    if id != "automation.record"
        && s.record.record_automation
        && s.live.armed
        && let Some(song) = playhead(s)
    {
        // Mixer tracks set alike (`mixer.set` with `inserts`) each write their own curve.
        let grouped = p.get("inserts").and_then(Value::as_array).filter(|_| id == "mixer.set").into_iter().flatten();
        let with = |insert: &Value| {
            let mut q = p.clone();
            q["insert"] = insert.clone();
            q
        };
        let mut targets: Vec<Target> = Vec::new();
        for q in std::iter::once(p.clone()).chain(grouped.map(with)) {
            if let Some(target) = controllers::moved(s, id, &q).filter(|t| !targets.contains(t)) {
                targets.push(target);
            }
        }
        for target in targets {
            let Some(level) = s.project.automation_level(&target) else { continue };
            // A curve that cannot be written (it is full of points) never takes the move back with it, and a
            // move too small for a point of its own still belongs to the pass; one where none of the
            // target's clips plays only moves the parameter.
            let clips = s.project.automation.len();
            let Ok(wrote) = write(s, &target, level, before.automation_level(&target), song) else { continue };
            if wrote || clips != s.project.automation.len() || placed(s, &target, song).is_some() {
                s.live.automation.wrote = true;
            }
        }
    }
    let take = &mut s.live.automation;
    std::mem::take(&mut take.wrote).then(|| format!("automation.record:{}", take.pass))
}

/// Another project: the editor and the properties were the old one's, and so was the pass.
pub(crate) fn forget(s: &mut Session) {
    let state = &mut s.view.automation;
    (state.clip, state.props) = (None, None);
    state.selected.clear();
    s.live.automation.end();
}

/// Older projects stored only the length. Resolve it before any edits can change the source curve.
pub(crate) fn restore_placement_modes(project: &mut Project) {
    let bars: Vec<_> = std::iter::once(project.bars()).chain(project.arrangements.iter().map(|a| project.bars_for(&a.markers))).collect();
    let playlists = std::iter::once(&mut project.clips).chain(project.arrangements.iter_mut().map(|a| &mut a.clips));
    for (clips, bars) in playlists.zip(bars) {
        for clip in clips {
            if let ClipSource::Automation { index } = clip.source
                && clip.audio.automation_trimmed.is_none()
                && let Some(curve) = project.automation.get(index)
            {
                clip.audio.automation_trimmed = Some(clip.offset != 0 || clip.len != curve.end().max(bars.at(clip.start).len));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use loopcraft_project::{AutomationClip, ChannelSettings, Lfo, PluginKind, drum};

    use super::*;

    fn run(s: &mut Session, id: &str, p: Value) -> Value {
        s.execute(id, &p).unwrap_or_else(|e| panic!("{id} {p}: {e}"))
    }

    /// A session with one automation clip of `target` holding `points`.
    fn curve(target: Value, points: Value) -> Session {
        let mut s = Session::default();
        run(&mut s, "automation.add", json!({"target": target, "points": points}));
        s
    }

    fn points(s: &Session) -> Vec<(u32, f32)> {
        s.project.automation[0].points.iter().map(|pt| (pt.tick, pt.value)).collect()
    }

    fn close(a: f32, b: f32) -> bool {
        (a - b).abs() < 1e-4
    }

    #[test]
    fn points_take_shapes_levels_in_the_targets_units_and_copied_values() {
        let mut s = curve(json!({"type": "insert-volume", "insert": 1}), json!([[0, 0.0], [96, 1.0], [192, 0.5]]));
        // No editor is open: the clip has to be named.
        assert!(s.execute("automation.shape", &json!({"index": 0, "tension": 0.5})).is_err());
        run(&mut s, "automation.shape", json!({"automation": 0, "index": 0, "tension": 0.5, "mode": "stairs", "steps": 8}));
        let shaped = AutoPoint { tick: 0, value: 0.0, tension: 0.5, mode: CurveMode::Stairs, steps: 8, ..AutoPoint::default() };
        assert_eq!(s.project.automation[0].points[0], shaped);
        // A moved point keeps its shape; numbers are brought into range.
        run(&mut s, "automation.point", json!({"automation": 0, "index": 0, "tick": 0, "value": 0.25}));
        assert_eq!(s.project.automation[0].points[0], AutoPoint { value: 0.25, ..shaped });
        run(&mut s, "automation.shape", json!({"automation": 0, "indexes": [1, 2], "tension": -9, "steps": 999, "mode": "half-sine"}));
        let last = s.project.automation[0].points[2];
        assert_eq!((last.tension, last.mode, last.steps), (-1.0, CurveMode::HalfSine, MAX_STEPS));
        for bad in [
            json!({"automation": 0, "mode": "wavy"}),
            json!({"automation": 0, "index": 9}),
            json!({"automation": 4}),
            json!({"automation": 0, "indexes": "all"}),
        ] {
            assert!(s.execute("automation.shape", &bad).is_err(), "{bad}");
        }

        // A mixer level is typed and read in decibels: 0.8 of the travel is 0 dB.
        let target = s.project.automation[0].target.clone();
        run(&mut s, "automation.pointValue", json!({"automation": 0, "index": 1, "name": " 0 dB"}));
        run(&mut s, "automation.pointValue", json!({"automation": 0, "index": 2, "value": -6.0}));
        run(&mut s, "automation.pointValue", json!({"automation": 0, "index": 0, "name": "-inf dB"}));
        let levels = points(&s);
        assert!(close(levels[1].1, 0.8) && close(levels[2].1, 0.8 * 10f32.powf(-0.15)) && levels[0].1 == 0.0, "{levels:?}");
        assert_eq!((readout(&s.project, &target, 0.8).as_str(), readout(&s.project, &target, 0.0).as_str()), ("+0.0 dB", "-inf dB"));
        assert_eq!(readout(&s.project, &target, levels[2].1), "-6.0 dB");
        for bad in [json!({"automation": 0, "index": 0}), json!({"automation": 0, "index": 0, "name": "loud"})] {
            assert!(s.execute("automation.pointValue", &bad).is_err(), "{bad}");
        }
        // The other targets read as their own controls do, and what is read can be typed back.
        let p = &s.project;
        let kind = Target::ChannelParam { channel: 1, param: drum::KIND };
        for (target, level, shown) in [
            (Target::Tempo, 0.5, "266.00 BPM"),
            (Target::ChannelPan { channel: 1 }, 0.25, "50% left"),
            (Target::ChannelPan { channel: 1 }, 0.5, "Centre"),
            (Target::ChannelVolume { channel: 1 }, 0.3, "30%"),
            (Target::ChannelPitch { channel: 1 }, 0.75, "24.00 st"),
            (kind.clone(), 0.0, PluginKind::DrumSynth.params()[drum::KIND].choices[0]),
            (Target::ChannelVolume { channel: 99 }, 0.5, "(gone)"),
        ] {
            assert_eq!(readout(p, &target, level), shown, "{target:?}");
            if shown != "(gone)" {
                assert!(close(typed_level(p, &target, shown).unwrap(), level), "{target:?}");
            }
        }
        assert!(level_of(p, &Target::ChannelVolume { channel: 99 }, 1.0).is_err());
        assert_eq!(
            (typed("on"), typed("Off"), typed("12.5%"), typed("-3"), typed("30 L"), typed("")),
            (Some(1.0), Some(0.0), Some(12.5), Some(-3.0), Some(-30.0), None)
        );

        // A choice is typed back by the name it is shown as, even one that holds a number.
        let sampler = run(&mut s, "channel.add", json!({"kind": "sampler"}))["id"].clone();
        let sync = PluginKind::Sampler.param_index("lfo_sync").unwrap_or(0);
        run(&mut s, "automation.add", json!({"target": {"type": "channel-param", "channel": sampler, "param": sync}, "points": [[0, 0.0]]}));
        let (clip, choices) = (s.project.automation.len() - 1, PluginKind::Sampler.params()[sync].choices);
        for name in choices.iter().copied().chain(["4 BARS", " hz "]) {
            run(&mut s, "automation.pointValue", json!({"automation": clip, "index": 0, "name": name}));
            let auto = &s.project.automation[clip];
            assert_eq!(readout(&s.project, &auto.target, auto.points[0].value).to_lowercase(), name.trim().to_lowercase());
        }
        run(&mut s, "automation.pointValue", json!({"automation": clip, "index": 0, "name": "3"}));
        assert_eq!(readout(&s.project, &s.project.automation[clip].target, s.project.automation[clip].points[0].value), choices[3]);

        // A level is copied from one point and pasted onto others.
        assert!(s.execute("automation.pasteValue", &json!({"automation": 0, "index": 0})).is_err(), "nothing copied yet");
        run(&mut s, "automation.copyValue", json!({"automation": 0, "index": 1}));
        assert_eq!(s.view.automation.value, Some(points(&s)[1].1));
        run(&mut s, "automation.pasteValue", json!({"automation": 0, "indexes": [0, 2]}));
        assert!(points(&s).iter().all(|(_, level)| close(*level, 0.8)));
    }

    #[test]
    fn a_choice_is_typed_by_the_name_it_shows() {
        let mut s = Session::default();
        run(&mut s, "mixer.addEffect", json!({"insert": 1, "kind": "filter"}));
        let channel = run(&mut s, "channel.add", json!({"kind": "sampler"}))["id"].clone();
        let sync = json!({"type": "channel-param", "channel": channel, "param": loopcraft_project::sampler::LFO_SYNC});
        for target in [json!({"type": "effect-param", "insert": 1, "slot": 0, "param": 0}), sync] {
            run(&mut s, "automation.add", json!({"target": target, "points": [[0, 0.0], [384, 1.0]]}));
        }
        let shown = |s: &Session, clip: usize| readout(&s.project, &s.project.automation[clip].target, s.project.automation[clip].points[1].value);
        // Names with no number, names that start with one, any case, and a choice's number still work.
        for (clip, name, read) in [
            (0, "High pass", "High pass"),
            (0, " band PASS ", "Band pass"),
            (0, "0", "Low pass"),
            (1, "Hz", "Hz"),
            (1, "4 bars", "4 bars"),
            (1, "1 bar", "1 bar"),
            (1, "1/16", "1/16"),
            (1, "2", "2 bars"),
        ] {
            run(&mut s, "automation.pointValue", json!({"automation": clip, "index": 1, "name": name}));
            assert_eq!(shown(&s, clip), read, "{name}");
        }
        assert!(s.execute("automation.pointValue", &json!({"automation": 0, "index": 1, "name": "Notch"})).is_err());
    }

    #[test]
    fn a_choice_outside_the_automation_range_leaves_the_point_unchanged() {
        let mut s = Session::default();
        let channel = run(&mut s, "channel.add", json!({"kind": "slicer"}))["id"].clone();
        let target = json!({"type": "channel-param", "channel": channel, "param": loopcraft_project::slicer::MODE});
        run(&mut s, "automation.add", json!({"target": target, "points": [[0, 0.0]]}));
        let before = points(&s);
        assert!(s.execute("automation.pointValue", &json!({"automation": 0, "index": 0, "name": "Markers"})).is_err());
        assert_eq!(points(&s), before);
    }

    #[test]
    fn the_editor_moves_scales_and_removes_what_is_selected() {
        let mut s = curve(json!({"type": "tempo"}), json!([[0, 0.2], [96, 0.4], [192, 0.6], [288, 0.8]]));
        run(&mut s, "automation.edit", json!({"automation": 0, "tool": "select", "select": [2, 1, 1], "snap": false, "tolerance": 0.1}));
        let state = s.view.automation.clone();
        assert_eq!((state.clip, state.tool, state.snap, &state.selected[..], state.tolerance), (Some(0), Tool::Select, false, &[1, 2][..], 0.1));
        assert_eq!(s.inspect()["view"]["automation"]["selected"], json!([1, 2]));
        for key in ["snap", "slide"] {
            let result = s.execute("automation.edit", &json!({"open": false, key: "yes"}));
            assert!(matches!(result, Err(Error::BadParam(_))), "{key}: {result:?}");
            assert_eq!(s.view.automation, state);
        }
        assert!(s.execute("automation.edit", &json!({"select": [7]})).is_err() && s.execute("automation.edit", &json!({"tool": "brush"})).is_err());

        // The selection moves as one, past its neighbours, and stays selected where it lands.
        assert_eq!(run(&mut s, "automation.movePoints", json!({"dtick": 150, "dvalue": 0.3}))["indexes"], json!([1, 3]));
        let moved = points(&s);
        assert_eq!(moved.iter().map(|pt| pt.0).collect::<Vec<_>>(), [0, 246, 288, 342]);
        assert!(close(moved[1].1, 0.7) && close(moved[3].1, 0.9) && s.view.automation.selected == [1, 3]);
        // It stops at the start and at the ceiling, keeping its shape.
        run(&mut s, "automation.movePoints", json!({"dtick": -9999, "dvalue": 9}));
        let stopped = points(&s);
        assert_eq!(stopped.iter().map(|pt| pt.0).collect::<Vec<_>>(), [0, 0, 96, 288]);
        assert!(close(stopped[1].1, 0.8) && close(stopped[2].1, 1.0) && s.view.automation.selected == [1, 2], "{stopped:?}");
        // Levels scale about a centre, time from the first point.
        run(&mut s, "automation.scale", json!({"levels": 0.5, "center": 1.0, "time": 2.0}));
        let scaled = points(&s);
        assert!(scaled[1].0 == 0 && scaled[2].0 == 192 && close(scaled[1].1, 0.9) && close(scaled[2].1, 1.0), "{scaled:?}");
        run(&mut s, "automation.flip", json!({"indexes": [0]}));
        assert!(close(points(&s)[0].1, 0.8) && s.execute("automation.flip", &json!({"axis": "sideways"})).is_err());

        // Deleting wants to know which: the selection, or points by name.
        run(&mut s, "automation.removePoints", json!({}));
        assert_eq!((points(&s).len(), s.view.automation.selected.len()), (2, 0));
        assert!(s.execute("automation.removePoints", &json!({})).is_err(), "nothing selected");
        run(&mut s, "automation.removePoints", json!({"index": 1}));
        assert_eq!(points(&s).len(), 1);
        // An undo brings points back; a selection that names points that are gone is let go.
        s.view.automation.selected = vec![0, 5];
        run(&mut s, "automation.movePoints", json!({"dvalue": -1}));
        assert_eq!(points(&s), [(0, 0.0)]);
        run(&mut s, "automation.edit", json!({"open": false}));
        assert_eq!((s.view.automation.clip, s.execute("automation.movePoints", &json!({})).is_err()), (None, true));
    }

    #[test]
    fn a_sliding_point_takes_the_later_ones_along_as_one_undo_step() {
        let mut s = curve(json!({"type": "tempo"}), json!([[0, 0.1], [48, 0.2], [96, 0.3], [144, 0.4]]));
        let was = points(&s);
        let ticks = |s: &Session| points(s).iter().map(|pt| pt.0).collect::<Vec<_>>();
        let levels = |s: &Session| points(s).iter().map(|pt| pt.1).collect::<Vec<_>>();
        // Off, a moved point stays between its neighbours and the later ones stay put.
        run(&mut s, "automation.point", json!({"automation": 0, "index": 1, "tick": 72, "value": 0.2}));
        assert_eq!(ticks(&s), [0, 72, 96, 144]);
        run(&mut s, "automation.point", json!({"automation": 0, "index": 1, "tick": 200, "value": 0.2}));
        assert_eq!(ticks(&s), [0, 96, 96, 144]);
        run(&mut s, "edit.undo", json!({}));
        run(&mut s, "edit.undo", json!({}));
        assert_eq!(points(&s), was);

        // The editor's switch: the later points keep their spacing and their levels.
        run(&mut s, "automation.edit", json!({"automation": 0, "slide": true}));
        assert!(s.view.automation.slide && s.inspect()["view"]["automation"]["slide"] == true);
        run(&mut s, "automation.point", json!({"automation": 0, "index": 1, "tick": 72, "value": 0.2}));
        assert_eq!((ticks(&s), levels(&s)), (vec![0, 72, 120, 168], vec![0.1, 0.2, 0.3, 0.4]));
        run(&mut s, "edit.undo", json!({}));
        assert_eq!(points(&s), was);
        // A drag is one step however many moves make it, back past the start of it too; the later
        // points never run past the end of the clip, and the point never before its neighbour.
        for (tick, drag) in [(60, "a"), (100, "a"), (60, "a"), (MAX_TICK, "b"), (0, "c")] {
            run(&mut s, "automation.point", json!({"automation": 0, "index": 1, "tick": tick, "value": 0.2, "drag": drag}));
        }
        assert_eq!(ticks(&s), [0, 0, 48, 96]);
        run(&mut s, "edit.undo", json!({}));
        assert_eq!(ticks(&s), [0, MAX_TICK - 96, MAX_TICK - 48, MAX_TICK]);
        run(&mut s, "edit.undo", json!({}));
        assert_eq!(ticks(&s), [0, 60, 108, 156]);
        run(&mut s, "edit.undo", json!({}));
        assert_eq!(points(&s), was);
        // A command can ask either way whatever the editor says; the last point slides alone.
        run(&mut s, "automation.point", json!({"automation": 0, "index": 1, "tick": 72, "value": 0.2, "slide": false}));
        assert_eq!(ticks(&s), [0, 72, 96, 144]);
        run(&mut s, "automation.point", json!({"automation": 0, "index": 3, "tick": 200, "value": 0.4}));
        assert_eq!(ticks(&s), [0, 72, 96, 200]);
    }

    fn tempo(points: Value) -> Session {
        curve(json!({"type": "tempo"}), points)
    }

    fn held(from: f32, end: Tick, to: f32) -> Session {
        let mut s = tempo(json!([[0, from], [end, to]]));
        run(&mut s, "automation.shape", json!({"automation": 0, "index": 0, "mode": "hold"}));
        run(&mut s, "playlist.addClip", json!({"automation": 0, "start": 0}));
        s
    }

    fn add_flat_tempo(s: &mut Session) {
        run(s, "automation.add", json!({"target": {"type": "tempo"}, "points": [[0, 0.5], [384, 0.5]]}));
    }

    // Place the incoming tempo first so the jump would mask it in ordinary list order.
    fn handover(end: Tick, level: f32, incoming: Tick) -> Session {
        let mut s = tempo(json!([[0, 0.2], [end, level]]));
        run(&mut s, "automation.shape", json!({"automation": 0, "index": 0, "mode": "hold"}));
        add_flat_tempo(&mut s);
        run(&mut s, "playlist.addClip", json!({"automation": 1, "start": incoming}));
        run(&mut s, "playlist.addClip", json!({"automation": 0, "start": 0}));
        s
    }

    fn overlapping_jumps(offset: Tick) -> Session {
        let mut s = tempo(json!([[0, 0.2], [768, 0.8]]));
        run(&mut s, "automation.add", json!({"target": {"type": "tempo"}, "points": [[0, 0.2], [768 - offset, 0.5]]}));
        for (index, start) in [0, offset].into_iter().enumerate() {
            run(&mut s, "automation.shape", json!({"automation": index, "index": 0, "mode": "hold"}));
            run(&mut s, "playlist.addClip", json!({"automation": index, "start": start, "track": index}));
        }
        s
    }

    fn reopen(s: &Session) -> Session {
        Session::new(serde_json::from_value(serde_json::to_value(&*s.project).unwrap()).unwrap())
    }

    #[test]
    fn editing_the_curve_end_resizes_only_full_length_placements() {
        let mut s = tempo(json!([[0, 0.2], [768, 0.8], [1536, 0.4]]));
        run(&mut s, "playlist.addClip", json!({"automation": 0, "start": 0}));
        run(&mut s, "playlist.addClip", json!({"automation": 0, "start": 2000, "len": 512}));
        run(&mut s, "automation.copyPoints", json!({"automation": 0, "index": 2}));
        let before = s.project.clone();
        for (command, params, end) in [
            ("automation.movePoints", json!({"automation": 0, "dtick": 384}), 1920),
            ("automation.pastePoints", json!({"automation": 0}), 1536 + STEP),
            ("automation.scale", json!({"automation": 0, "time": 2.0}), 3072),
            ("automation.draw", json!({"automation": 0, "points": [[1920, 0.7]]}), 1920),
            ("automation.scale", json!({"automation": 0, "time": 0.125}), 192),
        ] {
            run(&mut s, command, params);
            assert_eq!(s.project.automation[0].end(), end, "{command}");
            assert_eq!(s.project.clips[0].len, end.max(384), "{command}");
            assert_eq!(s.project.clips[1].len, 512, "{command}");
            run(&mut s, "edit.undo", json!({}));
            assert_eq!(s.project, before, "{command}");
        }
    }

    fn plays_level(s: &Session, tick: u32, level: f32) {
        let tick = f64::from(tick);
        s.with_renderer(|r| {
            r.mode = loopcraft_audio::PlayMode::Song;
            r.seek(tick);
            r.play();
            r.render(&mut [0.0; 128]);
            let bpm = (r.pos_ticks() - tick) * f64::from(r.sample_rate()) * 60.0 / (64.0 * f64::from(loopcraft_project::PPQ));
            assert!(close(bpm as f32, Target::tempo(level)), "played at {bpm} BPM at tick {tick}");
        });
    }

    #[test]
    fn a_point_pasted_after_hold_or_stairs_plays_in_existing_and_new_clips() {
        for mode in ["hold", "stairs"] {
            let mut s = tempo(json!([[0, 0.8], [768, 0.2]]));
            s.view.automation.slide = false;
            run(&mut s, "playlist.addClip", json!({"automation": 0, "start": 0}));
            run(&mut s, "playlist.addClip", json!({"automation": 0, "start": 1200, "len": 512}));
            run(&mut s, "automation.shape", json!({"automation": 0, "index": 1, "mode": mode, "steps": 1}));
            run(&mut s, "automation.copyPoints", json!({"automation": 0, "index": 0}));
            run(&mut s, "automation.pastePoints", json!({"automation": 0}));
            run(&mut s, "playlist.addClip", json!({"automation": 0, "start": 1920}));
            assert_eq!(s.project.clips[0].len, 768 + 2 * STEP);
            assert_eq!(s.project.clips[1].len, 512);
            assert_eq!(s.project.clips[2].len, s.project.clips[0].len);
            plays_level(&s, 768 + STEP, 0.8);
            plays_level(&s, 1920 + 768 + STEP, 0.8);
        }
    }

    #[test]
    fn a_jump_within_the_first_bar_keeps_the_existing_overlap_order() {
        let mut s = tempo(json!([[0, 0.5], [384, 0.5]]));
        run(&mut s, "automation.add", json!({"target": {"type": "tempo"}, "points": [[0, 0.2], [192, 0.8]]}));
        run(&mut s, "automation.shape", json!({"automation": 1, "index": 0, "mode": "hold"}));
        for index in 0..2 {
            run(&mut s, "playlist.addClip", json!({"automation": index, "start": 0, "track": index}));
        }
        assert_eq!(s.project.clips[1].len, 384);
        plays_level(&s, 240, 0.8);
    }

    #[test]
    fn the_tempo_lane_changes_the_curve_that_takes_over() {
        let mut s = tempo(json!([[0, 0.2], [768, 0.8]]));
        add_flat_tempo(&mut s);
        run(&mut s, "playlist.addClip", json!({"automation": 1, "start": 768}));
        run(&mut s, "playlist.addClip", json!({"automation": 0, "start": 0}));
        run(&mut s, "automation.shape", json!({"automation": 0, "index": 0, "mode": "hold"}));
        let out = run(&mut s, "playlist.tempoChange", json!({"tick": 768, "bpm": 90}));
        assert_eq!(out["automation"], 1);
        assert_eq!(out["bpm"].as_f64().map(f64::round), Some(90.0));
        assert_eq!(points(&s), [(0, 0.2), (768, 0.8)]);
        plays_level(&s, 768, s.project.automation[1].points[1].value);
    }

    #[test]
    fn a_draw_click_extends_the_placement_to_play_the_new_point() {
        let mut s = tempo(json!([[0, 0.2], [768, 0.2]]));
        run(&mut s, "automation.shape", json!({"automation": 0, "index": 1, "mode": "hold"}));
        run(&mut s, "playlist.addClip", json!({"automation": 0, "start": 0}));
        run(&mut s, "playlist.addClip", json!({"automation": 0, "start": 1200, "len": 512}));
        let before = s.project.clone();
        run(&mut s, "automation.point", json!({"automation": 0, "tick": 960, "value": 0.8, "slide": false}));
        assert_eq!((s.project.clips[0].len, s.project.clips[1].len), (960 + STEP, 512));
        plays_level(&s, 960, 0.8);
        run(&mut s, "edit.undo", json!({}));
        assert_eq!(s.project, before);
    }

    #[test]
    fn an_edit_inside_the_last_step_keeps_the_next_tempo_on_time() {
        let mut s = handover(760, 0.8, 776);
        let before = s.project.clone();
        plays_level(&s, 776, 0.5);
        let out = run(&mut s, "playlist.tempoChange", json!({"tick": 768, "bpm": 90}));
        assert_eq!(out["bpm"].as_f64().map(f64::round), Some(90.0));
        plays_level(&s, 776, 0.5);
        run(&mut s, "edit.undo", json!({}));
        assert_eq!(s.project, before);
    }

    #[test]
    fn a_new_jump_inside_a_retained_length_keeps_its_priority() {
        for length in [780, 792] {
            let mut s = handover(length, 0.2, 768);
            for value in [0.2, 0.8] {
                run(&mut s, "automation.point", json!({"automation": 0, "index": 1, "tick": 768, "value": value, "slide": false}));
                assert_eq!(s.project.clips[1].len, if value == 0.2 { length } else { 792 });
                plays_level(&s, 770, value);
            }
            plays_level(&s, 780, if length == 780 { 0.5 } else { 0.8 });
        }
    }

    #[test]
    fn recording_uses_the_clips_output_range() {
        let target = json!({"type": "insert-volume", "insert": 1});
        for (min, max) in [(0.4_f32, 0.8_f32), (0.8, 0.4), (0.6, 0.6)] {
            let mut s = Session::default();
            run(&mut s, "automation.add", json!({"target": target, "place": true}));
            run(&mut s, "automation.range", json!({"automation": 0, "min": min, "max": max}));
            for (tick, level) in [(24, 0.5_f32), (48, 0.1), (72, 0.9)] {
                let result = run(&mut s, "automation.record", json!({"target": target, "tick": tick, "level": level}));
                assert_eq!(result["recorded"], tick == 24 || min != max);
                let output = s.project.automation[0].value_at(f64::from(tick), s.project.tempo).unwrap();
                assert!((output - level.clamp(min.min(max), min.max(max))).abs() < 1e-6);
            }
        }
    }

    #[test]
    fn recording_preserves_switches_across_a_narrow_range() {
        let mut s = Session::default();
        let target = json!({"type": "effect-enabled", "insert": 1, "slot": 0});
        run(&mut s, "mixer.addEffect", json!({"insert": 1, "kind": "delay"}));
        run(&mut s, "automation.add", json!({"target": target, "place": true}));
        run(&mut s, "automation.range", json!({"automation": 0, "min": 0.499, "max": 0.501}));
        for (tick, level) in [(24, 0), (48, 1)] {
            assert_eq!(run(&mut s, "automation.record", json!({"target": target, "tick": tick, "level": level}))["recorded"], true);
        }
        let output = |tick| s.project.automation[0].value_at(tick, s.project.tempo).unwrap();
        assert!(output(24.0) < 0.5 && output(48.0) >= 0.5);
    }

    #[test]
    fn recording_after_a_range_edit_starts_from_the_current_curve() {
        let mut s = Session::default();
        let target = json!({"type": "insert-volume", "insert": 1});
        run(&mut s, "automation.add", json!({"target": target, "place": true}));
        for (tick, min, max) in [(24, 0.4, 0.8), (48, 0.0, 1.0)] {
            run(&mut s, "automation.range", json!({"automation": 0, "min": min, "max": max}));
            assert_eq!(run(&mut s, "automation.record", json!({"target": target, "tick": tick, "level": 0.5}))["recorded"], true);
            assert!(close(s.project.automation[0].value_at(f64::from(tick), s.project.tempo).unwrap(), 0.5));
        }
        assert!(close(s.project.automation[0].value_at(47.0, s.project.tempo).unwrap(), 0.25));
    }

    #[test]
    fn recording_can_fill_an_empty_placement() {
        let target = json!({"type": "tempo"});
        let mut s = tempo(json!([[0, 0.2], [384, 0.5]]));
        run(&mut s, "playlist.addClip", json!({"automation": 0, "start": 0}));
        run(&mut s, "automation.removePoints", json!({"automation": 0, "indexes": [0, 1]}));
        assert!(points(&s).is_empty());
        let result = run(&mut s, "automation.record", json!({"target": target, "tick": 96, "level": 0.3}));
        assert_eq!(result["recorded"], true);
        assert_eq!(s.project.automation.len(), 1);
        plays_level(&s, 96, 0.3);
    }

    #[test]
    fn a_recorded_line_across_the_jump_keeps_the_incoming_curve_in_control() {
        let target = json!({"type": "tempo"});
        let mut s = handover(768, 0.8, 776);
        for (tick, level) in [(760, 0.3), (770, 0.4)] {
            run(&mut s, "automation.record", json!({"target": target, "tick": tick, "level": level}));
        }
        assert!(!points(&s).iter().any(|(tick, _)| *tick == 768));
        plays_level(&s, 770, 0.4);
        plays_level(&s, 780, 0.5);
        let before = points(&s);
        run(&mut s, "automation.record", json!({"target": target, "tick": 780, "level": 0.4}));
        assert_eq!(points(&s), before);
        plays_level(&s, 780, 0.4);
    }

    #[test]
    fn recording_at_a_handover_writes_to_the_curve_that_plays() {
        for order in [[0, 1], [1, 0]] {
            let target = json!({"type": "tempo"});
            let mut s = tempo(json!([[0, 0.2], [768, 0.8]]));
            run(&mut s, "automation.shape", json!({"automation": 0, "index": 0, "mode": "hold"}));
            add_flat_tempo(&mut s);
            for index in order {
                run(&mut s, "playlist.addClip", json!({"automation": index, "start": index * 768}));
            }
            let before = points(&s);
            plays_level(&s, 770, 0.5);
            let result = run(&mut s, "automation.record", json!({"target": target, "tick": 770, "level": 0.3}));
            assert_eq!(result["recorded"], true);
            assert_eq!(points(&s), before);
            plays_level(&s, 770, 0.3);
        }
    }

    #[test]
    fn silence_before_two_overlapping_jumps_preserves_the_later_clip() {
        let mut s = overlapping_jumps(384);
        plays_level(&s, 780, 0.5);
        run(&mut s, "playlist.insertSilence", json!({"start": 192, "end": 288}));
        plays_level(&s, 876, 0.5);
        let reopened = reopen(&s);
        plays_level(&reopened, 876, 0.5);
    }

    #[test]
    fn only_time_added_for_a_jump_yields_to_another_clip() {
        for explicit in [false, true] {
            let initial = if explicit { json!([[0, 0.2], [768, 0.8]]) } else { json!([[0, 0.2], [768, 0.8], [792, 0.8]]) };
            let mut s = curve(json!({"type": "tempo"}), initial);
            run(&mut s, "automation.shape", json!({"automation": 0, "index": 0, "mode": "hold"}));
            add_flat_tempo(&mut s);
            run(&mut s, "playlist.addClip", json!({"automation": 1, "start": 768}));
            if explicit {
                run(&mut s, "playlist.addClip", json!({"automation": 0, "start": 0, "len": 792}));
            } else {
                run(&mut s, "playlist.addClip", json!({"automation": 0, "start": 0}));
                plays_level(&s, 770, 0.8);
                run(&mut s, "automation.point", json!({"automation": 0, "index": 2, "tick": 780, "value": 0.8, "slide": false}));
                assert_eq!(points(&s).last(), Some(&(780, 0.8)));
            }
            assert_eq!(s.project.clips[1].len, 792);
            plays_level(&s, 770, 0.8);
        }
    }

    #[test]
    fn cutting_the_first_of_two_final_steps_keeps_the_second_on_top() {
        let mut s = overlapping_jumps(0);
        plays_level(&s, 780, 0.5);
        for (command, args) in [("playlist.sliceClip", json!({"clip": 0, "tick": 384})), ("playlist.split", json!({"clips": [0], "tick": 384}))] {
            run(&mut s, command, args);
            plays_level(&s, 780, 0.5);
            let reopened = reopen(&s);
            plays_level(&reopened, 780, 0.5);
            run(&mut s, "edit.undo", json!({}));
        }
    }

    #[test]
    fn merging_at_the_final_jump_keeps_the_tempo_handover() {
        let mut s = tempo(json!([[0, 0.2], [768, 0.8]]));
        run(&mut s, "automation.shape", json!({"automation": 0, "index": 0, "mode": "hold"}));
        add_flat_tempo(&mut s);
        run(&mut s, "playlist.addClip", json!({"automation": 0, "start": 0}));
        run(&mut s, "playlist.addClip", json!({"automation": 1, "start": 768}));
        let check = |song: &Session| {
            plays_level(song, 767, 0.2);
            plays_level(song, 768, 0.5);
            plays_level(song, 769, 0.5);
        };
        check(&s);
        run(&mut s, "playlist.mergeAutomation", json!({"clips": [0, 1]}));
        assert_eq!(s.project.clips.len(), 1);
        check(&s);
    }

    #[test]
    fn a_slice_keeps_the_original_jump_and_a_manual_length_keeps_its_priority() {
        let mut s = tempo(json!([[0, 0.2], [760, 0.4], [768, 0.8]]));
        run(&mut s, "automation.shape", json!({"automation": 0, "indexes": [0, 1], "mode": "hold"}));
        add_flat_tempo(&mut s);
        run(&mut s, "playlist.addClip", json!({"automation": 1, "start": 764}));
        run(&mut s, "playlist.addClip", json!({"automation": 0, "start": 0}));
        plays_level(&s, 765, 0.4);
        plays_level(&s, 768, 0.5);
        run(&mut s, "playlist.sliceClip", json!({"clip": 1, "tick": 776}));
        let reopened = reopen(&s);
        for song in [&s, &reopened] {
            plays_level(song, 765, 0.4);
            plays_level(song, 768, 0.5);
            plays_level(song, 780, 0.5);
        }
        run(&mut s, "edit.undo", json!({}));
        run(&mut s, "playlist.setClip", json!({"clip": 1, "len": 780}));
        plays_level(&s, 770, 0.8);
        run(&mut s, "playlist.sliceClip", json!({"clip": 1, "tick": 384}));
        plays_level(&s, 770, 0.8);
    }

    #[test]
    fn slicing_before_or_inside_a_jump_keeps_the_handover() {
        let mut s = handover(768, 0.8, 768);
        for tick in [384, 768, 776] {
            run(&mut s, "playlist.sliceClip", json!({"clip": 1, "tick": tick}));
            plays_level(&s, 770, 0.5);
            plays_level(&s, 780, 0.5);
            run(&mut s, "edit.undo", json!({}));
        }
    }

    #[test]
    fn a_mixed_drag_with_slide_off_keeps_the_same_length_as_a_direct_move() {
        for vertical in [false, true] {
            let mut s = held(0.2, 768, 0.2);
            let drag = |s: &mut Session, tick| {
                run(s, "automation.point", json!({"automation": 0, "index": 1, "tick": tick, "value": 0.8, "slide": false, "drag": "left"}))
            };
            if vertical {
                drag(&mut s, 768);
                assert_eq!(s.project.clips[0].len, 792);
            }
            drag(&mut s, 720);
            assert_eq!(s.project.clips[0].len, 768);
            plays_level(&s, 744, 0.8);
            assert_eq!(loopcraft_audio::tempo_at(&s.project, 780.0), s.project.tempo);
        }
    }

    #[test]
    fn a_tempo_change_inside_the_last_step_stays_audible() {
        let mut s = held(0.2, 760, 0.8);
        let before = s.project.clone();
        assert_eq!(before.clips[0].len, 784);
        let out = run(&mut s, "playlist.tempoChange", json!({"tick": 768, "bpm": 90}));
        assert_eq!(out["bpm"].as_f64().map(f64::round), Some(90.0));
        plays_level(&s, 768, s.project.automation[0].points[2].value);
        run(&mut s, "edit.undo", json!({}));
        assert_eq!(s.project, before);
    }

    #[test]
    fn deleting_the_final_jump_does_not_cover_the_next_clip() {
        let mut s = handover(768, 0.8, 768);
        let before = s.project.clone();
        for command in ["automation.removePoint", "automation.removePoints"] {
            run(&mut s, command, json!({"automation": 0, "index": 1}));
            assert_eq!(s.project.clips[1].len, 384);
            plays_level(&s, 780, 0.5);
            run(&mut s, "edit.undo", json!({}));
            assert_eq!(s.project, before);
        }
    }

    #[test]
    fn returning_a_mixed_drag_to_its_start_leaves_no_edit() {
        let mut s = held(0.2, 768, 0.2);
        let (before, history) = (s.project.clone(), s.history());
        for (tick, value) in [(768, 0.8), (792, 0.8), (768, 0.2)] {
            run(&mut s, "automation.point", json!({"automation": 0, "index": 1, "tick": tick, "value": value, "slide": false, "drag": "back"}));
        }
        assert_eq!(s.project, before);
        assert_eq!(s.history(), history);
    }

    #[test]
    fn a_vertical_drag_plays_the_final_jump_without_slide() {
        let mut s = held(0.2, 768, 0.2);
        let before = s.project.clone();
        for (drag, value, len) in [("a", 0.8, 792), ("a", 0.2, 768), ("b", 0.8, 792)] {
            run(&mut s, "automation.point", json!({"automation": 0, "index": 1, "tick": 768, "value": value, "slide": false, "drag": drag}));
            assert_eq!(s.project.clips[0].len, len);
        }
        plays_level(&s, 768, 0.8);
        run(&mut s, "edit.undo", json!({}));
        assert_eq!(s.project, before);
    }

    #[test]
    fn a_pasted_jump_plays_after_the_last_stair() {
        let mut s = tempo(json!([[0, 1.0], [0, 0.0], [768, 0.0]]));
        run(&mut s, "playlist.addClip", json!({"automation": 0, "start": 0}));
        run(&mut s, "automation.shape", json!({"automation": 0, "index": 2, "mode": "stairs", "steps": 2}));
        run(&mut s, "automation.copyPoints", json!({"automation": 0, "indexes": [0, 1]}));
        run(&mut s, "automation.pastePoints", json!({"automation": 0}));
        assert_eq!(s.project.clips[0].len, 816);
        plays_level(&s, 791, 0.5);
        plays_level(&s, 792, 0.0);
    }

    #[test]
    fn a_pasted_jump_stops_where_the_next_tempo_clip_takes_over() {
        for order in [[0, 1], [1, 0]] {
            let mut s = tempo(json!([[0, 0.8], [768, 0.2]]));
            add_flat_tempo(&mut s);
            for index in order {
                run(&mut s, "playlist.addClip", json!({"automation": index, "start": index * 792}));
            }
            run(&mut s, "automation.shape", json!({"automation": 0, "index": 1, "mode": "hold"}));
            run(&mut s, "automation.copyPoints", json!({"automation": 0, "index": 0}));
            run(&mut s, "automation.pastePoints", json!({"automation": 0}));
            plays_level(&s, 791, 0.2);
            plays_level(&s, 792, 0.5);
            plays_level(&s, 793, 0.5);
            let neighbor = order[0] == 0;
            let clip = usize::from(neighbor);
            for change in [json!({"clip": clip, "muted": true}), json!({"clip": clip, "start": 1200})] {
                run(&mut s, "playlist.setClip", change);
                plays_level(&s, 792, 0.8);
                run(&mut s, "edit.undo", json!({}));
                plays_level(&s, 792, 0.5);
            }
            run(&mut s, "playlist.removeClip", json!({"clip": clip}));
            plays_level(&s, 792, 0.8);
        }
    }

    #[test]
    fn changing_the_last_stretch_changes_existing_and_fresh_placements_together() {
        for mode in ["hold", "stairs"] {
            let mut s = tempo(json!([[0, 0.2], [768, 0.8]]));
            run(&mut s, "playlist.addClip", json!({"automation": 0, "start": 0}));
            run(&mut s, "automation.shape", json!({"automation": 0, "index": 0, "mode": mode}));
            run(&mut s, "playlist.addClip", json!({"automation": 0, "start": 1200}));
            plays_level(&s, 768, 0.8);
            plays_level(&s, 1968, 0.8);
            run(&mut s, "automation.shape", json!({"automation": 0, "index": 0, "mode": "single"}));
            assert!(s.project.clips.iter().all(|c| c.len == 768));
            run(&mut s, "edit.undo", json!({}));
            plays_level(&s, 768, 0.8);
            run(&mut s, "edit.undo", json!({}));
            run(&mut s, "edit.undo", json!({}));
            assert_eq!(s.project.clips[0].len, 768);
        }
    }

    #[test]
    fn the_last_of_two_pasted_points_at_one_tick_plays() {
        let mut s = tempo(json!([[0, 0.1], [0, 0.8], [768, 0.2]]));
        run(&mut s, "playlist.addClip", json!({"automation": 0, "start": 0}));
        run(&mut s, "automation.copyPoints", json!({"automation": 0, "indexes": [0, 1]}));
        run(&mut s, "automation.pastePoints", json!({"automation": 0}));
        assert_eq!(&points(&s)[3..], &[(792, 0.1), (792, 0.8)]);
        plays_level(&s, 792, 0.8);
    }

    #[test]
    fn a_drag_can_make_a_jump_without_moving_the_last_point_again() {
        let mut s = held(0.25, 768, 0.25);
        for (dtick, dvalue, len) in [(24, 0.0, 792), (0, 0.5, 816)] {
            run(&mut s, "automation.movePoints", json!({"automation": 0, "index": 1, "dtick": dtick, "dvalue": dvalue, "drag": "end"}));
            assert_eq!(s.project.clips[0].len, len);
        }
        plays_level(&s, 792, 0.75);
        run(&mut s, "edit.undo", json!({}));
        assert_eq!(s.project.clips[0].len, 768);
    }

    #[test]
    fn sliding_resizes_full_length_placements_and_undo_restores_them() {
        let mut s = curve(json!({"type": "tempo"}), json!([[0, 0.1], [384, 0.5], [768, 0.9]]));
        for start in [0, 960, 1920] {
            run(&mut s, "playlist.addClip", json!({"automation": 0, "start": start}));
        }
        run(&mut s, "playlist.setClip", json!({"clip": 1, "len": 512}));
        run(&mut s, "playlist.setClip", json!({"clip": 2, "offset": 48}));
        // This arrangement's signature gives the placement a one-bar minimum of 816 ticks.
        run(&mut s, "arrangement.add", json!({}));
        run(&mut s, "marker.signature", json!({"bar": 2, "name": "17/8"}));
        run(&mut s, "playlist.addClip", json!({"automation": 0, "start": 384}));
        run(&mut s, "arrangement.select", json!({"arrangement": 0}));
        let lengths = |s: &Session| s.project.all_clips().map(|c| c.len).collect::<Vec<_>>();
        run(&mut s, "automation.point", json!({"automation": 0, "index": 1, "tick": 128, "value": 0.5, "slide": true, "drag": "first"}));
        assert_eq!(lengths(&s), [512, 512, 768, 816]);
        let before_second_drag = s.project.clone();
        for tick in [240, 480] {
            run(&mut s, "automation.point", json!({"automation": 0, "index": 1, "tick": tick, "value": 0.5, "slide": true, "drag": "second"}));
        }
        assert_eq!(s.project.automation[0].end(), 864);
        assert_eq!(lengths(&s), [864, 512, 768, 864]);
        // The newly exposed tail plays its tempo ramp through the last beat.
        let tail = loopcraft_audio::song_secs(&s.project, 864.0) - loopcraft_audio::song_secs(&s.project, 768.0);
        assert!(tail < loopcraft_audio::ticks_to_secs(&s.project, 96));
        run(&mut s, "edit.undo", json!({}));
        assert_eq!(s.project, before_second_drag);
        run(&mut s, "edit.undo", json!({}));
        assert_eq!(s.project.automation[0].end(), 768);
        assert_eq!(lengths(&s), [768, 512, 768, 816]);
    }

    #[test]
    fn sliding_after_an_ordinary_curve_edit_extends_only_the_following_placement() {
        let mut s = curve(json!({"type": "tempo"}), json!([[0, 0.1], [384, 0.5], [768, 0.9]]));
        run(&mut s, "playlist.addClip", json!({"automation": 0, "start": 0}));
        run(&mut s, "playlist.addClip", json!({"automation": 0, "start": 1200, "len": 512}));
        run(&mut s, "automation.point", json!({"automation": 0, "index": 2, "tick": 864, "value": 0.9}));
        assert_eq!(s.project.clips[0].len, 768);
        let saved = serde_json::to_value(&*s.project).unwrap();
        let mut reopened = Session::new(serde_json::from_value(saved).unwrap());
        let before = reopened.project.clone();
        let history = reopened.history();
        let slide = |s: &mut Session, tick: u32| {
            run(s, "automation.point", json!({"automation": 0, "index": 1, "tick": tick, "value": 0.5, "slide": true, "drag": "point"}))
        };
        slide(&mut reopened, 480);
        assert_eq!((reopened.project.automation[0].end(), reopened.project.clips[0].len, reopened.project.clips[1].len), (960, 960, 512));
        slide(&mut reopened, 384);
        assert_eq!(reopened.project, before);
        assert_eq!(reopened.history(), history);
    }

    #[test]
    fn sliding_after_a_resize_returns_to_its_start_keeps_the_placement_following() {
        let mut s = curve(json!({"type": "tempo"}), json!([[0, 0.1], [384, 0.5], [768, 0.9]]));
        run(&mut s, "playlist.addClip", json!({"automation": 0, "start": 0}));
        let history = s.history();
        for offset in [0, 256] {
            run(&mut s, "playlist.setClip", json!({"clip": 0, "start": offset, "offset": offset, "len": 512, "drag": "resize"}));
            run(&mut s, "playlist.setClip", json!({"clip": 0, "start": 0, "offset": 0, "len": 768, "drag": "resize"}));
            assert_eq!(s.history(), history);
        }
        run(&mut s, "automation.point", json!({"automation": 0, "index": 1, "tick": 480, "value": 0.5, "slide": true}));
        assert_eq!(s.project.clips[0].len, 864);
    }

    #[test]
    fn a_legacy_trim_survives_sliding_to_its_length_and_reopening() {
        let mut s = curve(json!({"type": "tempo"}), json!([[0, 0.1], [384, 0.5], [768, 0.9]]));
        run(&mut s, "playlist.addClip", json!({"automation": 0, "start": 0}));
        // A project from before trims were recorded has just the placement length.
        let mut saved = serde_json::to_value(&*s.project).unwrap();
        saved["clips"][0].as_object_mut().unwrap().remove("automation_trimmed");
        saved["clips"][0]["len"] = json!(512);
        let mut s = Session::new(serde_json::from_value(saved).unwrap());
        run(&mut s, "automation.point", json!({"automation": 0, "index": 1, "tick": 128, "value": 0.5, "slide": true}));
        let saved = serde_json::to_value(&*s.project).unwrap();
        let mut reopened = Session::new(serde_json::from_value(saved).unwrap());
        run(&mut reopened, "automation.point", json!({"automation": 0, "index": 1, "tick": 480, "value": 0.5, "slide": true}));
        assert_eq!((reopened.project.automation[0].end(), reopened.project.clips[0].len), (864, 512));
    }

    #[test]
    fn curves_are_drawn_turned_around_thinned_and_pasted() {
        // A drawn run takes the place of what lay between its ends.
        let ramp: Vec<Value> = (0..=10).map(|i| json!([i * 10, if i == 5 { 0.9 } else { f64::from(i) / 10.0 }])).collect();
        let mut s = curve(json!({"type": "tempo"}), json!(ramp));
        run(&mut s, "automation.edit", json!({"automation": 0}));
        assert_eq!(run(&mut s, "automation.simplify", json!({"tolerance": 0.01})), json!({"removed": 6, "points": 5}));
        assert_eq!(points(&s).iter().map(|pt| pt.0).collect::<Vec<_>>(), [0, 40, 50, 60, 100]);
        assert_eq!(run(&mut s, "automation.draw", json!({"points": [[45, 0.1], [40, 0.2], [58, 0.3]], "to": 60}))["index"], 1);
        assert_eq!(points(&s), [(0, 0.0), (40, 0.2), (45, 0.1), (58, 0.3), (100, 1.0)]);
        assert!(s.execute("automation.draw", &json!({"points": []})).is_err());
        // The editor's own tolerance is the default; a selection keeps the thinning inside it.
        run(&mut s, "automation.edit", json!({"select": [0, 1, 2], "tolerance": 1.0}));
        assert_eq!(run(&mut s, "automation.simplify", json!({}))["removed"], 1);
        assert_eq!(points(&s).iter().map(|pt| pt.0).collect::<Vec<_>>(), [0, 45, 58, 100]);

        // Copied points land where they are pasted, over what was there, and are selected.
        run(&mut s, "automation.copyPoints", json!({"indexes": [1, 2]}));
        assert_eq!(s.view.automation.copied.iter().map(|pt| pt.tick).collect::<Vec<_>>(), [0, 13]);
        assert_eq!(run(&mut s, "automation.pastePoints", json!({"tick": 90}))["indexes"], json!([3, 4]));
        assert_eq!(points(&s).iter().map(|pt| pt.0).collect::<Vec<_>>(), [0, 45, 58, 90, 103]);
        assert_eq!(run(&mut s, "automation.pastePoints", json!({}))["indexes"], json!([5, 6]));
        assert_eq!((points(&s)[5].0, s.view.automation.selected.clone()), (103 + STEP, vec![5, 6]));
        s.view.automation.copied.clear();
        assert!(s.execute("automation.pastePoints", &json!({})).is_err());

        // Turned around in time, the curve is its own mirror image: shapes go with their stretches.
        let mut s = curve(json!({"type": "tempo"}), json!([[0, 0.0], [100, 0.5], [400, 1.0]]));
        run(&mut s, "automation.shape", json!({"automation": 0, "index": 0, "tension": 0.5, "mode": "smooth"}));
        run(&mut s, "automation.shape", json!({"automation": 0, "index": 1, "tension": -0.3}));
        let before = s.project.automation[0].clone();
        run(&mut s, "automation.flip", json!({"automation": 0, "axis": "horizontal"}));
        let after = &s.project.automation[0];
        assert_eq!(points(&s), [(0, 1.0), (300, 0.5), (400, 0.0)]);
        assert_eq!((after.points[0].tension, after.points[1].tension, after.points[1].mode), (0.3, -0.5, CurveMode::Smooth));
        for tick in (0..=400).step_by(20) {
            let (was, is) = (before.curve_at(f64::from(tick)).unwrap(), after.curve_at(f64::from(400 - tick)).unwrap());
            assert!(close(was, is), "{tick}: {was} {is}");
        }
    }

    #[test]
    fn a_flipped_curve_plays_every_shape_backwards() {
        // Each tick of the turned curve plays what the curve played at the mirrored tick, steps included.
        for mode in CurveMode::ALL {
            for (tension, steps) in [(0.0, 4), (0.6, 3), (-0.8, 7), (0.0, 64)] {
                let mut s = curve(json!({"type": "tempo"}), json!([[0, 0.1], [100, 0.9], [200, 0.5], [203, 0.2], [600, 0.7]]));
                let shape = json!({"automation": 0, "indexes": [0, 1, 2, 3], "mode": mode, "tension": tension, "steps": steps});
                run(&mut s, "automation.shape", shape);
                let before = s.project.automation[0].clone();
                run(&mut s, "automation.flip", json!({"automation": 0, "axis": "horizontal"}));
                let after = s.project.automation[0].clone();
                for eighth in 0..=4800 {
                    let tick = f64::from(eighth) / 8.0;
                    let (was, is) = (before.curve_at(600.0 - tick).unwrap(), after.curve_at(tick).unwrap());
                    assert!(close(was, is), "{mode:?} {tension} {steps} at {tick}: {was} {is}");
                }
                // Turned back, it plays as it did.
                run(&mut s, "automation.flip", json!({"automation": 0, "axis": "horizontal"}));
                let back = &s.project.automation[0];
                assert_eq!(before.points, back.points);
                assert!((0..=600).all(|tick| close(before.curve_at(f64::from(tick)).unwrap(), back.curve_at(f64::from(tick)).unwrap())), "{mode:?}");
            }
        }

        // A reversed Hold keeps the selected points and jumps immediately after its start.
        let mut s = curve(json!({"type": "tempo"}), json!([[0, 0.1], [100, 0.9], [200, 0.5]]));
        run(&mut s, "automation.shape", json!({"automation": 0, "index": 0, "mode": "hold"}));
        run(&mut s, "automation.edit", json!({"automation": 0, "select": [0, 1, 2]}));
        assert_eq!(run(&mut s, "automation.flip", json!({"axis": "horizontal"})), json!({"points": 3}));
        assert_eq!(points(&s), [(0, 0.5), (100, 0.9), (200, 0.1)]);
        assert_eq!(s.view.automation.selected, [0, 1, 2]);
        let after = &s.project.automation[0];
        assert_eq!(after.curve_at(100.0), Some(0.9));
        assert_eq!(after.curve_at(100.5), Some(0.1));

        // A stair boundary can fall between ticks. Check both sides and the boundary itself.
        let mut s = curve(json!({"type": "tempo"}), json!([[0, 0.1], [10, 0.9]]));
        run(&mut s, "automation.shape", json!({"automation": 0, "index": 0, "mode": "stairs", "steps": 4}));
        let before = s.project.automation[0].clone();
        run(&mut s, "automation.flip", json!({"automation": 0, "axis": "horizontal"}));
        for tick in [2.4999, 2.5, 2.5001] {
            assert_eq!(s.project.automation[0].curve_at(tick), before.curve_at(10.0 - tick));
        }
    }

    #[test]
    fn reversed_hold_preserves_a_coincident_jump() {
        let mut s = curve(json!({"type": "tempo"}), json!([[0, 0.1], [100, 0.3], [100, 0.9], [200, 0.5]]));
        run(&mut s, "automation.shape", json!({"automation": 0, "index": 0, "mode": "hold"}));
        let before = s.project.automation[0].clone();
        run(&mut s, "automation.flip", json!({"automation": 0, "axis": "horizontal"}));
        for tick in [99.5, 100.0, 100.5] {
            assert!(close(s.project.automation[0].curve_at(tick).unwrap(), before.curve_at(200.0 - tick).unwrap()), "{tick}");
        }
        run(&mut s, "automation.flip", json!({"automation": 0, "axis": "horizontal"}));
        assert_eq!(s.project.automation[0], before);
    }

    #[test]
    fn a_flipped_curve_keeps_dense_pulses_compact() {
        let points: Vec<_> = (0..=128).map(|i| [256 * i, i % 2]).collect();
        let mut s = curve(json!({"type": "tempo"}), json!(points));
        run(&mut s, "automation.shape", json!({"automation": 0, "mode": "pulse", "steps": 64}));
        let before = s.project.automation[0].clone();
        run(&mut s, "automation.flip", json!({"automation": 0, "axis": "horizontal"}));
        let after = &s.project.automation[0];
        assert_eq!(after.points.len(), 129);
        for edge in (0..=32768).step_by(2) {
            for tick in [-0.001, 0.0, 0.001].map(|offset| f64::from(edge) + offset) {
                assert_eq!(after.curve_at(tick), before.curve_at(32768.0 - tick), "{tick}");
            }
        }
    }

    #[test]
    fn automation_range_changes_the_render_without_moving_points() {
        use loopcraft_audio::{PlayMode, render_span};

        let mut s = curve(json!({"type": "insert-volume", "insert": 0}), json!([[0, 0.0], [96, 1.0]]));
        let ch = run(&mut s, "channel.add", json!({"kind": "triple-osc"}))["channel"].clone();
        run(&mut s, "note.add", json!({"channel": ch, "start": 0, "key": 60, "len": 192}));
        run(&mut s, "playlist.addClip", json!({"start": 0, "len": 192}));
        run(&mut s, "playlist.addClip", json!({"automation": 0, "track": 1, "start": 0, "len": 192}));
        let bank = s.bank();
        let render = |p| render_span(p, bank.clone(), 8000, PlayMode::Song, Some((0, 192)), 0.0).0;
        let old = serde_json::to_vec(&*s.project).unwrap();
        let original = render(s.project.clone());
        assert_eq!(render(Arc::new(serde_json::from_slice(&old).unwrap())).channels, original.channels);
        run(&mut s, "automation.range", json!({"automation": 0, "min": 0.4, "max": 0.8}));
        let auto = &s.project.automation[0];
        assert_eq!((auto.value_at(0.0, 120.0), auto.value_at(96.0, 120.0)), (Some(0.4), Some(0.8)));
        assert_eq!(points(&s), [(0, 0.0), (96, 1.0)]);
        let saved = serde_json::to_vec(&*s.project).unwrap();
        let reopened: Project = serde_json::from_slice(&saved).unwrap();
        assert_eq!(&reopened.automation[0], auto);
        let ranged = render(Arc::new(reopened));
        assert!(ranged.peak() > 0.0 && ranged.channels != original.channels);
        run(&mut s, "edit.undo", json!({}));
        assert_eq!((s.project.automation[0].min, s.project.automation[0].max), (0.0, 1.0));
        s.edit().automation[0].points = vec![AutoPoint::at(0, 0.4), AutoPoint::at(96, 0.8)];
        let expected = render(s.project.clone());
        assert!(ranged.channels[0].iter().zip(&expected.channels[0]).all(|(a, b)| close(*a, *b)));
    }

    #[test]
    fn a_clip_gets_an_lfo_and_the_windows_follow_their_clips() {
        let mut s = curve(json!({"type": "tempo"}), json!([[0, 0.5], [384, 0.5]]));
        assert_eq!(s.project.automation[0].lfo, Lfo::default());
        let set =
            run(&mut s, "automation.lfo", json!({"automation": 0, "on": true, "shape": "square", "beats": 0.5, "depth": 7, "phase": 0.25, "multiply": true}));
        let lfo = Lfo { on: true, shape: LfoShape::Square, beats: 0.5, depth: 1.0, phase: 0.25, multiply: true, ..Lfo::default() };
        assert_eq!((s.project.automation[0].lfo, &set["shape"]), (lfo, &json!("square")));
        run(&mut s, "automation.lfo", json!({"automation": 0, "sync": false, "hz": 1e9, "multiply": false}));
        assert_eq!(s.project.automation[0].lfo, Lfo { sync: false, hz: LFO_HZ_RANGE.1, multiply: false, ..lfo });
        assert!(s.execute("automation.lfo", &json!({"automation": 0, "shape": "wobble"})).is_err() && s.execute("automation.lfo", &json!({})).is_err());
        // The curve the song hears moves with it; the drawn one stays.
        let auto = &s.project.automation[0];
        assert!(auto.curve_at(10.0) == Some(0.5) && auto.value_at(10.0, 130.0) != Some(0.5));

        // The properties and the editor name their clip by its place: they follow it when clips go, and close with it.
        run(&mut s, "automation.add", json!({"target": {"type": "channel-pan", "channel": 1}}));
        assert_eq!(run(&mut s, "automation.props", json!({"automation": 1})), json!({"open": true, "automation": 1}));
        run(&mut s, "automation.edit", json!({"automation": 1, "select": [0]}));
        run(&mut s, "automation.remove", json!({"automation": 0}));
        assert_eq!((s.view.automation.clip, s.view.automation.props), (Some(0), Some(0)));
        run(&mut s, "edit.undo", json!({}));
        assert_eq!((s.view.automation.clip, s.view.automation.props), (Some(1), Some(1)));
        run(&mut s, "automation.remove", json!({"automation": 1}));
        assert_eq!((s.view.automation.clip, s.view.automation.props), (None, None));
        run(&mut s, "automation.props", json!({"automation": 0}));
        assert_eq!(run(&mut s, "automation.props", json!({"open": false}))["open"], false);
        run(&mut s, "automation.edit", json!({"automation": 0}));
        run(&mut s, "file.new", json!({}));
        assert_eq!(s.view.automation.clip, None);
    }

    #[test]
    fn more_of_the_project_can_be_driven_and_is_named() {
        let mut s = Session::default();
        run(&mut s, "mixer.addEffect", json!({"insert": 1, "kind": "delay"}));
        run(&mut s, "mixer.send", json!({"insert": 1, "to": 3, "level": 0.5}));
        run(&mut s, "mixer.sidechain", json!({"insert": 2, "to": 3}));
        for (target, name, level) in [
            (json!({"type": "send-level", "insert": 1, "to": 3}), "Insert 1 send to Insert 3", 0.5),
            (json!({"type": "send-level", "insert": 2, "to": 3}), "Insert 2 sidechain to Insert 3", 1.0),
            (json!({"type": "effect-enabled", "insert": 1, "slot": 0}), "Delay on/off", 1.0),
            (json!({"type": "channel-pitch", "channel": 1}), "Kick pitch", 0.5),
            (json!({"type": "channel-setting", "channel": 1, "setting": "echo_feedback"}), "Kick Echo feed", 0.6),
        ] {
            let made = run(&mut s, "automation.add", json!({"target": target}));
            let clip = &s.project.automation[made["automation"].as_u64().unwrap() as usize];
            // A new clip lies where the parameter stands: making it changes nothing yet.
            assert!(clip.name == name && clip.points.iter().all(|pt| close(pt.value, level)), "{} {:?}", clip.name, clip.points);
        }
        for gone in [
            json!({"type": "send-level", "insert": 1, "to": 4}),
            json!({"type": "effect-enabled", "insert": 1, "slot": 2}),
            json!({"type": "channel-setting", "channel": 1, "setting": "arp"}),
            json!({"type": "channel-setting", "channel": 1, "setting": "nope"}),
        ] {
            assert!(s.execute("automation.add", &json!({"target": gone})).is_err(), "{gone}");
        }
        // The commands that set them are the last tweaked parameter, so each can be given a clip or a controller.
        let tweaked = |s: &mut Session, id: &str, p: Value| {
            run(s, id, p);
            s.controllers.last_tweaked.clone().map(|tweak| tweak.target)
        };
        let setting = ChannelSettings::FIELDS.iter().position(|f| f.desc.id == "porta").unwrap();
        assert_eq!(tweaked(&mut s, "channel.set", json!({"channel": 1, "pitch": 3})), Some(Target::ChannelPitch { channel: 2 }));
        assert_eq!(tweaked(&mut s, "channel.settings", json!({"channel": 0, "mono": true, "porta": 40})), Some(Target::ChannelSetting { channel: 1, setting }));
        assert_eq!(tweaked(&mut s, "mixer.send", json!({"insert": 1, "to": 3, "level": 0.2})), Some(Target::SendLevel { insert: 1, to: 3 }));
        // A moved effect takes the clip of its switch with it.
        run(&mut s, "mixer.addEffect", json!({"insert": 1, "kind": "filter"}));
        run(&mut s, "mixer.moveEffect", json!({"insert": 1, "slot": 0, "to": 1}));
        assert_eq!(s.project.automation[2].target, Target::EffectEnabled { insert: 1, slot: 1 });
    }

    /// The level a hand moves a fader to as the song passes `tick`.
    fn gesture(tick: u32) -> f32 {
        0.5 + 0.4 * (tick as f32 / 120.0).sin()
    }

    #[test]
    fn a_recorded_move_is_reproduced_within_the_thinning_as_one_undo_step() {
        let mut s = Session::default();
        let target = json!({"type": "channel-volume", "channel": 1});
        let steps = s.history().0.len();
        assert_eq!(run(&mut s, "automation.record", json!({"target": target}))["recorded"], false, "the song is not playing");
        for tick in (100..=900).step_by(3) {
            run(&mut s, "automation.record", json!({"target": target, "level": gesture(tick), "tick": tick}));
        }
        // The parameter had no clip: it was given one, lying where the parameter stood, and placed.
        let auto: AutomationClip = s.project.automation[0].clone();
        assert_eq!((auto.target.clone(), s.project.clips.len(), auto.points[0]), (Target::ChannelVolume { channel: 1 }, 1, AutoPoint::at(0, 0.78)));
        assert_eq!(auto.curve_at(99.0), Some(0.78), "the curve holds right up to the move");
        // Thinned: no more than a point a sixteenth, but for the one that follows the hand at the end.
        let written: Vec<AutoPoint> = auto.points.iter().copied().filter(|pt| (100..=900).contains(&pt.tick)).collect();
        assert!((20..=36).contains(&written.len()), "{}", written.len());
        assert!(written.windows(2).rev().skip(1).all(|w| w[1].tick - w[0].tick >= STEP), "{written:?}");
        let last = written[written.len() - 1];
        assert!(900 - last.tick < STEP && (last.value - gesture(900)).abs() <= EPSILON && last.mode == CurveMode::Hold, "the last level is kept: {last:?}");
        for tick in 100..=900 {
            let (drawn, moved) = (auto.curve_at(f64::from(tick)).unwrap(), gesture(tick));
            assert!((drawn - moved).abs() < 3.0 * EPSILON + 0.004, "{tick}: {drawn} for {moved}");
        }
        // A level that stays where it is writes nothing.
        assert_eq!(run(&mut s, "automation.record", json!({"target": target, "level": gesture(900), "tick": 990}))["recorded"], false);
        // Outside every clip of the parameter nothing is written either.
        assert_eq!(run(&mut s, "automation.record", json!({"target": target, "level": 0.1, "tick": 999_999}))["recorded"], false);
        assert_eq!(s.project.automation[0], auto);
        // The whole pass, clip and all, is one step.
        assert_eq!(s.history().0.len(), steps + 1);
        run(&mut s, "edit.undo", json!({}));
        assert!(s.project.automation.is_empty() && s.project.clips.is_empty());
    }

    #[test]
    fn a_parameter_moved_while_recording_writes_its_curve() {
        let mut s = Session::default();
        run(&mut s, "playlist.addClip", json!({"pattern": 0, "track": 0, "start": 0}));
        run(&mut s, "playlist.setClip", json!({"clip": 0, "len": 4 * 384}));
        run(&mut s, "transport.mode", json!({"mode": "song"}));
        let mut block = vec![0.0f32; 2 * 4800];
        let mut play = |s: &Session, blocks: usize| (0..blocks).for_each(|_| s.with_renderer(|r| r.render(&mut block)));
        let fader = |s: &mut Session, volume: f32| {
            run(s, "channel.set", json!({"channel": 0, "volume": volume, "drag": "fader"}));
            s.with_renderer(|r| r.pos_ticks())
        };
        // The switch is off, or Record is not armed, or the song stands still: a move is only a move.
        run(&mut s, "transport.play", json!({}));
        play(&s, 2);
        fader(&mut s, 0.7);
        assert_eq!(run(&mut s, "options.recordAutomation", json!({}))["on"], true);
        assert!(s.checked("options.recordAutomation") == Some(true) && s.inspect()["options"]["record_automation"] == true);
        fader(&mut s, 0.6);
        run(&mut s, "transport.stop", json!({}));
        run(&mut s, "transport.record", json!({"on": true}));
        fader(&mut s, 0.5);
        assert!(s.project.automation.is_empty());

        // Armed and playing: the fader's moves are its curve, from where it stood.
        run(&mut s, "transport.play", json!({}));
        play(&s, 4);
        let steps = s.history().0.len();
        let first = fader(&mut s, 0.3);
        play(&s, 6);
        // Asking for the mode the song is already in is no move of the transport.
        run(&mut s, "transport.mode", json!({"mode": "song"}));
        let second = fader(&mut s, 0.9);
        play(&s, 1);
        fader(&mut s, 0.9);
        let auto = s.project.automation[0].clone();
        assert_eq!((auto.target.clone(), auto.name.as_str()), (Target::ChannelVolume { channel: 1 }, "Kick volume"));
        assert!(second - first > f64::from(STEP), "{first} {second}");
        let at = |tick: f64| auto.curve_at(tick).unwrap();
        assert!(close(at(first - 2.0), 0.5) && close(at(first.floor()), 0.3) && close(at(second.floor()), 0.9) && close(at(1535.0), 0.9), "{:?}", auto.points);
        assert_eq!(auto.points.len(), 5, "{:?}", auto.points);
        // The pass is one step with the moves that made it; the transport ends it.
        assert_eq!(s.history().0.len(), steps + 1);
        run(&mut s, "transport.stop", json!({}));
        run(&mut s, "transport.play", json!({}));
        play(&s, 2);
        fader(&mut s, 0.4);
        assert_eq!(s.history().0.len(), steps + 2);
        // Changing the mode is one.
        run(&mut s, "transport.mode", json!({}));
        run(&mut s, "transport.mode", json!({}));
        play(&s, 2);
        fader(&mut s, 0.2);
        assert_eq!(s.history().0.len(), steps + 3);
        run(&mut s, "edit.undo", json!({}));
        run(&mut s, "edit.undo", json!({}));
        assert_eq!((s.project.automation[0].clone(), s.project.channels[0].volume), (auto, 0.9));
        run(&mut s, "edit.undo", json!({}));
        assert!(s.project.automation.is_empty() && s.project.channels[0].volume == 0.5);
    }

    #[test]
    fn a_linked_controller_moved_while_recording_writes_its_curve() {
        let mut s = Session::default();
        run(&mut s, "playlist.addClip", json!({"pattern": 0, "track": 0, "start": 0}));
        run(&mut s, "playlist.setClip", json!({"clip": 0, "len": 4 * 384}));
        run(&mut s, "transport.mode", json!({"mode": "song"}));
        run(&mut s, "controller.link", json!({"target": {"type": "channel-volume", "channel": 1}, "cc": 7}));
        run(&mut s, "options.midiRemote", json!({"on": true}));
        let mut block = vec![0.0f32; 2 * 480];
        let knob = |s: &mut Session, value: f32| {
            run(s, "controller.input", json!({"cc": 7, "value": value}));
            s.with_renderer(|r| r.pos_ticks())
        };

        // Without Record automation a move only moves the volume, outside the history.
        run(&mut s, "transport.record", json!({"on": true}));
        run(&mut s, "transport.play", json!({}));
        s.with_renderer(|r| r.render(&mut block));
        let steps = s.history().0.len();
        knob(&mut s, 0.4);
        assert_eq!((s.project.channels[0].volume, s.project.automation.len(), s.history().0.len()), (0.4, 0, steps));
        run(&mut s, "transport.stop", json!({}));

        // With it, two moves a beat apart are the curve, one undo step.
        run(&mut s, "options.recordAutomation", json!({"on": true}));
        run(&mut s, "transport.play", json!({}));
        s.with_renderer(|r| r.render(&mut block));
        let steps = s.history().0.len();
        let first = knob(&mut s, 0.25);
        while s.with_renderer(|r| r.pos_ticks()) < first + f64::from(loopcraft_project::PPQ) {
            s.with_renderer(|r| r.render(&mut block));
        }
        let second = knob(&mut s, 0.75);
        run(&mut s, "transport.stop", json!({}));
        assert!((96.0..120.0).contains(&(second - first)), "{first} {second}");
        let auto = s.project.automation[0].clone();
        let at = |tick: f64| auto.curve_at(tick.floor()).unwrap();
        assert_eq!(auto.target, Target::ChannelVolume { channel: 1 });
        assert!(close(at(first - 2.0), 0.4) && close(at(first), 0.25) && close(at(second), 0.75), "{:?}", auto.points);
        assert_eq!(s.history().0.len(), steps + 1);

        // Saved and reopened, the curve is still there; undone, it goes and the link stays.
        let path = std::env::temp_dir().join(format!("loopcraft-controller-pass-{}.loopcraft", std::process::id()));
        run(&mut s, "file.save", json!({"path": path}));
        run(&mut s, "edit.undo", json!({}));
        assert!(s.project.automation.is_empty() && s.project.channels[0].volume == 0.4);
        assert_eq!(s.project.controllers.len(), 1);

        let mut reopened = Session::default();
        run(&mut reopened, "file.open", json!({"path": path}));
        let _ = std::fs::remove_file(path);
        assert_eq!(reopened.project.automation[0], auto);
    }

    /// A song playing four bars on track 0, CC 7 linked to the kick's volume, recording automation,
    /// with `muted` tracks muted.
    fn recording_linked_cc7(muted: impl IntoIterator<Item = usize>) -> Session {
        let mut s = Session::default();
        run(&mut s, "playlist.addClip", json!({"pattern": 0, "track": 0, "start": 0}));
        run(&mut s, "playlist.setClip", json!({"clip": 0, "len": 4 * 384}));
        run(&mut s, "transport.mode", json!({"mode": "song"}));
        run(&mut s, "controller.link", json!({"target": {"type": "channel-volume", "channel": 1}, "cc": 7}));
        run(&mut s, "options.midiRemote", json!({"on": true}));
        run(&mut s, "options.recordAutomation", json!({"on": true}));
        for track in muted {
            run(&mut s, "playlist.track", json!({"track": track, "muted": true}));
        }
        run(&mut s, "transport.record", json!({"on": true}));
        run(&mut s, "transport.play", json!({}));
        s.with_renderer(|r| r.render(&mut [0.0f32; 2 * 480]));
        s
    }

    #[test]
    fn a_linked_controller_records_its_new_curve_on_a_track_that_plays() {
        let mut s = recording_linked_cc7([1]);
        let steps = s.history().0.len();
        let knob = |s: &mut Session, value: f32| {
            run(s, "controller.input", json!({"cc": 7, "value": value}));
            s.with_renderer(|r| r.pos_ticks())
        };
        let first = knob(&mut s, 0.25);
        while s.with_renderer(|r| r.pos_ticks()) < first + f64::from(loopcraft_project::PPQ) {
            s.with_renderer(|r| r.render(&mut [0.0f32; 2 * 480]));
        }
        let second = knob(&mut s, 0.75);
        run(&mut s, "transport.stop", json!({}));
        let placement = s.project.clips.iter().find(|c| c.source == ClipSource::Automation { index: 0 }).unwrap();
        assert!(placement.track != 1 && s.project.track_audible(placement.track), "{placement:?}");
        let auto = &s.project.automation[0];
        assert!(close(auto.curve_at(first.floor()).unwrap(), 0.25) && close(auto.curve_at(second.floor()).unwrap(), 0.75), "{:?}", auto.points);
        assert_eq!(s.history().0.len(), steps + 1);
        run(&mut s, "edit.undo", json!({}));
        assert!(s.project.automation.is_empty() && s.project.clips.len() == 1);
        assert_eq!(s.project.controllers.len(), 1);
    }

    #[test]
    fn detecting_a_linked_controller_during_recording_leaves_its_parameter_and_automation_alone() {
        let mut s = recording_linked_cc7([]);
        run(&mut s, "options.midiAutoAccept", json!({"on": false}));
        run(&mut s, "controller.learn", json!({"target": {"type": "channel-volume", "channel": 1}}));
        let was = s.project.channels[0].volume;
        run(&mut s, "controller.input", json!({"cc": 7, "value": 0.25}));
        assert_eq!(s.project.channels[0].volume, was);
        assert!(s.project.automation.is_empty());
    }

    #[test]
    fn a_linked_controller_with_no_track_that_plays_only_moves_its_parameter() {
        let tracks = Session::default().project.tracks.len();
        let mut s = recording_linked_cc7(0..tracks);
        let history = s.history();
        run(&mut s, "controller.input", json!({"cc": 7, "value": 0.25}));
        assert_eq!(s.project.channels[0].volume, 0.25);
        assert!(s.project.automation.is_empty() && s.project.clips.len() == 1);
        assert_eq!(s.history(), history);
    }

    #[test]
    fn a_linked_controller_with_every_track_locked_records_once_one_is_unlocked() {
        let mut s = recording_linked_cc7([]);
        let tracks = s.project.tracks.len();
        run(&mut s, "transport.stop", json!({}));
        for track in 0..tracks {
            run(&mut s, "playlist.track", json!({"track": track, "locked": true}));
        }
        run(&mut s, "transport.play", json!({}));
        s.with_renderer(|r| r.render(&mut [0.0f32; 2 * 480]));
        let history = s.history();
        run(&mut s, "controller.input", json!({"cc": 7, "value": 0.25}));
        assert_eq!(s.project.channels[0].volume, 0.25);
        assert!(s.project.automation.is_empty() && s.project.clips.len() == 1);
        assert_eq!(s.history(), history);

        run(&mut s, "transport.stop", json!({}));
        run(&mut s, "playlist.track", json!({"track": 1, "locked": false}));
        run(&mut s, "transport.play", json!({}));
        s.with_renderer(|r| r.render(&mut [0.0f32; 2 * 480]));
        let steps = s.history().0.len();
        let knob = |s: &mut Session, value: f32| {
            run(s, "controller.input", json!({"cc": 7, "value": value}));
            s.with_renderer(|r| r.pos_ticks())
        };
        let first = knob(&mut s, 0.4);
        while s.with_renderer(|r| r.pos_ticks()) < first + f64::from(loopcraft_project::PPQ) {
            s.with_renderer(|r| r.render(&mut [0.0f32; 2 * 480]));
        }
        let second = knob(&mut s, 0.75);
        run(&mut s, "transport.stop", json!({}));
        let auto = &s.project.automation[0];
        assert!(close(auto.curve_at(first.floor()).unwrap(), 0.4) && close(auto.curve_at(second.floor()).unwrap(), 0.75), "{:?}", auto.points);
        assert_eq!(s.history().0.len(), steps + 1);
        run(&mut s, "edit.undo", json!({}));
        assert!(s.project.automation.is_empty() && s.project.clips.len() == 1);
        assert_eq!(s.project.controllers.len(), 1);
    }

    fn assert_controller_move_outside_history(configure_curve: impl FnOnce(&mut Session)) {
        let mut s = Session::default();
        run(&mut s, "playlist.addClip", json!({"pattern": 0, "track": 0, "start": 0}));
        run(&mut s, "playlist.setClip", json!({"clip": 0, "len": 4 * 384}));
        run(&mut s, "transport.mode", json!({"mode": "song"}));
        run(&mut s, "automation.add", json!({"target": {"type": "channel-volume", "channel": 1}, "place": true}));
        configure_curve(&mut s);
        run(&mut s, "controller.link", json!({"target": {"type": "channel-volume", "channel": 1}, "cc": 7}));
        run(&mut s, "options.midiRemote", json!({"on": true}));
        run(&mut s, "options.recordAutomation", json!({"on": true}));
        // Give the move a redo step it could accidentally clear.
        run(&mut s, "channel.set", json!({"channel": 0, "pan": 0.2}));
        run(&mut s, "edit.undo", json!({}));
        run(&mut s, "transport.record", json!({"on": true}));
        run(&mut s, "transport.play", json!({}));
        let mut block = vec![0.0f32; 2 * 480];
        s.with_renderer(|r| r.render(&mut block));
        let (curve, history) = (s.project.automation[0].clone(), s.history());
        assert_eq!(history.1.len(), 1);

        run(&mut s, "controller.input", json!({"cc": 7, "value": 0.25}));
        assert!(s.with_renderer(|r| r.pos_ticks()) < 384.0);
        assert_eq!(s.project.channels[0].volume, 0.25);
        assert_eq!((s.project.automation[0].clone(), s.history()), (curve, history));
    }

    #[test]
    fn a_linked_controller_moved_where_its_curve_does_not_play_stays_out_of_the_history() {
        assert_controller_move_outside_history(|s| {
            run(s, "playlist.setClip", json!({"clip": 1, "start": 2 * 384, "len": 2 * 384}));
        });
    }

    #[test]
    fn a_linked_controller_moved_on_a_muted_automation_track_stays_out_of_the_history() {
        assert_controller_move_outside_history(|s| {
            let track = s.project.clips[1].track;
            run(s, "playlist.track", json!({"track": track, "muted": true}));
        });
    }

    #[test]
    fn a_linked_controller_move_rejected_by_a_full_curve_stays_out_of_the_history() {
        assert_controller_move_outside_history(|s| {
            // Leave room in time for the first move, but no room in the point budget.
            s.edit().automation[0].points = (0..MAX_POINTS as Tick).map(|i| AutoPoint::at(if i == 0 { 0 } else { 384 + i }, 0.5)).collect();
        });
    }

    #[test]
    fn faders_moved_together_while_recording_write_every_curve() {
        let mut s = Session::default();
        run(&mut s, "playlist.addClip", json!({"pattern": 0, "track": 0, "start": 0}));
        run(&mut s, "playlist.setClip", json!({"clip": 0, "len": 4 * 384}));
        run(&mut s, "transport.mode", json!({"mode": "song"}));
        let volume = |insert: usize| Target::InsertVolume { insert };
        for insert in [1, 3] {
            run(&mut s, "automation.add", json!({"target": volume(insert), "place": true}));
        }
        run(&mut s, "options.recordAutomation", json!({}));
        run(&mut s, "transport.record", json!({"on": true}));
        run(&mut s, "transport.play", json!({}));
        let mut block = vec![0.0f32; 2 * 4800];
        (0..4).for_each(|_| s.with_renderer(|r| r.render(&mut block)));
        let (steps, curves, middle) = (s.history().0.len(), s.project.automation.clone(), s.project.mixer[2].volume);

        // The fader of track 3, moved with track 1: both curves take the new level where the song is.
        run(&mut s, "mixer.set", json!({"insert": 3, "inserts": [1, 3], "volume": 0.3, "drag": "fader"}));
        let tick = s.with_renderer(|r| r.pos_ticks()).floor();
        let level = s.project.automation_level(&volume(1)).unwrap();
        assert_eq!(s.project.automation.len(), 2, "no curve for a track that was not moved");
        for clip in &s.project.automation {
            assert!(close(clip.curve_at(tick).unwrap(), level), "{:?}: {:?}", clip.target, clip.points);
        }
        assert_eq!((s.project.mixer[1].volume, s.project.mixer[2].volume, s.project.mixer[3].volume), (0.3, middle, 0.3));
        // The pass is one step.
        assert_eq!(s.history().0.len(), steps + 1);
        run(&mut s, "edit.undo", json!({}));
        assert_eq!(s.project.automation, curves);
    }
}
