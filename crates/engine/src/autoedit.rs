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
//! command, creates a clip for a parameter without one). A keyboard's pitch wheel (`channel.bend`)
//! writes its channel's pitch ([`played`]), given a clip where none of the pitch's plays ([`open`]).
//! `automation.record` is the same write by name. Points are thinned as they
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
    Command, as_flag, automation_add, cmd, describe, drag_start, fits_track, flag, free_track, index, missing, no_history, num, parse_target,
    playlist_add_clip, points_of, set_f32, text, tick,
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
    /// Per parameter written in this pass, what was written last.
    last: Vec<Written>,
    /// The command that is running is part of the pass.
    wrote: bool,
    /// Moves were being recorded (Record armed with Record automation on) after the last command.
    recording: bool,
    /// Where the song was as the running command began, while a wheel is held in the pass: after a
    /// stop or a seek nothing else says how far it was held.
    left: Option<f64>,
    /// A move after the song looped was written before the take reported the loop: that report
    /// finds the new lap's moves, not the ones held through it.
    looped: bool,
    /// The undo key the pass last wrote under: what it holds up to a stop joins that step.
    key: Option<String>,
    /// Why what was held up to a switch of arrangements could not be written, for its warnings.
    failed: Option<String>,
}

/// What a pass last wrote of a parameter.
struct Written {
    target: Target,
    /// The curve written and where the song placed it: the song ticks of the curve's start and of the clip's.
    clip: (usize, i64, Tick),
    /// Ticks in the clip: of the last point that stays, of the last point written, and of the last
    /// move of the control, written or too small to be.
    stays: Tick,
    wrote: Tick,
    moved: Tick,
    /// The level last written, and as it was drawn in a curve of that output range.
    level: f32,
    drawn: f32,
    range: Scale,
    /// Played (the pitch wheel): held until it moves again, over other clips too.
    played: bool,
}

impl Take {
    pub(crate) fn end(&mut self) {
        self.pass = self.pass.wrapping_add(1);
        self.at = 0.0;
        self.last.clear();
        self.looped = false;
        self.key = None;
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

/// The playhead of the playing song: not while it counts in or waits for input.
fn playhead(s: &Session) -> Option<f64> {
    s.with_renderer(|r| (r.playing && r.leading() == loopcraft_audio::LeadIn::None).then(|| r.pos_ticks())).filter(|_| s.song_mode)
}

/// The automation clip of `target` that plays at song position `song`, where in it that is, and
/// the song ticks its curve and the clip start at (a clip split in two places its curve alike
/// twice): the one the renderer plays there (the last of its clips heard), else the last of them
/// unmuted.
fn placed(s: &Session, target: &Target, song: f64) -> Option<(usize, Tick, (i64, Tick))> {
    placed_clip(s, target, song).map(|(curve, at, place, _)| (curve, at, place))
}

/// [`placed`], with the playlist clip that places it: the one the renderer plays there, which
/// another placement of the same curve at the same start does not stand in for.
fn placed_clip(s: &Session, target: &Target, song: f64) -> Option<(usize, Tick, (i64, Tick), usize)> {
    let p = &s.project;
    let there = |c: &loopcraft_project::Clip| !c.muted && f64::from(c.start) <= song && song < f64::from(c.end());
    let of = |c: &loopcraft_project::Clip| matches!(c.source, ClipSource::Automation { index } if p.automation.get(index).is_some_and(|a| a.target == *target));
    let heard = loopcraft_audio::automation_clip_at(p, song, target).and_then(|(clip, _)| p.clips.iter().position(|c| std::ptr::eq(c, clip)));
    // (An empty curve plays nothing yet, and still takes the first point; one on a muted track, the last.)
    let i = heard
        .filter(|i| p.clips.get(*i).is_some_and(there))
        .or_else(|| p.clips.iter().rposition(|c| there(c) && of(c) && p.track_audible(c.track)))
        .or_else(|| p.clips.iter().rposition(|c| there(c) && of(c)))?;
    let c = p.clips.get(i)?;
    let ClipSource::Automation { index } = c.source else { return None };
    let at = (song - f64::from(c.start) + f64::from(c.offset)).min(f64::from(MAX_TICK)) as Tick;
    Some((index, at, (i64::from(c.start) - i64::from(c.offset), c.start), i))
}

/// Whether a clip of `target` on a track that plays lies at song position `song`: where a fader or a
/// linked controller is recorded (elsewhere it only moves its parameter).
fn on_air(s: &Session, target: &Target, song: f64) -> bool {
    placed_clip(s, target, song).is_some_and(|(.., clip)| s.project.clips.get(clip).is_some_and(|c| s.project.track_audible(c.track)))
}

/// The level of `target` the song plays at song position `song`: what the renderer reads there.
fn heard(s: &Session, target: &Target, song: f64) -> Option<f32> {
    loopcraft_audio::automation_clip_at(&s.project, song, target).map(|(_, level)| level)
}

/// `level` of `target` as the curve the song plays at `song` draws it, within that curve's output
/// range, if the curve does play it there: a level written into a curve that is not heard is none.
fn drawn(s: &Session, target: &Target, level: f32, song: f64) -> Option<f32> {
    let (curve, ..) = placed(s, target, song)?;
    let range = s.project.automation.get(curve)?.output_range();
    let drawn = range.units(range.level(level));
    heard(s, target, song).filter(|heard| (heard - drawn).abs() <= EPSILON).map(|_| drawn)
}

/// Before a key ends the wait for input: a wheel held at `amount` will be written where the take
/// opens, so the key starts at the pitch the take plays it back at. Nothing changes when the
/// wheel is not recorded, or would not be heard from its curve (every track locked, a muted
/// track): the wheel then bends the key itself. (Tried on the project, which is put back.)
pub(crate) fn expect_wheel(s: &mut Session, amount: f32) {
    if !(s.record.record_automation && s.live.armed && s.song_mode) {
        return;
    }
    let Some((target, level)) = played(s, "channel.bend", &json!({"amount": amount})) else { return };
    let index = s.channel;
    let song = s.with_renderer(|r| r.pos_ticks());
    let (project, view, take) = (s.project.clone(), s.view.clone(), std::mem::take(&mut s.live.automation));
    let before = project.automation_level(&target);
    let written = write(s, &target, level, before, song, (true, false)).is_ok();
    let drawn = if written { drawn(s, &target, level, song) } else { None };
    if drawn.is_some() {
        s.with_renderer(|r| r.bend_written(index, true));
    }
    (s.project, s.view, s.live.automation) = (project, view, take);
}

/// Why a wheel is not recorded where the only track free for its curve is not heard.
fn unheard() -> Error {
    Error::BadParam("the track free for its curve is muted".into())
}

/// What a keyboard played that the command does not keep in the project, as the level of the
/// target it is recorded into: the pitch wheel (`channel.bend`) as its channel's pitch, the
/// standing pitch and the bend together.
fn played(s: &Session, id: &str, p: &Value) -> Option<(Target, f32)> {
    if id != "channel.bend" {
        return None;
    }
    // A hosted instrument is handed the wheel itself: a channel's pitch never reaches it.
    let channel =
        s.project.channels.get(index(p, "channel", s.channel).ok()?).filter(|ch| ch.plugin.kind != loopcraft_project::PluginKind::HostedInstrument)?;
    let amount = num(p, "amount").filter(|a| a.is_finite()).unwrap_or(0.0).clamp(-1.0, 1.0) as f32;
    let target = Target::ChannelPitch { channel: channel.id };
    let units = channel.pitch + amount * f32::from(channel.settings.bend_range());
    let level = s.project.automation_scale(&target)?.level(units);
    Some((target, level))
}

/// Places a new curve of `target`, lying at `flat`, where none of its clips plays at song position
/// `song`: from the start of that bar (or the end of a clip of the target ending in it; for a
/// control still `held`, the end of the target's last clip before it, however far back) up to the
/// target's next clip, else to the end of the song or of that bar.
fn open(s: &mut Session, target: &Target, flat: f32, song: f64, held: bool) -> Result<()> {
    let p = &s.project;
    let at = song.clamp(0.0, f64::from(MAX_TICK)) as Tick;
    let theirs =
        || p.clips.iter().filter(|c| matches!(c.source, ClipSource::Automation { index } if p.automation.get(index).is_some_and(|a| a.target == *target)));
    let bars = p.bars();
    let ended = theirs().map(loopcraft_project::Clip::end).filter(|end| *end <= at).max();
    let from = if held { ended.unwrap_or_else(|| bars.floor(at)) } else { ended.map_or(bars.floor(at), |end| end.max(bars.floor(at))) };
    let to = theirs().map(|c| c.start).filter(|start| *start > at).min().unwrap_or_else(|| bars.ceil(p.song_len()).max(bars.ceil(at.saturating_add(1))));
    let len = to.saturating_sub(from).max(1);
    let (curves, clips) = (s.project.automation.len(), s.project.clips.len());
    let made = automation_add(s, &json!({"target": target, "points": [[0, flat], [len, flat]]}))?;
    let track = free_track(&s.project);
    let placing = if s.project.track_audible(track) { Ok(()) } else { Err(unheard()) };
    let placing = placing.and_then(|()| playlist_add_clip(s, &json!({"automation": made["automation"], "track": track, "start": from, "len": len})));
    if placing.is_err() {
        // A curve that cannot be placed (every track is locked) is not left behind unplayed.
        let p = s.edit();
        p.clips.truncate(clips);
        p.automation.truncate(curves);
    }
    placing.map(drop)
}

/// The curve playlist clip `clip` plays, given to that clip alone first when another clip plays
/// the same curve over any of its ticks from `from` up to `to`: what is held there is held in this clip only.
fn own(s: &mut Session, clip: usize, (from, to): (Tick, Tick)) -> Result<usize> {
    let p = &s.project;
    let gone = || Error::NotFound("the automation clip is gone".into());
    let source = p.clips.get(clip).ok_or_else(gone)?.source.clone();
    let ClipSource::Automation { index } = source else { return Err(gone()) };
    // (Another arrangement's placements play it too: `all_clips` lists this one's first.)
    let shared = p.all_clips().enumerate().any(|(i, c)| i != clip && c.source == source && c.offset < to && from < c.offset.saturating_add(c.len));
    if !shared {
        return Ok(index);
    }
    let copy = p.automation.get(index).cloned().ok_or_else(gone)?;
    let p = s.edit();
    p.automation.push(copy);
    let own = p.automation.len() - 1;
    if let Some(c) = p.clips.get_mut(clip) {
        c.source = ClipSource::Automation { index: own };
    }
    Ok(own)
}

/// Holds curve `curve` where it plays `level` from its tick `from` up to `to`, leaving it as it was before
/// `from` and, unless `newest` takes its place, from `to` on.
fn hold(s: &mut Session, curve: usize, (from, to): (Tick, Tick), level: f32, newest: Option<AutoPoint>) -> Result<()> {
    let clip = s.project.automation.get(curve).ok_or_else(|| Error::NotFound("the automation clip is gone".into()))?;
    let level = clip.output_range().level(level);
    let has = |tick: Tick| clip.points.iter().any(|pt| pt.tick == tick);
    let left = from.checked_sub(1).filter(|tick| !has(*tick)).map(|tick| AutoPoint::at(tick, clip.curve_at(f64::from(tick)).unwrap_or(level)));
    // (Past the curve's last point nothing is kept: the curve is no longer for it.)
    let there = || clip.points.iter().find(|pt| pt.tick == to).copied();
    let right = clip.points.iter().any(|pt| pt.tick >= to).then(|| there().unwrap_or_else(|| AutoPoint::at(to, clip.curve_at(f64::from(to)).unwrap_or(level))));
    let held = AutoPoint { mode: CurveMode::Hold, ..AutoPoint::at(from, level) };
    let lo = left.as_ref().map_or(from, |pt| pt.tick);
    let points = points_mut(s, curve)?;
    let new: Vec<AutoPoint> = left.into_iter().chain([held]).chain(newest.or(right).filter(|pt| pt.tick > from)).collect();
    splice(points, lo, to, new).map(drop)
}

/// A played control held at `level` since song tick `since`, where it was last written, moving
/// at song position `song` where another clip of `target` plays, or none: every clip of the
/// target that plays in between holds that level there, and the bars between without one are
/// given one ([`open`]). The clip that plays at `song` is left to [`write`].
fn carry(s: &mut Session, target: &Target, level: f32, since: i64, song: f64) -> Result<()> {
    // Bounded, as a song is: a hold over more placements than this is refused, not cut short.
    const MOST: usize = 4096;
    let end = song.clamp(0.0, f64::from(MAX_TICK)) as Tick;
    let mut at = Tick::try_from(since.saturating_add(1).max(0)).unwrap_or(end).min(end);
    for step in 0..=MOST {
        if at >= end {
            break;
        }
        if step == MOST {
            return Err(Error::BadParam(format!("the held level was carried over the first {MOST} placements only")));
        }
        let Some((_, _, place, clip)) = placed_clip(s, target, f64::from(at)) else {
            let clips = s.project.clips.len();
            open(s, target, level, f64::from(at), true)?;
            if s.project.clips.len() == clips || placed(s, target, f64::from(at)).is_none() {
                break;
            }
            continue;
        };
        let Some(over) = s.project.clips.get(clip).map(loopcraft_project::Clip::end).filter(|over| *over > at) else { break };
        // Up to where another clip of the target starts inside it, which may be heard from there.
        let theirs = |c: &&loopcraft_project::Clip| {
            !c.muted && matches!(c.source, ClipSource::Automation { index } if s.project.automation.get(index).is_some_and(|a| a.target == *target))
        };
        let over = s.project.clips.iter().filter(theirs).map(|c| c.start).filter(|start| *start > at && *start < over).min().unwrap_or(over);
        if over > end {
            // The clip the move is in.
            break;
        }
        let origin = place.0;
        let local = |tick: Tick| Tick::try_from(i64::from(tick) - origin).unwrap_or(0);
        let curve = own(s, clip, (local(at), local(over)))?;
        hold(s, curve, (local(at), local(over)), level, None)?;
        at = over;
    }
    Ok(())
}

/// The pass ends at song position `song`: each wheel still held holds the level it was last written at up to there, over the clips and bars it
/// crossed since ([`carry`]) and in the clip that plays there ([`hold`]). Answers whether it wrote.
fn flush(s: &mut Session, song: f64) -> Result<bool> {
    let held: Vec<_> =
        s.live.automation.last.iter().filter(|w| w.played).map(|w| (w.target.clone(), w.level, w.clip, w.clip.1.saturating_add(i64::from(w.wrote)))).collect();
    let mut wrote = false;
    for (target, level, clip_at, since) in held {
        if since >= song as i64 {
            continue;
        }
        if placed(s, &target, song).map(|(curve, _, (origin, start))| (curve, origin, start)) != Some(clip_at) {
            carry(s, &target, level, since, song)?;
        }
        if let Some((_, at, place, clip)) = placed_clip(s, &target, song) {
            let from = Tick::try_from(since.saturating_add(1).max(i64::from(place.1)) - place.0).unwrap_or(at).min(at);
            // (A clip that only starts here has played nothing of the hold.)
            if from < at {
                let curve = own(s, clip, (from, at.saturating_add(1)))?;
                hold(s, curve, (from, at), level, None)?;
            }
        }
        wrote = true;
    }
    Ok(wrote)
}

/// Writes `level` of `target` into the target's automation clip at song position `song`, thinned
/// (see the module notes). A target without a clip is given one, lying where the parameter stood
/// (`before`, else `level`). Answers whether a point was written: not while the level has not
/// changed enough, and not where none of the target's clips plays, unless it was `played` (the
/// pitch wheel): that is given a clip there ([`open`]), and the level it was held
/// at since its last write in another clip is carried up to the move ([`carry`]). A level `at_rest` (the
/// pitch wheel let back to its middle) is written however near the last it is.
fn write(s: &mut Session, target: &Target, level: f32, before: Option<f32>, song: f64, (played, at_rest): (bool, bool)) -> Result<bool> {
    let level = level.clamp(0.0, 1.0);
    let flat = before.unwrap_or(level).clamp(0.0, 1.0);
    if !s.project.automation.iter().any(|a| a.target == *target) {
        // A new curve goes on a track that plays (on a muted one it could not take the move) and takes it.
        let (track, curves) = (free_track(&s.project), s.project.automation.len());
        let fits = fits_track(&s.project, track, &ClipSource::Automation { index: curves });
        if !s.project.track_audible(track) || fits.is_err() {
            // (A wheel that is not recorded says why.)
            return if played { Err(fits.err().unwrap_or_else(unheard)) } else { Ok(false) };
        }
        // (Flat, and as long as `automation.add` makes a new clip.) A curve it could not place is not kept.
        if let Err(error) = automation_add(s, &json!({"target": target, "place": true})) {
            s.edit().automation.truncate(curves);
            return Err(error);
        }
        if let Some(points) = s.edit().automation.last_mut().map(|clip| &mut clip.points) {
            points.iter_mut().for_each(|point| point.value = flat);
        }
    }
    // A fader or a linked controller moved where no clip of its parameter is heard only moves it.
    if !played && !on_air(s, target, song) {
        return Ok(false);
    }
    let held = s.live.automation.last.iter().find(|w| w.target == *target).map(|w| (w.level, w.clip, w.clip.1.saturating_add(i64::from(w.wrote))));
    // A control held since it was last written, in another clip of the target: every clip and bar
    // between plays the level it was held at, up to the move.
    let carried = held.filter(|(_, clip, _)| played && placed(s, target, song).map(|(curve, _, (origin, start))| (curve, origin, start)) != Some(*clip));
    if let Some((level, _, since)) = carried {
        carry(s, target, level, since, song)?;
    }
    if played && placed(s, target, song).is_none() {
        // (A wheel still held since its last clip ended goes on at the level it was held at, from there.)
        let held = held.map(|(level, ..)| level);
        open(s, target, held.unwrap_or(flat), song, held.is_some())?;
    }
    if let Some((.., since)) = carried
        && let Some((_, at, place, clip)) = placed_clip(s, target, song)
    {
        // (What this clip plays of a curve another clip plays too is this clip's alone from here.)
        let from = Tick::try_from(since.saturating_add(1).max(i64::from(place.1)) - place.0).unwrap_or(at).min(at);
        own(s, clip, (from, at.saturating_add(1)))?;
    }
    // What this placement plays of a curve another placement plays too is made its own before
    // anything is written there: the move is heard where it was made, not again in the other.
    if let Some((_, at, _, clip)) = placed_clip(s, target, song) {
        own(s, clip, (at.saturating_sub(1), MAX_TICK))?;
    }
    let Some((clip, at, (origin, start))) = placed(s, target, song) else { return Ok(false) };
    let clip_at = (clip, origin, start);
    // What is drawn: the curve's output range makes the level of it.
    let range = s.project.automation.get(clip).ok_or_else(|| missing("automation clip", clip))?.output_range();
    let drawn = range.level(level);
    let take = &mut s.live.automation;
    if song < take.at {
        take.end();
    }
    take.at = song;
    let known = take.last.iter().position(|w| w.target == *target);
    // (What another curve of the target, or another placement of it, was last written says nothing of this one.)
    let last = known.and_then(|i| take.last.get_mut(i)).filter(|w| (w.clip, w.range) == (clip_at, range) && w.stays <= at);
    if let Some(w) = last.filter(|w| (w.drawn - drawn).abs() <= EPSILON && !(at_rest && w.drawn != drawn)) {
        // (A small move after the control held still leaves the hold standing up to the next move written.)
        if at.saturating_sub(w.moved) < STEP {
            w.moved = at;
        }
        return Ok(false);
    }
    let last = known.and_then(|i| take.last.get(i)).filter(|w| (w.clip, w.range) == (clip_at, range) && w.stays <= at).map(|w| (w.stays, w.wrote, w.moved));
    let held = s.project.automation.get(clip).and_then(|a| a.curve_at(f64::from(at))).unwrap_or(drawn);
    // The newest point holds its level, as the control does, until the curve's next point.
    let newest = AutoPoint { mode: CurveMode::Hold, ..AutoPoint::at(at, drawn) };
    // Held into this clip from another: it holds that level from where it comes in.
    let came_in = carried.filter(|_| last.is_none()).and_then(|(level, _, since)| {
        let from = Tick::try_from(since.saturating_add(1).max(i64::from(start)) - origin).ok()?;
        (from < at).then_some((from, level))
    });
    if let Some((from, level)) = came_in {
        hold(s, clip, (from, at), level, Some(newest))?;
    }
    let points = points_mut(s, clip)?;
    let stays = match last {
        _ if came_in.is_some() => at,
        // The control held still (it sent nothing) since its last point: that level holds right up to the move.
        Some((_, wrote, moved)) if at.saturating_sub(moved) >= STEP => {
            splice(points, wrote.saturating_add(1).min(at), at, vec![newest])?;
            at
        }
        // A straight line from the last point that stays to here, over what the curve held between
        // them and over the point that followed the hand since.
        Some((stays, ..)) => {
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
    let written = Written { target: target.clone(), clip: clip_at, stays, wrote: at, moved: at, level, drawn, range, played };
    if let Some(entry) = known.and_then(|i| take.last.get_mut(i)) {
        *entry = written;
    } else if take.last.len() < MAX_TAKES {
        take.last.push(written);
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
    Ok(json!({"recorded": write(s, &target, level, standing().ok(), song, (false, false))?}))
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

/// Runs before every command: notes where the song is while a wheel is held in the pass ([`Take::left`]).
/// A command that puts another arrangement in the playlist ends the pass first: what a wheel
/// was held at is written into the arrangement it was heard in, in the command's own step.
pub(crate) fn leaving(s: &mut Session, id: &str, p: &Value) {
    let left = if s.live.automation.last.iter().any(|w| w.played) { playhead(s) } else { None };
    if !crate::arrangements::switches(s, id, p) {
        s.live.automation.left = left;
        return;
    }
    if let Some(song) = left
        && let Err(e) = flush_whole(s, song)
    {
        s.live.automation.failed = Some(e);
    }
    s.live.automation.end();
    s.live.automation.left = None;
}

/// [`flush`], all of the holds or none: a failed one leaves nothing of those before it.
fn flush_whole(s: &mut Session, song: f64) -> std::result::Result<bool, String> {
    let kept = s.project.clone();
    flush(s, song).map_err(|e| {
        s.project = kept;
        format!("the held level was not recorded up to its end: {e}")
    })
}

/// The song looped at tick `to` while it was recorded: each wheel held off its middle holds its level
/// up to there and, when the pass goes `on` from a tick, from that tick in the next lap, in the same
/// step. (One at rest leaves the next lap the curve it plays.) All of it is written or none.
fn wrap(s: &mut Session, to: f64, on: Option<f64>) -> std::result::Result<bool, String> {
    let kept = s.project.clone();
    let standing = |w: &Written| kept.automation_level(&w.target);
    s.live.automation.last.retain(|w| w.played && standing(w) != Some(w.level));
    let held: Vec<_> = s.live.automation.last.iter().map(|w| (w.target.clone(), w.level, standing(w))).collect();
    let flushed = flush_whole(s, to);
    let take = &mut s.live.automation;
    take.last.clear();
    take.at = 0.0;
    let wrote = flushed?;
    let Some(from) = on else { return Ok(wrote) };
    for (target, level, before) in held {
        if let Err(e) = write(s, &target, level, before, from, (true, false)) {
            s.project = kept;
            s.live.automation.last.clear();
            return Err(format!("the held level was not recorded into the next lap: {e}"));
        }
    }
    Ok(wrote)
}

/// Runs after every command, with the project as it was `before`. A parameter that the command
/// set is recorded into its curve when automation is being recorded; the editor and the clip
/// properties follow their clips when clips were added or removed; a move of the transport ends
/// the pass. Answers the undo key of the pass when the command wrote to a curve: everything a
/// pass writes, with the moves that were recorded, is one step. Also answers why a move could not
/// be recorded (every track is locked), for the command's warnings.
pub(crate) fn follow(s: &mut Session, id: &str, p: &Value, before: &Arc<Project>) -> (Option<String>, Vec<String>) {
    let mut failed: Vec<String> = s.live.automation.failed.take().into_iter().collect();
    resize_placements(s, id, p, before);
    // The transport moved (a clock's tempo does not move it, nor does the mode it is in already): the pass ends.
    let clocked = id == "controller.clock" && p["message"] != "tempo";
    let moved =
        clocked || matches!(id, "transport.play" | "transport.stop" | "transport.toggle" | "transport.seek") || (id == "transport.mode" && !s.song_mode);
    // So it does when recording stops (Record disarmed, or Record automation off): a level held
    // then is not carried over what played meanwhile by the next move recorded.
    let recording = s.record.record_automation && s.live.armed;
    let off = std::mem::replace(&mut s.live.automation.recording, recording) && !recording;
    let left = s.live.automation.left.take();
    // The renderer stopped by itself (a Stop marker): the take's end says where the song was.
    let closed = num(p, "to").filter(|to| id == "record.pass" && s.song_mode && to.is_finite() && !s.with_renderer(|r| r.playing));
    let left = left.or(closed);
    // The song looped: the take says where it left and where it went on.
    let looped = num(p, "to").zip(num(p, "from")).filter(|(to, from)| to.is_finite() && from.is_finite());
    let looped = looped.filter(|_| id == "record.pass" && s.song_mode && p.get("seek").and_then(as_flag) != Some(true));
    // (What moved in the new lap already is held there.)
    let looped = looped.filter(|_| !std::mem::take(&mut s.live.automation.looped));
    // An undo or redo into another arrangement, or the current one deleted: its clips are not those written.
    let gone = before.arrangement != s.project.arrangement && matches!(id, "edit.undo" | "edit.redo") || crate::arrangements::removes_current(before, id, p);
    let mut flushed = None;
    if let Some((to, from)) = looped {
        // (With Loop record off, the take ends here.)
        match wrap(s, to, recording.then_some(from)) {
            Ok(true) => flushed = Some(s.live.automation.key.clone()),
            Ok(false) => {}
            Err(e) => failed.push(e),
        }
        if off {
            s.live.automation.end();
        }
    } else if moved || off || gone || closed.is_some() {
        // A wheel still held when it ends holds its level up to there, in the pass's step: ended by
        // the transport, by Record or Record automation going off, or by a take closing. (An undo
        // that takes recording back writes nothing into the project it puts back.)
        let stops = moved || matches!(id, "transport.record" | "options.recordAutomation" | "record.pass");
        if let Some(song) = left.filter(|_| stops) {
            match flush_whole(s, song) {
                Ok(true) => flushed = Some(s.live.automation.key.clone()),
                Ok(false) => {}
                Err(e) => failed.push(e),
            }
        }
        s.live.automation.end();
    }
    if before.automation.len() != s.project.automation.len() {
        let (project, state) = (&s.project, &mut s.view.automation);
        let deleted = p.get("automation").and_then(crate::commands::whole).filter(|_| id == "automation.remove");
        for shown in [&mut state.clip, &mut state.props] {
            // (A clip the project did not have before is one the command made and opened itself.)
            *shown = shown.and_then(|i| match before.automation.get(i) {
                Some(_) if deleted == Some(i) => None,
                Some(_) if deleted.is_some_and(|gone| gone < i) => Some(i - 1),
                Some(_) if deleted.is_some() => Some(i),
                Some(clip) => {
                    // Clips stay in order, so of several alike it is still the same one along.
                    let alike = before.automation[..i].iter().filter(|other| *other == clip).count();
                    project.automation.iter().enumerate().filter(|(_, now)| *now == clip).nth(alike).map(|(at, _)| at)
                }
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
        let mut levels: Vec<(Target, f32, bool)> = targets.into_iter().filter_map(|t| Some((t.clone(), s.project.automation_level(&t)?, false))).collect();
        levels.extend(played(s, id, p).map(|(target, level)| (target, level, true)));
        // The pitch wheel let go: its middle is written, however small the last bend was.
        let at_rest = id == "channel.bend" && num(p, "amount").filter(|a| a.is_finite()).unwrap_or(0.0) == 0.0;
        let looped = !levels.is_empty() && song < s.live.automation.at;
        for (target, level, played) in levels {
            // A curve that cannot be written (it is full of points) never takes the move back with it, and a
            // move too small for a point of its own still belongs to the pass; a fader or a linked controller
            // moved where none of the target's clips plays only moves the parameter.
            // A write that fails leaves nothing of itself (a carry it made on the way included);
            // the command's own change stays.
            let (kept, curves) = (s.project.clone(), s.project.automation.len());
            let written = write(s, &target, level, before.automation_level(&target), song, (played, played && at_rest));
            if let Err(e) = &written {
                s.project = kept;
                failed.push(format!("the move was not recorded: {e}"));
            }
            let wrote = written.as_ref().is_ok_and(|wrote| *wrote);
            let written = written.is_ok();
            if played || wrote || (written && (curves != s.project.automation.len() || on_air(s, &target, song))) {
                s.live.automation.wrote = true;
            }
            // The wheel is heard once, not on top of the curve it writes: over the stored pitch while
            // the curve the song plays there has the bend, and for as long as it is held.
            if let (Target::ChannelPitch { channel }, "channel.bend") = (&target, id)
                && let Some(index) = s.project.channels.iter().position(|ch| ch.id == *channel)
            {
                let drawn = if written { drawn(s, &target, level, song) } else { None };
                s.with_renderer(|r| r.bend_written(index, drawn.is_some()));
            }
        }
        s.live.automation.looped |= looped;
    }
    let take = &mut s.live.automation;
    let (wrote, pass) = (std::mem::take(&mut take.wrote), take.pass);
    // Played along with a take of notes, the pass is part of the take's step.
    let key = wrote.then(|| s.live.take_key().map_or_else(|| format!("automation.record:{pass}"), str::to_owned));
    if key.is_some() {
        s.live.automation.key.clone_from(&key);
    }
    // What a stop held up to there is part of the step the pass wrote last.
    (flushed.map_or(key, |last| last.or_else(|| Some(format!("automation.record:{pass}")))), failed)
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

    /// A tempo clip, `alike` clips made on one control (the same until one is drawn in) and a
    /// tempo clip, with the editor and the properties on clip `open`.
    fn alike_clips(alike: usize, open: usize) -> Session {
        let mut s = Session::default();
        run(&mut s, "automation.add", json!({"target": {"type": "tempo"}}));
        for _ in 0..alike {
            run(&mut s, "automation.add", json!({"target": {"type": "channel-volume", "channel": 1}}));
        }
        run(&mut s, "automation.add", json!({"target": {"type": "tempo"}}));
        assert!(s.project.automation[1..=alike].iter().all(|clip| *clip == s.project.automation[1]));
        run(&mut s, "automation.edit", json!({"automation": open}));
        run(&mut s, "automation.props", json!({"automation": open}));
        s
    }

    fn shown(s: &Session) -> (Option<usize>, Option<usize>) {
        (s.view.automation.clip, s.view.automation.props)
    }

    #[test]
    fn the_editor_stays_on_its_own_clip_of_several_alike_when_another_goes() {
        let mut s = alike_clips(2, 2);
        // A clip after it goes: it stays where it is.
        run(&mut s, "automation.remove", json!({"automation": 3}));
        assert_eq!(shown(&s), (Some(2), Some(2)));
        // A clip before it goes: it moves up one, not onto the clip like it.
        run(&mut s, "automation.remove", json!({"automation": 0}));
        assert_eq!(shown(&s), (Some(1), Some(1)));
        // The deleted clip comes back before it: it moves down again.
        run(&mut s, "edit.undo", json!({}));
        assert_eq!(shown(&s), (Some(2), Some(2)));
        // So a drawing in the editor lands in the clip that was opened.
        run(&mut s, "automation.draw", json!({"points": [[0, 0.1], [96, 0.9]]}));
        assert!(s.project.automation[2].points.iter().any(|point| point.value == 0.9));
        assert!(s.project.automation[1].points.iter().all(|point| point.value != 0.9));
    }

    #[test]
    fn the_editor_keeps_its_clip_when_one_just_like_it_is_deleted_and_closes_when_its_own_is() {
        // The middle one of three alike, and the first of them goes.
        let mut s = alike_clips(3, 2);
        run(&mut s, "automation.remove", json!({"automation": 1}));
        assert_eq!(shown(&s), (Some(1), Some(1)));
        // The last of them goes.
        run(&mut s, "automation.remove", json!({"automation": 2}));
        assert_eq!(shown(&s), (Some(1), Some(1)));
        // Its own goes, with one like it still there: that one was not opened.
        let mut s = alike_clips(2, 1);
        run(&mut s, "automation.remove", json!({"automation": 1}));
        assert_eq!(shown(&s), (None, None));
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

    #[test]
    fn a_keyboards_wheels_played_while_recording_write_their_curves() {
        let mut s = Session::default();
        run(&mut s, "playlist.addClip", json!({"pattern": 0, "track": 0, "start": 0}));
        run(&mut s, "playlist.setClip", json!({"clip": 0, "len": 4 * 384}));
        run(&mut s, "transport.mode", json!({"mode": "song"}));
        run(&mut s, "channel.settings", json!({"channel": 0, "bend_range": 12}));
        run(&mut s, "options.recordAutomation", json!({}));
        let mut block = vec![0.0f32; 2 * 4800];
        let mut play = |s: &Session, blocks: usize| (0..blocks).for_each(|_| s.with_renderer(|r| r.render(&mut block)));
        let wheel = |s: &mut Session, amount: Value| {
            run(s, "channel.bend", json!({"channel": 0, "amount": amount, "drag": "wheel"}));
            s.with_renderer(|r| r.pos_ticks())
        };
        // Bent while Record is not armed, the wheel is only heard.
        run(&mut s, "transport.play", json!({}));
        play(&s, 2);
        wheel(&mut s, json!(0.5));
        assert!(s.project.automation.is_empty());
        run(&mut s, "transport.stop", json!({}));

        // Armed and playing, the wheel writes its channel's pitch: half of a 12-semitone range is
        // 6 semitones of the curve's 48 either way, back to the middle when it is let go.
        run(&mut s, "transport.record", json!({"on": true}));
        run(&mut s, "transport.play", json!({}));
        play(&s, 4);
        let steps = s.history().0.len();
        let up = wheel(&mut s, json!(0.5));
        play(&s, 6);
        let back = wheel(&mut s, json!(0));
        let pitch = Target::ChannelPitch { channel: 1 };
        let auto = s.project.automation[0].clone();
        assert_eq!((auto.target.clone(), s.project.channels[0].pitch), (pitch.clone(), 0.0), "the channel's own pitch is left");
        let at = |tick: f64| auto.curve_at(tick).unwrap();
        assert!(close(at(up - 2.0), 0.5) && close(at(up.floor()), 0.5625) && close(at(back.floor()), 0.5), "{:?}", auto.points);
        // Out of range or no number: the wheel's stop, or its middle. A channel that is not there writes nothing.
        let now = |s: &Session, target: &Target, tick: f64| s.project.automation.iter().find(|a| a.target == *target).and_then(|a| a.curve_at(tick.floor()));
        play(&s, 2);
        let stop = wheel(&mut s, json!(7));
        assert!(close(now(&s, &pitch, stop).unwrap(), 0.625));
        play(&s, 2);
        let middle = wheel(&mut s, json!("up"));
        assert!(close(now(&s, &pitch, middle).unwrap(), 0.5));
        let written = s.project.automation.clone();
        run(&mut s, "channel.bend", json!({"channel": 99, "amount": 1}));
        assert_eq!(s.project.automation, written);

        // The mod wheel moves what it is linked to, and that is written too, in the same pass.
        run(&mut s, "options.midiRemote", json!({}));
        let decay = Target::ChannelParam { channel: 1, param: drum::DECAY };
        run(&mut s, "controller.link", json!({"target": decay, "cc": 1, "channel": 0}));
        play(&s, 2);
        let steps_linked = s.history().0.len();
        run(&mut s, "controller.input", json!({"cc": 1, "channel": 0, "value": 1}));
        let tick = s.with_renderer(|r| r.pos_ticks());
        assert!(close(now(&s, &decay, tick).unwrap(), 1.0));
        assert_eq!(s.history().0.len(), steps_linked + 1, "one step: the pass after the link");
        // An unlinked controller writes nothing.
        run(&mut s, "controller.input", json!({"cc": 2, "channel": 0, "value": 1}));
        assert_eq!(s.project.automation.len(), 2);

        // The pass is undone in one step: the link's own step is left, then the wheel's pass.
        run(&mut s, "edit.undo", json!({}));
        assert!(s.project.automation.iter().all(|a| a.target != decay) && s.project.controllers.len() == 1);
        run(&mut s, "edit.undo", json!({}));
        run(&mut s, "edit.undo", json!({}));
        assert!(s.project.automation.is_empty());
        assert_eq!(s.history().0.len(), steps);
    }

    #[test]
    fn the_wheel_stays_live_where_the_song_does_not_play_the_curve_it_writes() {
        let mut s = Session::default();
        run(&mut s, "channel.add", json!({"kind": "fm"}));
        let ch = s.channel;
        let id = s.project.channels[ch].id;
        run(&mut s, "channel.param", json!({"param": "amount", "value": 0.0}));
        run(&mut s, "channel.settings", json!({"bend_range": 12}));
        run(&mut s, "playlist.addClip", json!({"pattern": 0, "track": 0, "start": 0}));
        run(&mut s, "playlist.setClip", json!({"clip": 0, "len": 16 * 384}));
        // The channel's pitch curve lies over the song on a muted track: the song never plays it.
        let pitch = Target::ChannelPitch { channel: id };
        let project = s.edit();
        project.automation.push(AutomationClip { target: pitch.clone(), points: vec![AutoPoint::at(0, 0.5)], ..AutomationClip::default() });
        let source = ClipSource::Automation { index: project.automation.len() - 1 };
        project.clips.push(loopcraft_project::Clip { track: 1, start: 0, len: 16 * 384, offset: 0, source, muted: false, group: 0, audio: Default::default() });
        project.tracks[1].muted = true;
        run(&mut s, "transport.mode", json!({"mode": "song"}));
        run(&mut s, "options.recordAutomation", json!({}));
        run(&mut s, "transport.record", json!({"on": true}));
        run(&mut s, "transport.play", json!({}));
        let hz = |s: &Session| {
            s.with_renderer(|r| {
                let mut out = vec![0.0; 44032];
                out.chunks_mut(512).for_each(|block| r.render(block));
                let left: Vec<f32> = out.iter().step_by(2).skip(2205).copied().collect();
                left.windows(2).filter(|w| w[0] < 0.0 && w[1] >= 0.0).count() as f32 * r.sample_rate() / left.len() as f32
            })
        };
        run(&mut s, "channel.noteOn", json!({"channel": ch, "key": 69, "vel": 1.0}));
        let still = hz(&s);
        // All the way up: the curve is written, and the bend is still heard, from the wheel.
        run(&mut s, "channel.bend", json!({"channel": ch, "amount": 1}));
        let tick = s.with_renderer(|r| r.pos_ticks()).floor();
        assert!(s.project.automation[0].curve_at(tick).is_some_and(|level| level > 0.5));
        let bent = hz(&s);
        assert!(bent > still * 1.9 && bent < still * 2.1, "{still} {bent}");
    }

    #[test]
    fn a_wheel_moved_through_a_take_of_notes_is_undone_with_it() {
        let mut s = Session::default();
        run(&mut s, "playlist.addClip", json!({"pattern": 0, "track": 0, "start": 0}));
        run(&mut s, "playlist.setClip", json!({"clip": 0, "len": 4 * 384}));
        run(&mut s, "transport.mode", json!({"mode": "song"}));
        run(&mut s, "options.recordAutomation", json!({}));
        run(&mut s, "transport.record", json!({"on": true}));
        run(&mut s, "transport.play", json!({}));
        let mut block = vec![0.0f32; 2 * 4800];
        let mut play = |s: &Session| (0..2).for_each(|_| s.with_renderer(|r| r.render(&mut block)));
        play(&s);
        let (steps, project) = (s.history().0.len(), s.project.clone());
        // A bend, a note let go, the wheel back to the middle: one take.
        run(&mut s, "record.pass", json!({"from": 0, "drag": "take"}));
        run(&mut s, "channel.bend", json!({"channel": 0, "amount": 0.5}));
        play(&s);
        run(&mut s, "record.pass", json!({"key": 60, "start": 0, "len": 48, "drag": "take"}));
        play(&s);
        run(&mut s, "channel.bend", json!({"channel": 0, "amount": 0}));
        assert!(!s.project.automation.is_empty() && s.project.patterns[0].notes.values().any(|notes| !notes.is_empty()));
        run(&mut s, "edit.undo", json!({}));
        assert_eq!((s.history().0.len(), &s.project), (steps, &project));
    }

    /// Records automation over a song of eight bars of pattern 0, playing from its start.
    fn record_song(s: &mut Session) {
        run(s, "playlist.addClip", json!({"pattern": 0, "track": 0, "start": 0}));
        run(s, "playlist.setClip", json!({"clip": s.project.clips.len() - 1, "len": 8 * 384}));
        run(s, "transport.mode", json!({"mode": "song"}));
        run(s, "options.recordAutomation", json!({}));
        run(s, "transport.record", json!({"on": true}));
        run(s, "transport.play", json!({}));
    }

    fn play_to(s: &Session, tick: f64) {
        let mut block = vec![0.0f32; 2 * 256];
        s.with_renderer(|r| {
            for _ in 0..100_000 {
                if r.pos_ticks() >= tick {
                    break;
                }
                r.render(&mut block);
            }
        });
    }

    /// A clip of `target` lying at the middle over the first bar.
    fn first_bar(s: &mut Session, target: &Target) {
        run(s, "automation.add", json!({"target": target, "points": [[0, 0.5], [384, 0.5]]}));
        run(s, "playlist.addClip", json!({"automation": s.project.automation.len() - 1, "track": 1, "start": 0, "len": 384}));
    }

    #[test]
    fn the_wheel_moved_past_the_clips_of_its_curve_is_still_written() {
        let mut s = Session::default();
        let pitch = Target::ChannelPitch { channel: s.project.channels[0].id };
        first_bar(&mut s, &pitch);
        let first = s.project.automation[0].clone();
        record_song(&mut s);
        play_to(&s, 1.5 * 384.0);
        run(&mut s, "channel.bend", json!({"channel": 0, "amount": 1}));
        let tick = s.with_renderer(|r| r.pos_ticks());
        // The song plays the bend there, and the first bar as it was.
        assert!(heard(&s, &pitch, tick).is_some_and(|level| level > 0.5));
        assert!(heard(&s, &pitch, 100.0).is_some_and(|level| close(level, 0.5)));
        assert_eq!(s.project.automation[0], first);
    }

    #[test]
    fn the_first_move_into_each_clip_of_a_curve_is_written() {
        let mut s = Session::default();
        run(&mut s, "channel.settings", json!({"bend_range": 12}));
        let pitch = Target::ChannelPitch { channel: s.project.channels[0].id };
        first_bar(&mut s, &pitch);
        record_song(&mut s);
        play_to(&s, 48.0);
        run(&mut s, "channel.bend", json!({"channel": 0, "amount": 1}));
        // In the next bar, a clip of its own, nearly where the wheel was: that clip still bends.
        play_to(&s, 1.5 * 384.0);
        run(&mut s, "channel.bend", json!({"channel": 0, "amount": 0.99}));
        let tick = s.with_renderer(|r| r.pos_ticks());
        assert_eq!(s.project.automation.len(), 2);
        assert!(heard(&s, &pitch, tick).is_some_and(|level| close(level, 0.5 + 0.99 * 12.0 / 96.0)), "{:?}", heard(&s, &pitch, tick));
    }

    #[test]
    fn the_wheel_writes_the_curve_the_song_plays_where_clips_overlap() {
        let mut s = Session::default();
        run(&mut s, "channel.settings", json!({"bend_range": 12}));
        let pitch = Target::ChannelPitch { channel: s.project.channels[0].id };
        first_bar(&mut s, &pitch);
        // A second curve over the same bar, lower: the song plays the later clip.
        run(&mut s, "automation.add", json!({"target": pitch, "points": [[0, 0.25], [384, 0.25]]}));
        run(&mut s, "playlist.addClip", json!({"automation": 1, "track": 2, "start": 0, "len": 384}));
        record_song(&mut s);
        play_to(&s, 96.0);
        run(&mut s, "channel.bend", json!({"channel": 0, "amount": 1}));
        let tick = s.with_renderer(|r| r.pos_ticks());
        assert!(heard(&s, &pitch, tick).is_some_and(|level| close(level, 0.625)), "{:?}", heard(&s, &pitch, tick));
    }

    #[test]
    fn a_move_that_cannot_be_placed_leaves_nothing_of_its_carry_behind() {
        let mut s = Session::default();
        run(&mut s, "channel.settings", json!({"bend_range": 12}));
        let pitch = Target::ChannelPitch { channel: s.project.channels[0].id };
        first_bar(&mut s, &pitch);
        record_song(&mut s);
        play_to(&s, 48.0);
        run(&mut s, "channel.bend", json!({"channel": 0, "amount": 1}));
        for track in 0..s.project.tracks.len() {
            run(&mut s, "playlist.track", json!({"track": track, "locked": true}));
        }
        let (curves, clips) = (s.project.automation.clone(), s.project.clips.clone());
        // Held into bar 2, which has no clip and no free track to place one on.
        play_to(&s, 1.5 * 384.0);
        let moved = run(&mut s, "channel.bend", json!({"channel": 0, "amount": 0.5}));
        assert!(moved["warnings"].as_array().is_some_and(|w| !w.is_empty()), "{moved}");
        assert_eq!((&s.project.automation, &s.project.clips), (&curves, &clips), "the carry into bar 1 was kept");
    }

    #[test]
    fn a_clip_that_cannot_be_placed_leaves_no_curve_behind() {
        let mut s = Session::default();
        let pitch = Target::ChannelPitch { channel: s.project.channels[0].id };
        first_bar(&mut s, &pitch);
        record_song(&mut s);
        for track in 0..s.project.tracks.len() {
            run(&mut s, "playlist.track", json!({"track": track, "locked": true}));
        }
        let (curves, clips) = (s.project.automation.clone(), s.project.clips.len());
        play_to(&s, 1.5 * 384.0);
        // The player is told: the wheel's answer carries the failure.
        assert!(run(&mut s, "channel.bend", json!({"channel": 0, "amount": 1}))["warnings"].as_array().is_some_and(|w| !w.is_empty()));
        run(&mut s, "channel.bend", json!({"channel": 0, "amount": 0.5}));
        run(&mut s, "options.midiRemote", json!({"on": true}));
        let id = s.project.channels[0].id;
        run(&mut s, "controller.link", json!({"target": {"type": "channel-volume", "channel": id}, "cc": 1}));
        // (A linked controller with nowhere to write only moves its parameter.)
        run(&mut s, "controller.input", json!({"cc": 1, "value": 0.2}));
        assert_eq!((&s.project.automation, s.project.clips.len()), (&curves, clips));
    }

    #[test]
    fn a_move_into_another_placement_of_the_same_curve_is_written_on_its_own() {
        for (amount, kept) in [(0.99, "a small move"), (0.5, "a larger one")] {
            let mut s = Session::default();
            run(&mut s, "channel.settings", json!({"bend_range": 12}));
            let pitch = Target::ChannelPitch { channel: s.project.channels[0].id };
            // One curve, a point at 300 within it, placed twice: the second from later in the curve.
            run(&mut s, "automation.add", json!({"target": pitch, "points": [[0, 0.5], [300, 0.3], [768, 0.5]]}));
            run(&mut s, "playlist.addClip", json!({"automation": 0, "track": 1, "start": 0, "len": 384}));
            run(&mut s, "playlist.addClip", json!({"automation": 0, "track": 1, "start": 384, "len": 384}));
            run(&mut s, "playlist.setClip", json!({"clip": 1, "offset": 288, "len": 384}));
            record_song(&mut s);
            play_to(&s, 48.0);
            run(&mut s, "channel.bend", json!({"channel": 0, "amount": 1}));
            play_to(&s, 1.5 * 384.0);
            run(&mut s, "channel.bend", json!({"channel": 0, "amount": amount}));
            let tick = s.with_renderer(|r| r.pos_ticks());
            let want = 0.5 + amount as f32 * 12.0 / 96.0;
            assert!(heard(&s, &pitch, tick).is_some_and(|level| close(level, want)), "{kept}: {:?}", heard(&s, &pitch, tick));
            // The wheel held between the moves plays over the point at 300, in both placements.
            for at in [49.0, 300.0, 384.0 + 12.0] {
                assert!(heard(&s, &pitch, at).is_some_and(|level| close(level, 0.625)), "{kept} {at}: {:?}", heard(&s, &pitch, at));
            }
        }
    }

    #[test]
    fn a_first_move_into_a_curve_placed_twice_is_written_in_its_own_placement_alone() {
        let mut s = Session::default();
        run(&mut s, "channel.settings", json!({"bend_range": 12}));
        let pitch = Target::ChannelPitch { channel: s.project.channels[0].id };
        // A flat curve placed in bar one and again in bar two; bent in the first, let go in the second.
        run(&mut s, "automation.add", json!({"target": pitch, "points": [[0, 0.5], [384, 0.5]]}));
        run(&mut s, "playlist.addClip", json!({"automation": 0, "track": 1, "start": 0, "len": 384}));
        run(&mut s, "playlist.addClip", json!({"automation": 0, "track": 1, "start": 384, "len": 384}));
        record_song(&mut s);
        play_to(&s, 288.0);
        run(&mut s, "channel.bend", json!({"channel": 0, "amount": 1}));
        play_to(&s, 480.0);
        run(&mut s, "channel.bend", json!({"channel": 0, "amount": 0}));
        for (at, want) in [(300.0, 0.625), (400.0, 0.625), (500.0, 0.5), (384.0 + 288.0, 0.5), (384.0 + 300.0, 0.5)] {
            assert!(heard(&s, &pitch, at).is_some_and(|level| close(level, want)), "at {at}: {:?}, not {want}", heard(&s, &pitch, at));
        }
    }

    #[test]
    fn a_move_is_written_in_the_placement_heard_and_no_other() {
        let mut s = Session::default();
        run(&mut s, "channel.settings", json!({"bend_range": 12}));
        let pitch = Target::ChannelPitch { channel: s.project.channels[0].id };
        // One flat curve placed twice over bar 1 (the later one listed is heard) and again in bar 2.
        run(&mut s, "automation.add", json!({"target": pitch, "points": [[0, 0.5], [384, 0.5]]}));
        for (track, start) in [(1, 0), (2, 0), (1, 384)] {
            run(&mut s, "playlist.addClip", json!({"automation": 0, "track": track, "start": start, "len": 384}));
        }
        record_song(&mut s);
        play_to(&s, 288.0);
        run(&mut s, "channel.bend", json!({"channel": 0, "amount": 1}));
        play_to(&s, 300.0);
        run(&mut s, "channel.bend", json!({"channel": 0, "amount": 0}));
        assert!(heard(&s, &pitch, 288.0).is_some_and(|level| close(level, 0.625)), "{:?}", heard(&s, &pitch, 288.0));
        assert!(heard(&s, &pitch, 384.0 + 288.0).is_some_and(|level| close(level, 0.5)), "bar 2 bent too: {:?}", heard(&s, &pitch, 384.0 + 288.0));
    }

    #[test]
    fn a_move_into_a_curve_another_arrangement_places_is_written_in_this_one_alone() {
        let mut s = Session::default();
        run(&mut s, "channel.settings", json!({"bend_range": 12}));
        let pitch = Target::ChannelPitch { channel: s.project.channels[0].id };
        first_bar(&mut s, &pitch);
        run(&mut s, "arrangement.clone", json!({}));
        let original = s.project.automation[0].clone();
        record_song(&mut s);
        play_to(&s, 48.0);
        run(&mut s, "channel.bend", json!({"channel": 0, "amount": 1}));
        assert!(heard(&s, &pitch, 60.0).is_some_and(|level| close(level, 0.625)), "{:?}", heard(&s, &pitch, 60.0));
        assert_eq!(s.project.automation[0], original, "the other arrangement's curve was written");
    }

    #[test]
    fn a_wheel_held_over_many_clips_is_written_into_every_one() {
        let mut s = Session::default();
        run(&mut s, "channel.settings", json!({"bend_range": 12}));
        let pitch = Target::ChannelPitch { channel: s.project.channels[0].id };
        // 66 one-bar clips of the pitch, one after another.
        run(&mut s, "playlist.addClip", json!({"pattern": 0, "track": 0, "start": 0}));
        run(&mut s, "playlist.setClip", json!({"clip": 0, "len": 70 * 384}));
        for bar in 0..66u32 {
            run(&mut s, "automation.add", json!({"target": pitch, "points": [[0, 0.5], [384, 0.5]]}));
            let curve = s.project.automation.len() - 1;
            run(&mut s, "playlist.addClip", json!({"automation": curve, "track": 1, "start": bar * 384, "len": 384}));
        }
        run(&mut s, "transport.mode", json!({"mode": "song"}));
        run(&mut s, "options.recordAutomation", json!({}));
        run(&mut s, "transport.record", json!({"on": true}));
        run(&mut s, "transport.play", json!({}));
        play_to(&s, 48.0);
        run(&mut s, "channel.bend", json!({"channel": 0, "amount": 1}));
        play_to(&s, 65.5 * 384.0);
        run(&mut s, "channel.bend", json!({"channel": 0, "amount": 0}));
        let flat: Vec<u32> = (0..65).filter(|bar| !heard(&s, &pitch, f64::from(*bar) * 384.0 + 192.0).is_some_and(|level| close(level, 0.625))).collect();
        assert!(flat.is_empty(), "bars that kept their old level: {flat:?}");
    }

    #[test]
    fn a_wheel_held_over_a_clip_that_starts_inside_another_is_written_into_it() {
        let mut s = Session::default();
        run(&mut s, "channel.settings", json!({"bend_range": 12}));
        let pitch = Target::ChannelPitch { channel: s.project.channels[0].id };
        // A two-bar clip, and a later-listed one over its second bar, which is heard there.
        run(&mut s, "automation.add", json!({"target": pitch, "points": [[0, 0.5], [768, 0.5]]}));
        run(&mut s, "playlist.addClip", json!({"automation": 0, "track": 1, "start": 0, "len": 768}));
        run(&mut s, "automation.add", json!({"target": pitch, "points": [[0, 0.3], [384, 0.3]]}));
        run(&mut s, "playlist.addClip", json!({"automation": 1, "track": 2, "start": 384, "len": 384}));
        record_song(&mut s);
        play_to(&s, 48.0);
        run(&mut s, "channel.bend", json!({"channel": 0, "amount": 1}));
        play_to(&s, 960.0);
        run(&mut s, "channel.bend", json!({"channel": 0, "amount": 0}));
        for at in [300.0, 500.0, 700.0] {
            assert!(heard(&s, &pitch, at).is_some_and(|level| close(level, 0.625)), "at {at}: {:?}", heard(&s, &pitch, at));
        }
    }

    #[test]
    fn a_wheel_held_when_recording_stops_is_written_up_to_there() {
        for off in ["transport.record", "options.recordAutomation"] {
            let mut s = Session::default();
            run(&mut s, "channel.settings", json!({"bend_range": 12}));
            let pitch = Target::ChannelPitch { channel: s.project.channels[0].id };
            first_bar(&mut s, &pitch);
            record_song(&mut s);
            play_to(&s, 48.0);
            run(&mut s, "channel.bend", json!({"channel": 0, "amount": 1}));
            // Held past the end of its clip, through bar 2, and recording stops in bar 3.
            play_to(&s, 960.0);
            run(&mut s, off, if off == "transport.record" { json!({"on": false}) } else { json!({}) });
            for at in [300.0, 400.0, 1.5 * 384.0, 900.0] {
                assert!(heard(&s, &pitch, at).is_some_and(|level| close(level, 0.625)), "{off}: at {at} {:?}", heard(&s, &pitch, at));
            }
            // One undo step takes the whole pass back, the hold up to the stop included.
            run(&mut s, "edit.undo", json!({}));
            assert!(heard(&s, &pitch, 400.0).is_none_or(|level| close(level, 0.5)), "{off}: undone {:?}", heard(&s, &pitch, 400.0));
        }
    }

    #[test]
    fn a_level_is_not_carried_over_bars_played_while_automation_was_not_recorded() {
        for off in ["transport.record", "options.recordAutomation"] {
            let mut s = Session::default();
            run(&mut s, "channel.settings", json!({"bend_range": 12}));
            let pitch = Target::ChannelPitch { channel: s.project.channels[0].id };
            first_bar(&mut s, &pitch);
            // Bar two has a curve of its own.
            run(&mut s, "automation.add", json!({"target": pitch, "points": [[0, 0.3], [384, 0.3]]}));
            run(&mut s, "playlist.addClip", json!({"automation": 1, "track": 1, "start": 384, "len": 384}));
            record_song(&mut s);
            play_to(&s, 48.0);
            run(&mut s, "channel.bend", json!({"channel": 0, "amount": 1}));
            // Recording stops; the wheel is let go; recording starts again in bar three.
            play_to(&s, 300.0);
            let (stop, start) = if off == "transport.record" { (json!({"on": false}), json!({"on": true})) } else { (json!({}), json!({})) };
            run(&mut s, off, stop);
            run(&mut s, "channel.bend", json!({"channel": 0, "amount": 0}));
            play_to(&s, 2.5 * 384.0);
            run(&mut s, off, start);
            run(&mut s, "channel.bend", json!({"channel": 0, "amount": 1}));
            for at in [400.0, 1.5 * 384.0, 760.0] {
                assert!(heard(&s, &pitch, at).is_some_and(|level| close(level, 0.3)), "{off}: bar two's curve at {at} is {:?}", heard(&s, &pitch, at));
            }
        }
    }

    #[test]
    fn the_first_move_past_the_end_of_the_song_is_written() {
        let mut s = Session::default();
        let pitch = Target::ChannelPitch { channel: s.project.channels[0].id };
        record_song(&mut s);
        run(&mut s, "playlist.setClip", json!({"clip": 0, "len": 384}));
        // Past the four bars a new curve is made over.
        play_to(&s, 4.5 * 384.0);
        let tick = s.with_renderer(|r| r.pos_ticks());
        assert!(tick > 4.0 * 384.0, "the song plays on while it records: {tick}");
        run(&mut s, "channel.bend", json!({"channel": 0, "amount": 1}));
        assert!(heard(&s, &pitch, tick + 1.0).is_some_and(|level| level > 0.5), "{:?}", heard(&s, &pitch, tick + 1.0));
    }

    #[test]
    fn a_wheel_held_past_the_end_of_its_clip_is_played_back_held() {
        let mut s = Session::default();
        run(&mut s, "channel.settings", json!({"bend_range": 12}));
        let pitch = Target::ChannelPitch { channel: s.project.channels[0].id };
        first_bar(&mut s, &pitch);
        record_song(&mut s);
        play_to(&s, 48.0);
        run(&mut s, "channel.bend", json!({"channel": 0, "amount": 1}));
        // Held over the end of the clip, let go halfway through the next bar.
        play_to(&s, 1.5 * 384.0);
        run(&mut s, "channel.bend", json!({"channel": 0, "amount": 0}));
        assert!(heard(&s, &pitch, 1.25 * 384.0).is_some_and(|level| close(level, 0.625)), "{:?}", heard(&s, &pitch, 1.25 * 384.0));
    }

    #[test]
    fn a_wheel_held_over_bars_without_its_clips_is_played_back_held_over_all_of_them() {
        let mut s = Session::default();
        run(&mut s, "channel.settings", json!({"bend_range": 12}));
        let pitch = Target::ChannelPitch { channel: s.project.channels[0].id };
        first_bar(&mut s, &pitch);
        record_song(&mut s);
        play_to(&s, 48.0);
        run(&mut s, "channel.bend", json!({"channel": 0, "amount": 1}));
        // Held through the whole of bar 2, let go halfway through bar 3.
        play_to(&s, 2.5 * 384.0);
        run(&mut s, "channel.bend", json!({"channel": 0, "amount": 0}));
        for tick in [1.1 * 384.0, 1.9 * 384.0, 2.25 * 384.0] {
            assert!(heard(&s, &pitch, tick).is_some_and(|level| close(level, 0.625)), "{tick}: {:?}", heard(&s, &pitch, tick));
        }
    }

    #[test]
    fn a_wheel_held_still_plays_back_held_until_it_moves_again() {
        let mut s = Session::default();
        run(&mut s, "channel.settings", json!({"bend_range": 12}));
        let pitch = Target::ChannelPitch { channel: s.project.channels[0].id };
        record_song(&mut s);
        play_to(&s, 48.0);
        run(&mut s, "channel.bend", json!({"channel": 0, "amount": 1}));
        play_to(&s, 432.0);
        run(&mut s, "channel.bend", json!({"channel": 0, "amount": 0}));
        let released = s.with_renderer(|r| r.pos_ticks());
        // The full bend all the way, not a slide down from it.
        for tick in [96.0, 240.0, released - 2.0] {
            assert!(heard(&s, &pitch, tick).is_some_and(|level| close(level, 0.625)), "{tick}: {:?}", heard(&s, &pitch, tick));
        }
        assert!(heard(&s, &pitch, released + 1.0).is_some_and(|level| close(level, 0.5)));
    }

    #[test]
    fn a_wheel_let_go_with_a_small_move_first_plays_back_held_until_then() {
        let mut s = Session::default();
        run(&mut s, "channel.settings", json!({"bend_range": 12}));
        let pitch = Target::ChannelPitch { channel: s.project.channels[0].id };
        record_song(&mut s);
        play_to(&s, 48.0);
        run(&mut s, "channel.bend", json!({"channel": 0, "amount": 1}));
        // Held still, then let go starting with a move too small to write.
        play_to(&s, 432.0);
        run(&mut s, "channel.bend", json!({"channel": 0, "amount": 0.99}));
        play_to(&s, 435.0);
        run(&mut s, "channel.bend", json!({"channel": 0, "amount": 0}));
        for tick in [96.0, 240.0, 400.0] {
            assert!(heard(&s, &pitch, tick).is_some_and(|level| close(level, 0.625)), "{tick}: {:?}", heard(&s, &pitch, tick));
        }
    }

    #[test]
    fn a_wheel_held_into_another_of_its_clips_is_played_back_held_over_the_bars_between() {
        let mut s = Session::default();
        run(&mut s, "channel.settings", json!({"bend_range": 12}));
        let pitch = Target::ChannelPitch { channel: s.project.channels[0].id };
        first_bar(&mut s, &pitch);
        run(&mut s, "playlist.addClip", json!({"automation": 0, "track": 1, "start": 2 * 384, "len": 384}));
        record_song(&mut s);
        play_to(&s, 48.0);
        run(&mut s, "channel.bend", json!({"channel": 0, "amount": 1}));
        // Held through bar 2, which has no clip of the curve, and let go inside bar 3's clip.
        play_to(&s, 2.5 * 384.0);
        run(&mut s, "channel.bend", json!({"channel": 0, "amount": 0}));
        let released = s.with_renderer(|r| r.pos_ticks());
        // Up to the release inside bar 3's clip too, though it plays the curve bar 1 starts with.
        for tick in [1.1 * 384.0, 1.9 * 384.0, 2.0 * 384.0, 792.0, released - 2.0] {
            assert!(heard(&s, &pitch, tick).is_some_and(|level| close(level, 0.625)), "{tick}: {:?}", heard(&s, &pitch, tick));
        }
        // Bar 1 as it was before the bend, and the middle after the release.
        for tick in [24.0, released + 1.0] {
            assert!(heard(&s, &pitch, tick).is_some_and(|level| close(level, 0.5)), "{tick}: {:?}", heard(&s, &pitch, tick));
        }
    }

    #[test]
    fn a_wheel_held_over_bars_and_the_pieces_of_a_split_curve_is_played_back_held_up_to_its_next_move() {
        let mut s = Session::default();
        run(&mut s, "channel.settings", json!({"bend_range": 12}));
        let target = Target::ChannelPitch { channel: s.project.channels[0].id };
        first_bar(&mut s, &target);
        // Bars 3 to 5: one curve with points of its own, split at bar 4; bar 2 has no clip.
        run(&mut s, "automation.add", json!({"target": target, "points": [[0, 0.5], [200, 0.2], [500, 0.8], [1152, 0.5]]}));
        run(&mut s, "playlist.addClip", json!({"automation": 1, "track": 2, "start": 2 * 384, "len": 3 * 384}));
        let later = s.project.clips.len() - 1;
        run(&mut s, "playlist.split", json!({"clips": [later], "tick": 3 * 384}));
        record_song(&mut s);
        let bend = |s: &mut Session, amount: f64| {
            run(s, "channel.bend", json!({"channel": 0, "amount": amount}));
            s.with_renderer(|r| r.pos_ticks())
        };
        play_to(&s, 48.0);
        let pushed = bend(&mut s, 1.0);
        let up = heard(&s, &target, pushed + 1.0).unwrap();
        assert!(!close(up, 0.5), "{up}");
        // Held still through bars 2, 3 and 4, let go halfway through bar 5.
        play_to(&s, 4.5 * 384.0);
        let released = bend(&mut s, 0.0);
        for tick in [300.0, 1.5 * 384.0, 2.0 * 384.0 + 200.0, 3.0 * 384.0, 3.5 * 384.0, 4.0 * 384.0, released - 2.0] {
            assert!(heard(&s, &target, tick).is_some_and(|level| close(level, up)), "{tick}: {:?}", heard(&s, &target, tick));
        }
        assert!(heard(&s, &target, 24.0).is_some_and(|level| close(level, 0.5)), "{:?}", heard(&s, &target, 24.0));
        assert!(heard(&s, &target, released + 1.0).is_some_and(|level| !close(level, up)));
    }

    #[test]
    fn a_wheel_held_when_the_transport_stops_or_moves_is_written_up_to_there() {
        for (id, p) in [
            ("transport.stop", json!({})),
            ("transport.toggle", json!({})),
            ("transport.seek", json!({"tick": 0})),
            ("transport.mode", json!({"mode": "pattern"})),
        ] {
            let mut s = Session::default();
            run(&mut s, "channel.settings", json!({"bend_range": 12}));
            let pitch = Target::ChannelPitch { channel: s.project.channels[0].id };
            first_bar(&mut s, &pitch);
            record_song(&mut s);
            let (before, steps) = (s.project.clone(), s.history().0.len());
            play_to(&s, 48.0);
            run(&mut s, "channel.bend", json!({"channel": 0, "amount": 1}));
            // Held past the end of its one-bar clip, into bar 3.
            play_to(&s, 960.0);
            run(&mut s, id, p);
            for at in [300.0, 400.0, 1.5 * 384.0, 900.0] {
                assert!(heard(&s, &pitch, at).is_some_and(|level| close(level, 0.625)), "{id}: at {at} {:?}", heard(&s, &pitch, at));
            }
            // It is one step with the bend, and the wheel let go afterwards writes nothing.
            assert_eq!(s.history().0.len(), steps + 1, "{id}");
            if id != "transport.seek" {
                let written = s.project.clone();
                run(&mut s, "channel.bend", json!({"channel": 0, "amount": 0}));
                assert_eq!(s.project.automation, written.automation, "{id}");
            }
            run(&mut s, "edit.undo", json!({}));
            if id != "transport.seek" {
                assert_eq!((&s.project.automation, &s.project.clips), (&before.automation, &before.clips), "{id}");
            }
        }
    }

    /// Ticks 0 to 1152 going round and recorded in a take, under a flat pitch curve, up to tick `at`;
    /// from 1152 on another curve plays, with a jump at its start.
    fn recorded_loop(at: f64) -> (Session, Target) {
        let mut s = Session::default();
        run(&mut s, "channel.settings", json!({"bend_range": 12}));
        let pitch = Target::ChannelPitch { channel: s.project.channels[0].id };
        for (index, (start, level)) in [(0, 0.5), (1152, 0.4)].into_iter().enumerate() {
            run(&mut s, "automation.add", json!({"target": pitch, "points": [[0, level], [1152, level]]}));
            run(&mut s, "playlist.addClip", json!({"automation": index, "track": 1, "start": start, "len": 1152}));
        }
        s.loop_range = Some((0, 1152));
        s.record.loop_record = true;
        record_song(&mut s);
        run(&mut s, "record.pass", json!({"from": 0, "song": true, "drag": "take"}));
        play_to(&s, at);
        (s, pitch)
    }

    /// Plays on past the loop's end, to just after its start.
    fn go_round(s: &Session) {
        let mut block = vec![0.0f32; 2 * 256];
        s.with_renderer(|r| {
            let from = r.pos_ticks();
            for _ in 0..10_000 {
                if r.pos_ticks() < from {
                    break;
                }
                r.render(&mut block);
            }
            assert!(r.pos_ticks() < from, "the song went round");
        });
    }

    fn assert_levels(s: &Session, pitch: &Target, expected: &[(f64, f32)]) {
        for &(at, level) in expected {
            assert!(heard(s, pitch, at).is_some_and(|heard| close(heard, level)), "at {at}: {:?}, not {level}", heard(s, pitch, at));
        }
    }

    #[test]
    fn a_wheel_held_as_the_song_goes_round_is_written_to_the_end_and_from_the_start() {
        let (mut s, pitch) = recorded_loop(480.0);
        let before = s.project.clone();
        run(&mut s, "channel.bend", json!({"channel": 0, "amount": 1}));
        go_round(&s);
        run(&mut s, "record.pass", json!({"to": 1152, "from": 0, "drag": "take"}));
        play_to(&s, 192.0);
        run(&mut s, "transport.stop", json!({}));
        assert_levels(&s, &pitch, &[(0.0, 0.625), (100.0, 0.625), (190.0, 0.625), (500.0, 0.625), (1151.0, 0.625), (1152.0, 0.4), (1300.0, 0.4)]);
        run(&mut s, "edit.undo", json!({}));
        assert_eq!((&s.project.automation, &s.project.clips), (&before.automation, &before.clips));
    }

    #[test]
    fn a_wheel_held_over_clips_as_the_song_goes_round_is_written_into_each() {
        let (mut s, pitch) = recorded_loop(48.0);
        // The first bar's clip alone is left of the curve.
        run(&mut s, "playlist.setClip", json!({"clip": 0, "len": 384}));
        let before = s.project.clone();
        run(&mut s, "channel.bend", json!({"channel": 0, "amount": 1}));
        for _ in 0..2 {
            go_round(&s);
            run(&mut s, "record.pass", json!({"to": 1152, "from": 0, "drag": "take"}));
        }
        play_to(&s, 192.0);
        run(&mut s, "record.pass", json!({"to": 192, "drag": "take"}));
        run(&mut s, "transport.stop", json!({}));
        assert_levels(&s, &pitch, &[(0.0, 0.625), (190.0, 0.625), (400.0, 0.625), (1151.0, 0.625), (1152.0, 0.4)]);
        run(&mut s, "edit.undo", json!({}));
        assert_eq!((&s.project.automation, &s.project.clips), (&before.automation, &before.clips));
    }

    #[test]
    fn a_wheel_held_as_a_take_ends_with_its_lap_is_written_to_the_end_alone() {
        let (mut s, pitch) = recorded_loop(480.0);
        s.record.loop_record = false;
        let before = s.project.clone();
        run(&mut s, "channel.bend", json!({"channel": 0, "amount": 1}));
        go_round(&s);
        run(&mut s, "record.pass", json!({"to": 1152, "from": 0, "drag": "take"}));
        play_to(&s, 192.0);
        run(&mut s, "transport.stop", json!({}));
        assert_levels(&s, &pitch, &[(0.0, 0.5), (190.0, 0.5), (470.0, 0.5), (500.0, 0.625), (1151.0, 0.625), (1152.0, 0.4)]);
        run(&mut s, "edit.undo", json!({}));
        assert_eq!((&s.project.automation, &s.project.clips), (&before.automation, &before.clips));
    }

    #[test]
    fn a_wheel_let_go_before_the_song_goes_round_leaves_the_next_lap_as_it_plays() {
        let (mut s, pitch) = recorded_loop(48.0);
        run(&mut s, "channel.bend", json!({"channel": 0, "amount": 1}));
        play_to(&s, 288.0);
        run(&mut s, "channel.bend", json!({"channel": 0, "amount": 0}));
        go_round(&s);
        run(&mut s, "record.pass", json!({"to": 1152, "from": 0, "drag": "take"}));
        play_to(&s, 600.0);
        run(&mut s, "transport.stop", json!({}));
        assert_levels(&s, &pitch, &[(20.0, 0.5), (100.0, 0.625), (280.0, 0.625), (400.0, 0.5), (1000.0, 0.5)]);
    }

    #[test]
    fn a_wheel_moved_in_the_new_lap_before_the_take_reports_it_is_not_written_over_the_old_one() {
        let (mut s, pitch) = recorded_loop(480.0);
        run(&mut s, "channel.bend", json!({"channel": 0, "amount": 1}));
        go_round(&s);
        run(&mut s, "channel.bend", json!({"channel": 0, "amount": -1}));
        run(&mut s, "record.pass", json!({"to": 1152, "from": 0, "drag": "take"}));
        play_to(&s, 192.0);
        run(&mut s, "transport.stop", json!({}));
        assert_levels(&s, &pitch, &[(100.0, 0.375), (190.0, 0.375), (500.0, 0.625), (1151.0, 0.625)]);
    }

    #[test]
    fn a_wheel_move_undone_is_not_written_back_when_recording_stops() {
        for off in ["transport.record", "options.recordAutomation", "transport.stop"] {
            let mut s = Session::default();
            run(&mut s, "channel.settings", json!({"bend_range": 12}));
            let pitch = Target::ChannelPitch { channel: s.project.channels[0].id };
            first_bar(&mut s, &pitch);
            record_song(&mut s);
            let flat = s.project.automation.clone();
            play_to(&s, 48.0);
            run(&mut s, "channel.bend", json!({"channel": 0, "amount": 1}));
            assert_ne!(s.project.automation, flat);
            run(&mut s, "edit.undo", json!({}));
            assert_eq!(s.project.automation, flat);
            let redo = s.history().1.len();
            // Recording goes on, then stops with the wheel still held: the undone bend stays undone.
            play_to(&s, 192.0);
            run(&mut s, off, if off == "transport.record" { json!({"on": false}) } else { json!({}) });
            assert_eq!((&s.project.automation, s.history().1.len()), (&flat, redo), "{off}");
            run(&mut s, "edit.redo", json!({}));
            assert!(heard(&s, &pitch, 60.0).is_some_and(|level| close(level, 0.625)), "{off}: the bend can be redone");
        }
    }

    #[test]
    fn a_hold_that_cannot_be_finished_leaves_none_of_it_behind() {
        for off in ["transport.record", "transport.stop"] {
            let mut s = Session::default();
            run(&mut s, "channel.settings", json!({"bend_range": 12}));
            let pitch = Target::ChannelPitch { channel: s.project.channels[0].id };
            // The first bar's curve has points of its own after the bend.
            run(&mut s, "automation.add", json!({"target": pitch, "points": [[0, 0.5], [200, 0.4], [300, 0.7], [384, 0.5]]}));
            run(&mut s, "playlist.addClip", json!({"automation": 0, "track": 1, "start": 0, "len": 384}));
            record_song(&mut s);
            play_to(&s, 48.0);
            run(&mut s, "channel.bend", json!({"channel": 0, "amount": 1}));
            for track in 0..s.project.tracks.len() {
                run(&mut s, "playlist.track", json!({"track": track, "locked": true}));
            }
            // Bar 2 has no clip, and with every track locked none can be made there.
            play_to(&s, 1.5 * 384.0);
            let (before, steps) = (s.project.clone(), s.history().0.len());
            let answer = run(&mut s, off, if off == "transport.record" { json!({"on": false}) } else { json!({}) });
            assert!(answer["warnings"].as_array().is_some_and(|w| !w.is_empty()), "{off}: {answer}");
            assert_eq!((&s.project, s.history().0.len()), (&before, steps), "{off}: part of the hold was kept");
        }
    }

    #[test]
    fn a_wheel_written_into_curves_with_output_ranges_plays_back_as_bent() {
        // Bar 1's curve covers half of the range, bar 3's is upside down: each draws the level its own way.
        let mut s = Session::default();
        run(&mut s, "channel.settings", json!({"bend_range": 12}));
        let pitch = Target::ChannelPitch { channel: s.project.channels[0].id };
        first_bar(&mut s, &pitch);
        run(&mut s, "automation.range", json!({"automation": 0, "min": 0.4, "max": 0.9}));
        run(&mut s, "automation.add", json!({"target": pitch, "points": [[0, 0.5], [384, 0.5]]}));
        run(&mut s, "playlist.addClip", json!({"automation": 1, "track": 1, "start": 768, "len": 384}));
        run(&mut s, "automation.range", json!({"automation": 1, "min": 1, "max": 0}));
        record_song(&mut s);
        play_to(&s, 48.0);
        run(&mut s, "channel.bend", json!({"channel": 0, "amount": 1}));
        play_to(&s, 960.0);
        run(&mut s, "transport.stop", json!({}));
        for at in [100.0, 300.0, 1.5 * 384.0, 800.0, 940.0] {
            assert!(heard(&s, &pitch, at).is_some_and(|level| close(level, 0.625)), "at {at}: {:?}", heard(&s, &pitch, at));
        }
    }

    #[test]
    fn a_wheel_held_as_another_arrangement_is_chosen_is_written_where_it_was_heard() {
        for id in ["arrangement.select", "arrangement.add", "arrangement.clone"] {
            let mut s = Session::default();
            run(&mut s, "channel.settings", json!({"bend_range": 12}));
            let pitch = Target::ChannelPitch { channel: s.project.channels[0].id };
            // The other arrangement has a pitch curve of its own over three bars.
            run(&mut s, "arrangement.add", json!({}));
            run(&mut s, "automation.add", json!({"target": pitch, "points": [[0, 0.3], [1152, 0.3]]}));
            run(&mut s, "playlist.addClip", json!({"automation": 0, "track": 1, "start": 0, "len": 1152}));
            run(&mut s, "arrangement.select", json!({"arrangement": 0}));
            run(&mut s, "automation.add", json!({"target": pitch, "points": [[0, 0.5], [384, 0.5]]}));
            run(&mut s, "playlist.addClip", json!({"automation": 1, "track": 1, "start": 0, "len": 384}));
            record_song(&mut s);
            play_to(&s, 48.0);
            run(&mut s, "channel.bend", json!({"channel": 0, "amount": 1}));
            play_to(&s, 576.0);
            let steps = s.history().0.len();
            run(&mut s, id, if id == "arrangement.select" { json!({"arrangement": 1}) } else { json!({}) });
            assert_eq!(s.history().0.len(), steps + 1, "{id}");
            // Let go in the arrangement chosen: what it played before the switch is as it was.
            play_to(&s, 960.0);
            run(&mut s, "channel.bend", json!({"channel": 0, "amount": 0}));
            let before = |at| heard(&s, &pitch, at);
            for at in [100.0, 300.0, 500.0] {
                let want = match id {
                    "arrangement.select" => Some(0.3),
                    "arrangement.add" => None,
                    _ => Some(0.625),
                };
                assert!(before(at).zip(want).map_or(before(at) == want, |(a, b)| close(a, b)), "{id}: at {at} {:?}", before(at));
            }
            // The one it was held in plays it up to the switch.
            run(&mut s, "arrangement.select", json!({"arrangement": 0}));
            for at in [100.0, 300.0, 400.0, 570.0] {
                assert!(heard(&s, &pitch, at).is_some_and(|level| close(level, 0.625)), "{id}: at {at} {:?}", heard(&s, &pitch, at));
            }
        }
    }

    #[test]
    fn a_wheel_past_the_output_range_of_its_curve_is_heard_as_the_take_plays_it_back() {
        let mut s = Session::default();
        run(&mut s, "channel.add", json!({"kind": "fm"}));
        let ch = s.channel;
        run(&mut s, "channel.param", json!({"param": "amount", "value": 0.0}));
        run(&mut s, "channel.settings", json!({"bend_range": 12}));
        let pitch = Target::ChannelPitch { channel: s.project.channels[ch].id };
        run(&mut s, "automation.add", json!({"target": pitch, "points": [[0, 0.5], [3072, 0.5]]}));
        run(&mut s, "playlist.addClip", json!({"automation": 0, "track": 1, "start": 0, "len": 3072}));
        run(&mut s, "automation.range", json!({"automation": 0, "min": 0.4, "max": 0.55}));
        record_song(&mut s);
        let hz = |s: &Session| {
            s.with_renderer(|r| {
                let mut out = vec![0.0; 44032];
                out.chunks_mut(512).for_each(|block| r.render(block));
                let left: Vec<f32> = out.iter().step_by(2).skip(2205).copied().collect();
                left.windows(2).filter(|w| w[0] < 0.0 && w[1] >= 0.0).count() as f32 * r.sample_rate() / left.len() as f32
            })
        };
        // An octave up at A5 would be 880 Hz; the curve reaches 4.8 semitones, 440 Hz to 580 Hz.
        play_to(&s, 48.0);
        run(&mut s, "channel.bend", json!({"channel": ch, "amount": 1}));
        run(&mut s, "channel.noteOn", json!({"channel": ch, "key": 69, "vel": 1.0}));
        let held = hz(&s);
        run(&mut s, "channel.noteOff", json!({"channel": ch, "key": 69}));
        run(&mut s, "transport.stop", json!({}));
        run(&mut s, "transport.record", json!({"on": false}));
        run(&mut s, "channel.bend", json!({"channel": ch, "amount": 0}));
        run(&mut s, "transport.seek", json!({"tick": 60}));
        run(&mut s, "transport.play", json!({}));
        run(&mut s, "channel.noteOn", json!({"channel": ch, "key": 69, "vel": 1.0}));
        let played = hz(&s);
        assert!((held / played - 1.0).abs() < 0.02 && (played / 440.0 - 1.3195).abs() < 0.03, "held {held} played {played}");
    }

    #[test]
    fn a_wheel_held_is_heard_within_the_output_range_of_the_curve_playing_there() {
        let mut s = Session::default();
        run(&mut s, "channel.add", json!({"kind": "fm"}));
        let ch = s.channel;
        run(&mut s, "channel.param", json!({"param": "amount", "value": 0.0}));
        run(&mut s, "channel.settings", json!({"bend_range": 12}));
        let pitch = Target::ChannelPitch { channel: s.project.channels[ch].id };
        run(&mut s, "automation.add", json!({"target": pitch, "points": [[0, 0.5], [384, 0.5]]}));
        run(&mut s, "playlist.addClip", json!({"automation": 0, "track": 1, "start": 0, "len": 384}));
        run(&mut s, "automation.range", json!({"automation": 0, "min": 0.4, "max": 0.55}));
        record_song(&mut s);
        let octaves = |s: &mut Session| {
            run(s, "channel.noteOn", json!({"channel": ch, "key": 69, "vel": 1.0}));
            let hz = s.with_renderer(|r| {
                let mut out = vec![0.0; 22016];
                out.chunks_mut(512).for_each(|block| r.render(block));
                let left: Vec<f32> = out.iter().step_by(2).skip(2205).copied().collect();
                left.windows(2).filter(|w| w[0] < 0.0 && w[1] >= 0.0).count() as f32 * r.sample_rate() / left.len() as f32
            });
            run(s, "channel.noteOff", json!({"channel": ch, "key": 69}));
            (hz / 440.0).log2()
        };
        play_to(&s, 48.0);
        run(&mut s, "channel.bend", json!({"channel": ch, "amount": 1}));
        let within = octaves(&mut s);
        assert!((within - 0.4).abs() < 0.03, "in the curve's clip it reaches 4.8 semitones: {within}");
        // The rest of the hold is written into a clip of its own, which reaches the whole octave.
        play_to(&s, 480.0);
        let after = octaves(&mut s);
        play_to(&s, 960.0);
        run(&mut s, "transport.stop", json!({}));
        // Still held, the wheel follows the curve as its range is opened.
        run(&mut s, "automation.range", json!({"automation": 0, "min": 0.0, "max": 1.0}));
        let opened = octaves(&mut s);
        assert!((opened - 1.0).abs() < 0.03, "with the whole range it reaches the octave: {opened}");
        run(&mut s, "transport.record", json!({"on": false}));
        run(&mut s, "channel.bend", json!({"channel": ch, "amount": 0}));
        run(&mut s, "transport.seek", json!({"tick": 480}));
        run(&mut s, "transport.play", json!({}));
        let played = octaves(&mut s);
        assert!((after - played).abs() < 0.03 && (played - 1.0).abs() < 0.03, "past the clip: held {after}, played {played}");
    }

    #[test]
    fn a_move_into_each_piece_of_a_split_curve_is_written_on_its_own() {
        for (amount, kept) in [(0.99, "a small move"), (0.5, "a larger one")] {
            let mut s = Session::default();
            run(&mut s, "channel.settings", json!({"bend_range": 12}));
            let pitch = Target::ChannelPitch { channel: s.project.channels[0].id };
            run(&mut s, "automation.add", json!({"target": pitch, "points": [[0, 0.5], [300, 0.3], [768, 0.5]]}));
            run(&mut s, "playlist.addClip", json!({"automation": 0, "track": 1, "start": 0, "len": 768}));
            run(&mut s, "playlist.split", json!({"clips": [0], "tick": 384}));
            record_song(&mut s);
            play_to(&s, 48.0);
            run(&mut s, "channel.bend", json!({"channel": 0, "amount": 1}));
            play_to(&s, 576.0);
            run(&mut s, "channel.bend", json!({"channel": 0, "amount": amount}));
            let tick = s.with_renderer(|r| r.pos_ticks());
            let want = 0.5 + amount as f32 * 12.0 / 96.0;
            assert!(heard(&s, &pitch, tick).is_some_and(|level| close(level, want)), "{kept}: {:?}", heard(&s, &pitch, tick));
            assert!(heard(&s, &pitch, 49.0).is_some_and(|level| close(level, 0.625)), "{kept}: {:?}", s.project.automation[0].points);
            // The wheel held between the moves plays over the point at 300 and into the second piece.
            for at in [300.0, 400.0] {
                assert!(heard(&s, &pitch, at).is_some_and(|level| close(level, 0.625)), "{kept} {at}: {:?}", s.project.automation[0].points);
            }
        }
    }

    #[test]
    fn the_wheel_moved_in_a_count_in_or_a_wait_for_input_writes_nothing() {
        for lead in ["options.precount", "options.startOnInput"] {
            let mut s = Session::default();
            run(&mut s, lead, json!({"on": true}));
            record_song(&mut s);
            assert_ne!(s.with_renderer(|r| r.leading()), loopcraft_audio::LeadIn::None, "{lead}");
            let (project, steps) = (s.project.clone(), s.history().0.len());
            run(&mut s, "channel.bend", json!({"channel": 0, "amount": 1}));
            assert_eq!((&s.project, s.history().0.len()), (&project, steps), "{lead}");
        }
    }

    #[test]
    fn the_wheel_let_go_after_the_smallest_bend_writes_its_middle() {
        let mut s = Session::default();
        run(&mut s, "channel.settings", json!({"bend_range": 12}));
        let pitch = Target::ChannelPitch { channel: s.project.channels[0].id };
        record_song(&mut s);
        play_to(&s, 96.0);
        run(&mut s, "channel.bend", json!({"channel": 0, "amount": 0.02}));
        play_to(&s, 192.0);
        run(&mut s, "channel.bend", json!({"channel": 0, "amount": 0}));
        let tick = s.with_renderer(|r| r.pos_ticks());
        let middle = s.project.automation_scale(&pitch).map(|scale| scale.level(s.project.channels[0].pitch));
        assert_eq!(heard(&s, &pitch, tick), middle);
    }

    #[test]
    fn a_held_wheel_is_heard_after_the_clip_it_wrote_into_ends() {
        let mut s = Session::default();
        run(&mut s, "channel.add", json!({"kind": "fm"}));
        let ch = s.channel;
        run(&mut s, "channel.param", json!({"param": "amount", "value": 0.0}));
        run(&mut s, "channel.settings", json!({"bend_range": 12}));
        let pitch = Target::ChannelPitch { channel: s.project.channels[ch].id };
        first_bar(&mut s, &pitch);
        record_song(&mut s);
        let hz = |s: &Session| {
            s.with_renderer(|r| {
                let mut out = vec![0.0; 2 * 8192];
                out.chunks_mut(512).for_each(|block| r.render(block));
                let left: Vec<f32> = out.iter().step_by(2).skip(2048).copied().collect();
                left.windows(2).filter(|w| w[0] < 0.0 && w[1] >= 0.0).count() as f32 * r.sample_rate() / left.len() as f32
            })
        };
        run(&mut s, "channel.noteOn", json!({"channel": ch, "key": 69, "vel": 1.0}));
        let still = hz(&s);
        run(&mut s, "channel.bend", json!({"channel": ch, "amount": 1}));
        assert!(s.with_renderer(|r| r.pos_ticks()) < 300.0);
        // Held still while the playhead leaves the clip: still an octave up.
        play_to(&s, 450.0);
        let bent = hz(&s);
        assert!(bent > still * 1.9 && bent < still * 2.1, "{still} {bent}");
    }

    #[test]
    fn cancelling_a_take_that_began_with_the_wheel_takes_all_of_it_back() {
        let mut s = Session::default();
        record_song(&mut s);
        play_to(&s, 96.0);
        let project = s.project.clone();
        run(&mut s, "record.pass", json!({"from": 0, "drag": "take"}));
        run(&mut s, "channel.bend", json!({"channel": 0, "amount": 0.5}));
        play_to(&s, 192.0);
        run(&mut s, "record.pass", json!({"key": 60, "start": 96, "len": 48, "drag": "take"}));
        assert!(!s.project.automation.is_empty() && s.project.patterns[0].notes.values().any(|notes| !notes.is_empty()));
        run(&mut s, "transport.cancelRecording", json!({}));
        assert_eq!(s.project, project);
    }
}
