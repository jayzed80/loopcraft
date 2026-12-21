//! The playlist: the tool strip, the pattern picker, track headers, the bar ruler and the
//! arrangement grid. The strip picks what the pointer does (draw, paint, delete, mute, slice,
//! select); with the draw tool, click an empty cell to place the selected pattern, drag a clip to
//! move it, drag either edge to resize it (Alt: off the grid). Right-click deletes a clip; its menu
//! button (or Alt+right-click) opens the clip menu. Selected clips move, duplicate, cut, copy and
//! paste together. Shift+drag on the ruler selects a stretch of time to cut, copy, paste or delete;
//! a track's header has its menu on right-click.
//!
//! An audio clip has more to take hold of: a handle at each top corner for its fades (Alt+drag
//! bends the fade), one on its gain line, Shift+drag on its end to stretch it and Ctrl+Alt+drag
//! inside it to slide what it plays under it. Two that are crossed over show an X where they overlap.

use std::collections::BTreeMap;

use egui::{Align2, Key, Modifiers, PointerButton, Pos2, Rect, Sense, Shape, Stroke, StrokeKind, Ui, pos2, vec2};
use loopcraft_engine::views::Snap;
use loopcraft_engine::{Held, PLAYLIST_GRID, prefs};
use loopcraft_project::{CLIP_GAIN_DB, Channel, ClipSource, FadeCurve, Project, Section, TRACK_H, TRACK_HEIGHTS, Track, TrackGroup};
use serde_json::{Value, json};

use crate::theme::{self as t, font, line};
use crate::widgets::{self, Icon};
use crate::{LoopcraftApp, autocurve, focus, markerlane, overview, rack, tempolane};

/// The pattern picker's width, and the least it gives way to in a narrow playlist.
const PICK_W: f32 = 160.0;
const PICK_MIN: f32 = 96.0;
const HEAD_W: f32 = 110.0;
const RULER_H: f32 = 17.0;
/// Height of a clip's title strip, which carries its name.
const CLIP_TITLE: f32 = 15.0;
/// The pitch of the pattern picker's rows.
const PICK_ROW: f32 = 31.0;
/// What a notch of Alt+wheel adds to a track's height; the least height that gives a track a
/// second line in its header (its menu key, padlock and arm light), and what its name gives up
/// for the mute light without it; and how long a pause ends a turn of the wheel (one undo step).
const HEIGHT_NOTCH: f32 = 6.0;
const TWO_LINES: f32 = 40.0;
/// The height of the header row above a group of tracks.
pub(crate) const GROUP_H: f32 = 22.0;
const ONE_LINE_NAME: f32 = 26.0;
const WHEEL_GESTURE: f64 = 0.6;
/// The least and most points a tick of song is drawn across.
pub(crate) const ZOOM: (f32, f32) = (0.01, 3.0);
const EDGE: f32 = 6.0;
/// Thickness of the scroll bars.
const SCROLL: f32 = 9.0;
/// Side of the menu button on a clip's title bar.
const MENU: f32 = 10.0;
/// Side of the fade handles at the top corners of an audio clip, and the gains its menu offers (dB).
const HANDLE: f32 = 7.0;
const CLIP_GAINS: [f32; 6] = [-12.0, -6.0, -3.0, 0.0, 3.0, 6.0];
/// The decibels a pixel of drag on a clip's gain handle is worth, and the cut at which its gain
/// line has reached the foot of the clip.
const GAIN_PER_PX: f32 = 0.25;
const GAIN_FLOOR: f32 = -24.0;
/// How far up or down an Alt+drag on a fade handle goes before the fade bends.
const BEND: f32 = 6.0;
/// The straight pieces a bent fade is drawn in.
const FADE_STEPS: usize = 12;
/// The most clips the paint tool lays down in one frame, however far the pointer jumped.
const PAINT_BURST: usize = 64;

pub(crate) use crate::widgets::Tool;

/// Each tool with its automation name and hint.
const TOOLS: [(Tool, &str, &str); 6] = [
    (Tool::Draw, "draw", "Draw: click to place the selected pattern, drag a clip to move it or an edge to resize"),
    (Tool::Paint, "paint", "Paint: drag to lay copies of the selected pattern end to end along a track"),
    (Tool::Delete, "delete", "Delete: click or drag over clips to remove them"),
    (Tool::Mute, "mute", "Mute: click a clip to mute or unmute it"),
    (Tool::Slice, "slice", "Slice: click a clip to cut it in two at the grid, or drag up or down across lanes to cut every clip crossed"),
    (Tool::Select, "select", "Select: drag a box around clips, click one to pick it, drag the selection to move it"),
];

#[derive(Clone, Copy)]
enum Drag {
    /// Moving: the pointer's distance in ticks from the clip start.
    Move { clip: usize, grab: f32 },
    /// Shift+V: carrying off a copy of a pattern clip that gets its own pattern where it is let
    /// go (`to`: the start and track it would land on), as one step.
    Unique { clip: usize, grab: f32, to: Option<(u32, usize)> },
    /// Resizing from the start (`left`: what the clip plays stays where it is) or from the end.
    Resize { clip: usize, left: bool },
    /// Stretching an audio clip by its start or end: what it plays stays, and takes longer or shorter.
    Stretch { clip: usize, left: bool, origin_len: u32 },
    /// Sliding what an audio or automation clip plays under it: the tick the pointer took hold at,
    /// and where the clip started in its sample or curve then.
    Slip { clip: usize, grab: f32, offset: u32 },
    /// Dragging a point of an automation clip, or the handle that bends the stretch after one.
    Curve { clip: usize, automation: usize, hit: autocurve::Hit },
    /// Step drawing through an automation clip's curve: where the pointer was last (a song tick
    /// and a level).
    Step { clip: usize, automation: usize, end: u32, tick: f32, level: f32 },
    /// Rubber-band selection from this corner.
    Band { origin: Pos2 },
    /// Clips `step` ticks apart from the tick `origin`, laid wherever the pointer goes; `last` is
    /// the track and step it was on.
    Paint { origin: u32, step: u32, last: (usize, i64) },
}

pub(crate) struct View {
    pub px_per_tick: f32,
    /// Left edge of the grid in ticks, top edge in pixels.
    pub scroll: f32,
    pub scroll_y: f32,
    drag: Option<Drag>,
    /// What a step drawing has written so far.
    stroke: StepStroke,
    /// A drag deleting the clips it crosses: the delete tool's, or the right button's with any tool.
    sweep: widgets::Sweep,
    /// A stroke of the slice tool: let go, it cuts the clips of every lane it crossed.
    knife: widgets::Sweep,
    /// The automation clip a click on the grid places, instead of the selected pattern.
    pub source: Option<usize>,
    /// The project whose pattern indexes the open transpose dialog targets.
    pub(crate) transpose_project: std::sync::Weak<Project>,
    /// The project whose patterns the picker selection names: any other change to the patterns lets
    /// them go, as patterns have no ids to follow through a reorder (the picker's own transpose keeps them).
    pub(crate) picks_held: Held,
    /// Selected clip indexes, valid for the clips of the project `held` keeps.
    pub selected: Vec<usize>,
    /// The pointer was over the playlist last frame: its keys win over the app's shortcuts.
    pub hovered: bool,
    /// The frame the playlist was last shown in: `hovered` is stale after it.
    seen: u64,
    /// The visible body used to route keys before the grid is drawn again.
    body: Rect,
    quantize_pressed: bool,
    /// The project whose clips the selection names: kept by the commands that leave the clips in
    /// their places ([`LoopcraftApp::clip_command`]), so that anything else that changes the
    /// clips (a delete, an undo, a command from elsewhere) lets the selection go.
    held: Held,
    /// The tick a Ctrl+drag (the loop region) or a Shift+drag (the time selection) on the ruler
    /// began at, and the command that sets the range.
    ruler_from: Option<(u32, &'static str)>,
    /// The clip the open clip menu is for, and the song position it was opened at.
    menu: Option<(usize, u32)>,
    /// The gain a clip had as its gain handle was taken hold of: the drag counts from there.
    gain_grab: f32,
    /// The keyboard's cursor on the grid (a tick and a track), and where a selection made with
    /// Shift and the arrows began ([`keyboard`]).
    pub cursor: (u32, usize),
    anchor: Option<(u32, usize)>,
    /// The tempo and signature lane under the ruler, the marker lane and the overview.
    pub(crate) tempo: tempolane::State,
    pub(crate) markers: markerlane::State,
    pub(crate) overview: overview::State,
    /// When the wheel last turned a track's height, and the part of a notch it has turned since.
    wheel: (f64, f32),
}

impl Default for View {
    fn default() -> Self {
        View {
            px_per_tick: 0.165,
            scroll: 0.0,
            scroll_y: 0.0,
            drag: None,
            stroke: StepStroke::default(),
            sweep: widgets::Sweep::default(),
            knife: widgets::Sweep::default(),
            source: None,
            transpose_project: Default::default(),
            picks_held: Held::default(),
            selected: Vec::new(),
            hovered: false,
            seen: 0,
            body: Rect::NOTHING,
            quantize_pressed: false,
            held: Held::default(),
            ruler_from: None,
            menu: None,
            gain_grab: 0.0,
            cursor: (0, 0),
            anchor: None,
            tempo: tempolane::State::default(),
            markers: markerlane::State::default(),
            overview: overview::State::default(),
            wheel: (f64::NEG_INFINITY, 0.0),
        }
    }
}

impl View {
    /// Take the selected clips' shortcut before focus navigation and the other grid keys.
    pub(super) fn take_quantize(&mut self, ctx: &egui::Context, capturing: bool) {
        self.quantize_pressed = false;
        if capturing || self.selected.is_empty() || ctx.text_edit_focused() || ctx.cumulative_frame_nr() > self.seen + 1 {
            return;
        }
        let Some(grid) = ctx.read_response(egui::Id::unique("playlist.grid")) else { return };
        if !grid.has_focus() && !ctx.rect_contains_pointer(grid.layer_id, self.body) {
            return;
        }
        let Some(bound) = crate::control::parse_shortcut(&prefs::shortcut_of(QUANTIZE)) else { return };
        ctx.input_mut(|i| {
            i.events.retain(|event| {
                let take = matches!(event, egui::Event::Key { key, modifiers, pressed: true, .. }
                    if *key == bound.logical_key && focus::same_held(bound.modifiers, *modifiers));
                self.quantize_pressed |= take;
                !take
            });
        });
    }

    /// Whether the playlist, with the pointer over it, takes the key of the app command `id` for
    /// its clips: cut, copy and paste, and with clips selected the two that duplicate.
    pub fn claims(&self, ctx: &egui::Context, id: &str) -> bool {
        let over = self.hovered && ctx.cumulative_frame_nr() <= self.seen + 1;
        over && match id {
            "edit.cut" | "edit.copy" | "edit.paste" => true,
            // (Ctrl+F crosses the selected clips over, Ctrl+E cuts them at the playhead.)
            "note.duplicate" | "pattern.clone" | "tools.browserFind" | "options.stepEdit" => !self.selected.is_empty(),
            _ => false,
        }
    }
}

impl LoopcraftApp {
    /// Runs a command that leaves the clips in place or adds some, keeping the selection: on the
    /// clips the command reports having made, else where it was.
    pub(crate) fn clip_command(&mut self, command: &str, params: Value) -> Option<Value> {
        let result = self.exec(command, params)?;
        self.playlist.held.keep(&self.session.project);
        if let Some(made) = result["clips"].as_array() {
            self.playlist.selected = made.iter().filter_map(Value::as_u64).map(|i| i as usize).collect();
        } else if let Some(split) = result["splitAfter"].as_array() {
            // Each new automation half shifts the clips after its original.
            for index in &mut self.playlist.selected {
                let before = split.partition_point(|i| i.as_u64().is_some_and(|at| at < *index as u64));
                *index += before;
            }
            self.playlist.menu = None;
        }
        Some(result)
    }

    /// Places the picker's choice (the selected pattern, or an automation clip) on a track.
    fn place_clip(&mut self, track: usize, start: u32, drag: Option<&str>) -> Option<usize> {
        let mut params = json!({"track": track, "start": start});
        if let Some(automation) = self.playlist.source {
            params["automation"] = json!(automation);
        }
        if let Some(key) = drag {
            params["drag"] = json!(key);
        }
        self.clip_command("playlist.addClip", params)?["clip"].as_u64().map(|i| i as usize)
    }

    /// Runs a command on the selected time. One that takes time out of the song renumbers the
    /// clips, so the clip selection goes; the others keep it, or hand over the clips they name.
    fn time_command(&mut self, command: &str) {
        if matches!(command, "playlist.cutTime" | "playlist.deleteTime") {
            self.playlist.selected.clear();
        }
        // (A paste lands nothing on a folded group's tracks.)
        self.clip_command(command, json!({"inSight": true}));
    }
}

/// The command whose key the playlist runs itself, on its selected clips: the app's shortcuts
/// leave it alone, as they could not tell it which clips.
pub(crate) const QUANTIZE: &str = "playlist.quantizeClips";

/// The second key of a grid command, while the command keeps its own shortcut: cleared or bound to
/// another key, the command has only the key it is given.
const ALIASES: [(&str, Key); 2] = [("playlist.cursorPlace", Key::Insert), ("playlist.cursorDelete", Key::Backspace)];

/// Whether the command `id` has the shortcut it comes with.
fn keeps_own(id: &str) -> bool {
    loopcraft_engine::COMMANDS.iter().find(|c| c.id == id).is_some_and(|c| !c.shortcut.is_empty() && loopcraft_engine::prefs::shortcut_of(id) == c.shortcut)
}

pub(super) fn bindings() -> Vec<(egui::KeyboardShortcut, &'static str)> {
    let mut bound = focus::bindings(PLAYLIST_GRID);
    bound.extend(ALIASES.iter().filter(|(id, _)| keeps_own(id)).map(|(id, key)| (egui::KeyboardShortcut::new(Modifiers::NONE, *key), *id)));
    bound
}

/// The keyboard on the grid ([`focus::Focus::canvas`]): a cursor a grid step (`step`) wide on one
/// track. The plain arrows move it (Left and Right with Ctrl a `bar`); with Shift they select the
/// clips between where it stood and where it goes. The rest are the grid's commands
/// (`playlist.cursor…`, [`PLAYLIST_GRID`]), by the shortcuts the user has given them: as they come,
/// Enter places what the picker has chosen (on a clip, selects it), Delete takes away the selection
/// or what is under the cursor, Alt and the arrows move those clips and the cursor along, + and −
/// move their end and Alt with + and − their start. While placing and deleting keep their own keys,
/// Insert and Backspace are Enter and Delete too. Ctrl adds a bar to horizontal moves and trims ([`focus::resolve`]).
fn keyboard(app: &mut LoopcraftApp, keys: &[(Modifiers, Key)], distances: impl Fn(u32) -> (u32, u32)) {
    let bound = bindings();
    for &(modifiers, key) in keys {
        // (As the key before left them.)
        let project = &app.session.project;
        let hidden = |t: usize| project.group_of(t).is_some_and(|g| g.folded);
        // A cursor left on a track since folded away works from the nearest one in sight (below,
        // else above); with none in sight the keys do nothing to the grid, as nothing is shown.
        let (tick, at) = app.playlist.cursor;
        let Some(track) = (at..project.tracks.len()).chain((0..at.min(project.tracks.len())).rev()).find(|t| !hidden(*t)) else { continue };
        app.playlist.cursor.1 = track;
        let (step, bar) = distances(tick);
        if let Some((id, by_bar)) = focus::resolve(&bound, modifiers, key) {
            grid_command(app, id, if by_bar { bar } else { step });
            continue;
        }
        let across = i64::from(if modifiers.command { bar } else { step });
        let (dtick, dtrack) = match key {
            Key::ArrowLeft => (-across, 0),
            Key::ArrowRight => (across, 0),
            Key::ArrowUp => (0, -1),
            Key::ArrowDown => (0, 1),
            _ => continue,
        };
        let last_track = project.tracks.len().saturating_sub(1) as i64;
        // Up and down step over the tracks of a folded group, which are out of sight.
        let mut next = track as i64 + dtrack;
        while dtrack != 0 && (0..=last_track).contains(&next) && hidden(next as usize) {
            next += dtrack;
        }
        let next = if (0..=last_track).contains(&next) { next } else { track as i64 };
        let to = ((i64::from(tick) + dtick).clamp(0, i64::from(loopcraft_project::MAX_TICK)) as u32, next as usize);
        if modifiers.shift {
            let clips = || project.clips.iter().enumerate().filter(|(_, clip)| !clip.frozen_original() && !hidden(clip.track));
            let from = *app.playlist.anchor.get_or_insert((tick, track));
            let (first, last, tracks) = (from.0.min(to.0), from.0.max(to.0).saturating_add(step), from.1.min(to.1)..=from.1.max(to.1));
            let inside = clips().filter(|(_, clip)| tracks.contains(&clip.track) && clip.start < last && clip.end() > first).map(|(i, _)| i).collect();
            app.playlist.selected = loopcraft_engine::workspace::grouped(project, inside, true);
        } else if app.playlist.anchor.take().is_some() {
            app.playlist.selected.clear();
        }
        app.playlist.cursor = to;
    }
}

/// Runs the grid command `id` at the cursor, a grid step being `step`: on the selection, if there
/// is one, else on what is under the cursor. What it selects (or moves) is the selection after it,
/// and the cursor goes where it says.
fn grid_command(app: &mut LoopcraftApp, id: &str, step: u32) {
    let (tick, track) = app.playlist.cursor;
    let mut params = json!({"tick": tick, "track": track, "step": step, "inSight": true});
    match id {
        "playlist.cursorPlace" => {
            // On a clip it is selected; else the picker's choice is placed, and nothing is selected.
            app.playlist.selected.clear();
            if let Some(automation) = app.playlist.source {
                params["automation"] = json!(automation);
            }
        }
        _ if !app.playlist.selected.is_empty() => params["clips"] = json!(app.playlist.selected),
        _ => {}
    }
    if id == "playlist.cursorDelete" {
        app.playlist.selected.clear();
        app.exec(id, params);
        return;
    }
    // (Clips that cannot go where they are asked to stay, and the cursor with them.)
    let cursor = app.clip_command(id, params).map(|done| done["cursor"].clone());
    if let Some([tick, track]) = cursor.as_ref().and_then(Value::as_array).map(Vec::as_slice)
        && let (Some(tick), Some(track)) = (tick.as_u64(), track.as_u64())
    {
        app.playlist.cursor = (u32::try_from(tick).unwrap_or(loopcraft_project::MAX_TICK), track as usize);
    }
}

/// The line a fade's level follows: from nothing at the clip's `corner` (at `floor`) to full
/// level `reach` pixels into the clip (at `top`), shaped as the fade is.
fn fade_line(corner: f32, reach: f32, top: f32, floor: f32, shape: FadeCurve) -> Vec<Pos2> {
    let steps = if shape == FadeCurve::Linear { 1 } else { FADE_STEPS };
    let at = |step: usize| step as f32 / steps as f32;
    (0..=steps).map(|step| pos2(corner + reach * at(step), floor + (top - floor) * shape.level(f64::from(at(step))) as f32)).collect()
}

/// A step drawing: the level written at each of the curve's ticks, with whether the stretch that
/// arrives there holds the level before it (Shift as the line was crossed), and the points that
/// makes.
#[derive(Default)]
struct StepStroke {
    levels: BTreeMap<u32, (f32, bool)>,
    len: usize,
}

impl StepStroke {
    /// Writes `level` at `tick`, unless the points that makes would not fit in `room(from, to)`, what
    /// the curve has for the stretch the stroke then spans. Whether it did.
    fn add(&mut self, tick: u32, level: f32, hold: bool, room: impl Fn(u32, u32) -> usize) -> bool {
        // A held line is two points (the level held, then the jump), but the first is one alone.
        let takes = |held: bool, alone: bool| 1 + usize::from(held && !alone);
        let alone = self.levels.range(..tick).next().is_none();
        let (gain, loss) = match self.levels.get(&tick) {
            Some(&(_, was)) => (takes(hold, alone), takes(was, alone)),
            // A new first line gives the one that was first a level to hold from.
            None if alone => (takes(hold, true) + self.levels.values().next().map_or(0, |&(_, held)| usize::from(held)), 0),
            None => (takes(hold, false), 0),
        };
        let len = self.len + gain - loss;
        let (lo, hi) = self.levels.keys().next().zip(self.levels.keys().next_back()).map_or((tick, tick), |(lo, hi)| (tick.min(*lo), tick.max(*hi)));
        if len > room(lo, hi) {
            return false;
        }
        self.levels.insert(tick, (level, hold));
        self.len = len;
        true
    }

    /// The points: one at each level, and before a held one the level before it, on its tick.
    fn points(&self) -> Vec<[f64; 2]> {
        let mut before = None;
        let mut points = Vec::with_capacity(self.len);
        for (tick, &(level, hold)) in &self.levels {
            if let Some(was) = before.filter(|_| hold) {
                points.push([f64::from(*tick), f64::from(was)]);
            }
            points.push([f64::from(*tick), f64::from(level)]);
            before = Some(level);
        }
        points
    }
}

/// What `playlist.crossfade` is asked to cross over: one clip with its neighbours, or several with each other.
fn crossing(clips: &[usize]) -> Value {
    if let [one] = clips { json!({"clip": one}) } else { json!({"clips": clips, "inSight": true}) }
}

/// A row of the pattern picker: its colour as a tab at the left end; filled under the pointer;
/// chosen, outlined in the accent with a mark at the edge of the list.
fn picked(p: &egui::Painter, picker: Rect, row: Rect, selected: bool, placing: bool, hovered: bool, color: egui::Color32) {
    if selected || hovered {
        p.rect_filled(row, t::RADIUS_SMALL, t::WINDOW_TITLE());
    }
    p.rect_filled(Rect::from_min_size(row.min + vec2(5.0, 9.0), vec2(3.0, row.height() - 18.0)), 1.5, color);
    if selected {
        p.rect_stroke(row, t::RADIUS_SMALL, Stroke::new(1.0, t::ACCENT()), StrokeKind::Inside);
    }
    // The arrow marks what a click on the grid places, picked for transposing or not.
    if placing {
        let y = row.center().y;
        p.add(Shape::convex_polygon(
            vec![pos2(picker.left(), y), pos2(picker.left() + 6.0, y - 5.0), pos2(picker.left() + 6.0, y + 5.0)],
            t::ACCENT(),
            Stroke::NONE,
        ));
    }
}

/// What [`track_menu`] answers for Rename…: a command no command has.
const RENAME: &str = "";

/// Opens a pattern for editing and brings its editor forward: what a double-click on a pattern clip
/// or a picker row (or Enter on one) does. One with notes the channel rack cannot edit as steps
/// (melodic notes, or steps past the last button a row has) opens in the piano roll, on the first
/// channel that has such notes; one the rack can edit opens there, unless the user always wants the
/// piano roll (then on the first channel with notes). Without notes on any channel the selected one
/// stays. A rack whose group filter hides every channel with notes in the pattern shows them all.
/// A piano roll opened from a clip scrolls to `at`, a tick of the pattern; from the picker it stays where it was.
fn open_pattern(app: &mut LoopcraftApp, project: &Project, index: usize, at: Option<u32>) {
    app.playlist.source = None;
    app.exec("pattern.select", json!({"pattern": index}));
    let notes = project.patterns.get(index).map(|pat| &pat.notes);
    let of = |ch: &Channel| notes.and_then(|n| n.get(&ch.id)).filter(|n| !n.is_empty());
    // How many step buttons a rack row has: once for the pattern, not for every channel it plays.
    let steps = rack::steps_of(project, index);
    let melodic = project.channels.iter().position(|ch| of(ch).is_some_and(|n| !rack::fits(steps, n)));
    let played: Vec<usize> = project.channels.iter().enumerate().filter(|(_, ch)| of(ch).is_some()).map(|(i, _)| i).collect();
    if let Some(channel) = melodic.or_else(|| played.first().copied()) {
        app.exec("channel.select", json!({"channel": channel}));
    }
    if melodic.is_some() || prefs::always_piano_roll() {
        app.piano.open_at = at;
        app.show_window(crate::Panel::PianoRoll);
        return;
    }
    if !played.is_empty() && !rack::shown(&app.session).iter().any(|i| played.contains(i)) {
        app.exec("channel.filter", json!({}));
    }
    app.show_window(crate::Panel::Rack);
}

/// The hints of a picker row and of its open key, `piano` when the user always wants the piano roll
/// (see [`open_pattern`]). The row's gesture to open comes first, so that a narrow hint bar still
/// shows it and what it does.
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

/// The menu of track `i` (`playlist.track<i>.menu.<item>`), from a right-click on its name or a
/// click on its menu key: the command chosen and its parameters ([`RENAME`] to rename it).
fn track_menu(app: &mut LoopcraftApp, ui: &mut Ui, project: &Project, i: usize, track: &Track) -> Option<(&'static str, Value)> {
    let menu = format!("playlist.track{i}.menu");
    let on = |key: &str, value: Value| json!({"track": i, key: value});
    let mut action = None;
    if widgets::menu_item(app, ui, &menu, "rename", "Rename…", true) {
        action = Some((RENAME, Value::Null));
    }
    if let Some(color) = widgets::color_menu(app, ui, &menu, track.color, "Track colour") {
        action = Some(("playlist.track", on("color", json!(color))));
    }
    let last = i + 1 == project.tracks.len();
    let armed = app.session.view.arrange.armed == Some(i);
    for (item, label, enabled, command, params) in [
        ("", "", true, "", Value::Null),
        ("mute", if track.muted { "Unmute" } else { "Mute" }, true, "playlist.track", on("muted", json!(!track.muted))),
        ("solo", "Solo", true, "playlist.soloTrack", json!({"track": i})),
        ("arm", "Arm for recording", !armed, "playlist.armTrack", json!({"track": i})),
        ("lock", if track.locked { "Unlock from content" } else { "Lock to content" }, true, "playlist.track", on("locked", json!(!track.locked))),
        // A frozen track plays one audio clip in place of its clips, which wait behind it.
        if project.clips.iter().any(|c| c.track == i && c.audio.frozen != 0) {
            ("unfreeze", "Unfreeze", true, "playlist.unfreezeTrack", json!({"track": i}))
        } else {
            ("freeze", "Freeze to audio", true, "playlist.freezeTrack", json!({"track": i, "background": true}))
        },
        ("", "", true, "", Value::Null),
        ("insert", "Insert track above", true, "playlist.insertTrack", json!({"track": i})),
        ("delete", "Delete track", project.tracks.len() > 1, "playlist.deleteTrack", json!({"track": i})),
        ("moveUp", "Move up", i > 0, "playlist.moveTrack", on("to", json!(i.saturating_sub(1)))),
        ("moveDown", "Move down", !last, "playlist.moveTrack", on("to", json!(i + 1))),
        ("", "", true, "", Value::Null),
        // A track not in a group starts one with the track below; one in a group takes the track
        // below into it from the group's last track, or leaves the group with all the others.
        match project.group_of(i) {
            None => ("group", "Group with the track below", !last, "playlist.groupTracks", json!({"from": i, "to": i + 1})),
            Some(group) => {
                let ends = project.tracks.get(i + 1).is_some_and(|below| below.group != group.id);
                ("groupBelow", "Take the track below into the group", ends, "playlist.groupTracks", json!({"from": i + 1, "to": i + 1, "group": group.id}))
            }
        },
        match project.group_of(i) {
            Some(group) => ("ungroup", "Ungroup", true, "playlist.ungroupTracks", json!({"group": group.id})),
            None => ("ungroup", "Ungroup", false, "", Value::Null),
        },
        ("", "", true, "", Value::Null),
    ] {
        if item.is_empty() {
            ui.separator();
        } else if widgets::menu_item(app, ui, &menu, item, label, enabled) {
            action = Some((command, params));
        }
    }
    // The heights by name; Alt+wheel over the track gives any other.
    let entry = widgets::sub_menu(ui, "Height", |ui| {
        for (name, points) in TRACK_HEIGHTS {
            let label = format!("{}{}", name.get(..1).unwrap_or_default().to_uppercase(), name.get(1..).unwrap_or_default());
            let row = widgets::MenuRow::new(label.as_str()).mark(widgets::Mark::Radio(track.height == points));
            if widgets::menu_entry(app, ui, &menu, name, &label, row, true) {
                action = Some(("playlist.trackHeight", json!({"track": i, "height": points})));
            }
        }
    });
    widgets::submenu(app, ui, &format!("{menu}.height"), "Height", &entry);
    // The mixer track audio dropped on the track plays into.
    let entry = widgets::sub_menu(ui, "Mixer track", |ui| {
        egui::ScrollArea::vertical().max_height(320.0).show(ui, |ui| {
            for at in std::iter::once(None).chain((0..project.mixer.len()).map(Some)) {
                let (item, label) = match at {
                    Some(at) => (at.to_string(), format!("{at} {}", crate::mixer::insert_name(&app.session, at))),
                    None => ("none".to_string(), "None".to_string()),
                };
                let row = widgets::MenuRow::new(label.as_str()).mark(widgets::Mark::Radio(track.insert == at));
                if widgets::menu_entry(app, ui, &format!("{menu}.mixer"), &item, &label, row, true) {
                    action = Some(("playlist.track", on("insert", json!(at))));
                }
            }
            // Opening the submenu gives its first row focus after layout. Compare with the
            // focus seen here on the last layout so a later wheel scroll can still move freely.
            let focused = ui.memory(|m| m.focused());
            let previous = ui.data_mut(|d| std::mem::replace(d.get_temp_mut_or_default(ui.scope_id().with("focus")), focused));
            if focused != previous
                && let Some(row) = focused.and_then(|id| ui.ctx().read_response(id))
                && row.layer_id == ui.layer_id()
            {
                row.scroll_to_me_animation(None, egui::style::ScrollAnimation::none());
            }
        });
    });
    widgets::submenu(app, ui, &format!("{menu}.mixer"), "Mixer track", &entry);
    action
}

/// The top of each playlist track from the top of the first row, then the foot of the last: a
/// group's header row ([`GROUP_H`]) comes above its first track, and a folded group's tracks take
/// no height.
fn rows(project: &Project) -> Vec<f32> {
    let mut y = 0.0;
    let mut tops = Vec::with_capacity(project.tracks.len() + 1);
    for i in 0..project.tracks.len() {
        if starts_group(project, i) {
            y += GROUP_H;
        }
        tops.push(y);
        y += shown_height(project, i);
    }
    tops.push(y);
    tops
}

/// Whether playlist track `i` is the first of a group: the group's header row comes above it.
fn starts_group(project: &Project, i: usize) -> bool {
    let Some(track) = project.tracks.get(i) else { return false };
    project.group_of(i).is_some() && i.checked_sub(1).and_then(|above| project.tracks.get(above)).is_none_or(|above| above.group != track.group)
}

/// The row of the track headers' arrow-key grid of track `i`'s header: the header row of a group
/// is the row before its first track's (`2 * i`), so Up and Down stop on it too.
fn header_row(i: usize) -> usize {
    2 * i + 1
}

/// How tall playlist track `i` is drawn: its height, or none while its group is folded.
fn shown_height(project: &Project, i: usize) -> f32 {
    let folded = project.group_of(i).is_some_and(|g| g.folded);
    project.tracks.get(i).map_or(0.0, |track| if folded { 0.0 } else { track.height })
}

/// The header row of a group of tracks, `band` wide from the header column across the grid: its
/// fold arrow, name and mute light at the left, and over the grid, while it is folded, where its
/// tracks' clips (`spans`, from x to x) lie.
fn group_row(
    app: &mut LoopcraftApp,
    ui: &mut Ui,
    (h, g): (&egui::Painter, &egui::Painter),
    band: Rect,
    (heads, grid): (Rect, Rect),
    (group, slot): (&TrackGroup, impl Fn(usize) -> focus::Cell),
    spans: impl Iterator<Item = (f32, f32)>,
) {
    let color = t::rgb_of(group.color);
    let lane = Rect::from_min_max(pos2(grid.left(), band.top()), band.right_bottom());
    g.rect_filled(lane, 0.0, color.gamma_multiply(0.12));
    if group.folded {
        let bar = lane.shrink2(vec2(0.0, 6.0));
        for (x0, x1) in spans {
            g.rect_filled(Rect::from_min_max(pos2(x0, bar.top()), pos2(x1.max(x0 + 1.0), bar.bottom())), 2.0, color.gamma_multiply(0.7));
        }
    }
    g.line_segment([lane.left_bottom(), lane.right_bottom()], line(t::GRID_LINE()));
    let head = Rect::from_min_size(pos2(heads.left() + 1.0, band.top() + 1.5), vec2(HEAD_W - 12.0, GROUP_H - 3.0));
    h.rect_filled(head, t::RADIUS_SMALL, widgets::mix(t::TRACK_HEADER(), color, 0.35));
    let id = format!("playlist.group{}", group.id);
    // The fold arrow: right while folded, down while open.
    let arrow = Rect::from_center_size(pos2(head.left() + 10.0, head.center().y), vec2(14.0, 14.0));
    if heads.contains(arrow.center()) {
        let hint = if group.folded { "Unfold the group: show its tracks" } else { "Fold the group: hide its tracks (their clips still play)" };
        let resp = widgets::hit(app, ui, &format!("{id}.fold"), arrow, Sense::click(), hint);
        app.focus.cell(ui, resp.id, slot(0));
        let ink = widgets::mix(t::TEXT_DIM(), t::TEXT(), widgets::hover(h, &resp));
        let c = arrow.center();
        let points = if group.folded {
            vec![c + vec2(-2.5, -4.0), c + vec2(3.5, 0.0), c + vec2(-2.5, 4.0)]
        } else {
            vec![c + vec2(-4.0, -2.5), c + vec2(4.0, -2.5), c + vec2(0.0, 3.5)]
        };
        h.add(Shape::convex_polygon(points, ink, Stroke::NONE));
        if resp.clicked() {
            app.exec("playlist.trackGroup", json!({"group": group.id, "folded": !group.folded}));
        }
    }
    let led = Rect::from_center_size(head.right_center() - vec2(12.0, 0.0), egui::Vec2::splat(15.0));
    let name_rect = Rect::from_min_max(pos2(arrow.right() + 2.0, head.top()), pos2(led.left() - 2.0, head.bottom()));
    let lettering = if group.muted { t::TEXT_DIM().gamma_multiply(0.6) } else { t::TEXT() };
    widgets::label(h, name_rect, &group.name, 13.0, lettering);
    let name_rect = name_rect.intersect(heads);
    let mut chosen: Option<(&str, Value)> = None;
    if name_rect.is_positive() {
        let resp = widgets::hit(app, ui, &format!("{id}.name"), name_rect, Sense::click(), "Track group: double-click to rename, right-click for its menu");
        app.focus.cell(ui, resp.id, slot(1));
        if resp.double_clicked() {
            chosen = Some((RENAME, Value::Null));
        }
        resp.context_menu(|ui| {
            let menu = format!("{id}.menu");
            if widgets::menu_item(app, ui, &menu, "rename", "Rename…", true) {
                chosen = Some((RENAME, Value::Null));
            }
            if let Some(color) = widgets::color_menu(app, ui, &menu, group.color, "Group colour") {
                chosen = Some(("playlist.trackGroup", json!({"group": group.id, "color": color})));
            }
            if widgets::menu_item(app, ui, &menu, "ungroup", "Ungroup", true) {
                chosen = Some(("playlist.ungroupTracks", json!({"group": group.id})));
            }
        });
    }
    match chosen {
        Some((RENAME, _)) => app.ask("Rename group", &group.name, "playlist.trackGroup", json!({"group": group.id})),
        Some((command, params)) => drop(app.exec(command, params)),
        None => {}
    }
    if heads.contains(led.center()) {
        let resp = widgets::led(app, ui, &format!("{id}.mute"), led, !group.muted, "Mute / unmute every track of the group");
        app.focus.cell(ui, resp.id, slot(2));
        if resp.clicked() {
            app.exec("playlist.trackGroup", json!({"group": group.id, "muted": !group.muted}));
        }
    }
}

/// The notches the wheel turned this frame with Alt held (a line of scrolling is one; up is more),
/// and whether Shift was held too.
fn alt_wheel(ui: &Ui) -> (f32, bool) {
    let line = ui.ctx().options(|o| o.input_options.line_scroll_speed).max(1.0);
    ui.input(|i| {
        i.events.iter().fold((0.0, false), |(sum, every), event| match event {
            egui::Event::MouseWheel { unit, delta, modifiers, .. } if modifiers.alt => {
                let turned = delta.x + delta.y;
                let notches = match unit {
                    egui::MouseWheelUnit::Line => turned,
                    egui::MouseWheelUnit::Point => turned / line,
                    egui::MouseWheelUnit::Page => turned * 3.0,
                };
                (sum + notches, every || modifiers.shift)
            }
            _ => (sum, every),
        })
    })
}

pub(crate) fn clip_name(project: &Project, source: &ClipSource) -> (String, [u8; 3]) {
    match source {
        ClipSource::Pattern { index } => project.patterns.get(*index).map_or(("?".into(), [90, 90, 90]), |p| (p.name.clone(), p.color)),
        ClipSource::Audio { channel } => project.channels.iter().find(|c| c.id == *channel).map_or(("?".into(), [90, 90, 90]), |c| (c.name.clone(), c.color)),
        ClipSource::Automation { index } => project.automation.get(*index).map_or(("?".into(), [90, 90, 90]), |a| (a.name.clone(), a.color)),
    }
}

/// The arrangement key of the title bar (`playlist.arrangement`). Its menu lists the arrangements
/// with the current one marked (`….<n>` shows another), then makes a new one, clones, renames,
/// moves or deletes the current one, or layers another into it: each an `arrangement.*` command.
fn arrangements(app: &mut LoopcraftApp, ui: &Ui, p: &egui::Painter, key: Rect, project: &Project) {
    const MENU: &str = "playlist.arrangement";
    let hint = "Arrangements: show and play another version of the song, or make one";
    let resp = widgets::strip_button(app, ui, p, MENU, key, None, false, hint);
    p.text(key.center() - vec2(5.0, 0.0), Align2::CENTER_CENTER, "ARR", font(10.5), t::TEXT_DIM());
    widgets::caret(p, key.right_center() - vec2(8.0, 0.0), t::TEXT_DIM());
    let (current, count) = (project.arrangement, project.arrangements.len());
    // A click on a list's scroll bar must not close it: its entries close it when chosen.
    egui::Popup::menu(&resp).close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside).show(|ui| {
        let moves = [("left", "Move up", current.checked_sub(1)), ("right", "Move down", Some(current + 1).filter(|to| *to < count))];
        for (item, label, command, params, enabled) in [
            ("add", "New arrangement", "arrangement.add", json!({}), true),
            ("clone", "Clone", "arrangement.clone", json!({}), true),
            (moves[0].0, moves[0].1, "arrangement.move", json!({"to": moves[0].2}), moves[0].2.is_some()),
            (moves[1].0, moves[1].1, "arrangement.move", json!({"to": moves[1].2}), moves[1].2.is_some()),
            ("delete", "Delete", "arrangement.remove", json!({}), count > 1),
        ] {
            if widgets::menu_item(app, ui, MENU, item, label, enabled) {
                app.exec(command, params);
            }
        }
        if widgets::menu_item(app, ui, MENU, "rename", "Rename…", true) {
            let name = project.arrangements.get(current).map_or("", |a| a.name.as_str());
            app.ask("Rename arrangement", name, "arrangement.rename", json!({}));
        }
        // Another arrangement's clips laid over this one's, from the time selection's start or the song's.
        if count > 1 {
            let entry = widgets::sub_menu(ui, "Layer in", |ui| {
                widgets::menu_scroll(ui, "playlist.arrangement.layer", |ui| {
                    for (n, arrangement) in project.arrangements.iter().enumerate().filter(|(n, _)| *n != current) {
                        if widgets::menu_item(app, ui, MENU, &format!("layer{n}"), &arrangement.name, true) {
                            app.exec("arrangement.layer", json!({"arrangement": n}));
                        }
                    }
                });
            });
            widgets::submenu(app, ui, &format!("{MENU}.layer"), "Layer in", &entry);
        }
        ui.separator();
        widgets::menu_scroll(ui, MENU, |ui| {
            for (n, arrangement) in project.arrangements.iter().enumerate() {
                let row = widgets::MenuRow::new(arrangement.name.as_str()).mark(widgets::Mark::Radio(n == current));
                if widgets::menu_entry(app, ui, MENU, &n.to_string(), &arrangement.name, row, true) {
                    app.exec("arrangement.select", json!({"arrangement": n}));
                }
            }
        });
    });
}

pub fn show(app: &mut LoopcraftApp, ui: &mut Ui) {
    let project = app.session.project.clone();
    // The title bar is the top of the panel; the rest is the body.
    let whole = ui.max_rect();
    ui.allocate_rect(whole, Sense::hover());
    let full = whole.with_min_y(app.dock.bar.bottom());
    let p = ui.painter().with_clip_rect(whole);
    p.rect_filled(full, 0.0, t::WINDOW());
    // The selection names clips by index: it holds only while no clip left or changed place.
    let view = &mut app.playlist;
    if view.held.stale(&project, |then, now| then.clips == now.clips) {
        view.selected.clear();
        view.menu = None;
    }
    // Patterns ▸ Select in playlist: the engine names the clips, the selection is kept here.
    if let Some(clips) = app.session.view.composer.select.take() {
        app.playlist.selected = clips;
    }

    // The tools in the title bar (the one in hand is view state: `inspect` shows it), then the follow toggle.
    let strip = app.dock.bar;
    let key_at = |slot: f32| Rect::from_center_size(pos2(strip.left() + 11.0 + 22.0 * slot, strip.center().y), vec2(21.0, 21.0));
    // Keep the docked tabs and window keys clear. Continue the strip below them when it fills.
    let mut right = strip.right() - app.dock.title_min - 4.0;
    let mut title_end = strip.left();
    let mut body_top = full.top();
    let mut offset = egui::Vec2::ZERO;
    let mut place = |key: Rect| {
        if key.right() + offset.x > right {
            offset = pos2(strip.left(), body_top + 2.0) - key.min;
            body_top += key.height() + 4.0;
            right = full.right() - 4.0;
        }
        let key = key.translate(offset);
        if offset == egui::Vec2::ZERO {
            title_end = key.right() + 4.0;
        }
        key
    };
    for (slot, (tool, name, hint)) in TOOLS.into_iter().enumerate() {
        let active = app.session.view.arrange.tool == tool;
        let key = place(key_at(slot as f32));
        if widgets::strip_button(app, ui, &p, &format!("playlist.tool.{name}"), key, Some(widgets::tool_icon(tool)), active, hint).clicked() {
            app.session.view.arrange.tool = tool;
        }
    }
    let follow = app.session.record.auto_scroll;
    let hint = "Follow the playhead: scroll along while the song plays";
    if widgets::strip_button(app, ui, &p, "playlist.follow", place(key_at(TOOLS.len() as f32 + 0.4)), Some(Icon::Follow), follow, hint).clicked() {
        app.exec("options.autoScroll", json!({}));
    }
    // The zooms, then the switches of the tempo and signature lane and of step drawing: keys with
    // a caption. A switch tells assistive technology whether it is on.
    let (lane_on, step_draw) = (app.session.view.arrange.tempo_lane, app.session.view.arrange.step_draw);
    let captioned = [
        ("playlist.zoom.fit", "FIT", "Zoom to fit the song", "playlist.zoomFit", None),
        ("playlist.zoom.selection", "SEL", "Zoom to the selected clips or time", "playlist.zoomSelection", None),
        (
            "playlist.tempoLane",
            "BPM",
            "Tempo and time signature lane: the tempo along the song and its changes of signature, under the ruler",
            "playlist.tempoLane",
            Some(lane_on),
        ),
        (
            "playlist.stepDraw",
            "STEP",
            "Step drawing: the pencil's drag through an automation clip writes a point on each grid line it crosses; with Shift, levels that hold until the next",
            "playlist.stepDraw",
            Some(step_draw),
        ),
    ];
    let keys = captioned.len() as f32 + 1.0;
    for (n, (id, caption, label, command, switch)) in captioned.into_iter().enumerate() {
        let key = Rect::from_min_size(key_at(TOOLS.len() as f32 + 1.6).min + vec2(33.0 * n as f32, 0.0), vec2(31.0, 21.0));
        let key = place(key);
        let on = switch == Some(true);
        let resp = widgets::strip_button(app, ui, &p, id, key, None, on, &widgets::shortcut_hint(label, command));
        if let Some(on) = switch {
            widgets::access(app, ui, resp.id, |node| node.set_toggled(on.into()));
        }
        p.text(key.center(), Align2::CENTER_CENTER, caption, font(10.5), if on { t::TEXT_DARK() } else { t::TEXT_DIM() });
        if resp.clicked() {
            app.exec(command, json!({"clips": app.playlist.selected, "inSight": true}));
        }
    }
    let stretch_on = app.session.view.arrange.stretch_mode;
    let str_key = Rect::from_min_size(key_at(TOOLS.len() as f32 + 1.6).min + vec2(33.0 * captioned.len() as f32, 0.0), vec2(31.0, 21.0));
    let str_key = place(str_key);
    let str_resp = widgets::strip_button(
        app,
        ui,
        &p,
        "playlist.stretch",
        str_key,
        None,
        stretch_on,
        "STR: stretch mode. Drag either edge of an audio clip to stretch it instead of trimming (or hold Shift)",
    );
    widgets::access(app, ui, str_resp.id, |node| node.set_toggled(stretch_on.into()));
    p.text(str_key.center(), Align2::CENTER_CENTER, "STR", font(10.5), if stretch_on { t::TEXT_DARK() } else { t::TEXT_DIM() });
    if str_resp.clicked() {
        app.exec("playlist.stretchMode", json!({}));
    }
    let arrangement = Rect::from_min_size(key_at(TOOLS.len() as f32 + 1.6).min + vec2(33.0 * keys + 6.0, 0.0), vec2(44.0, 21.0));
    let key = Rect::from_min_size(arrangement.right_top() + vec2(6.0, 0.0), vec2(84.0, 21.0));
    arrangements(app, ui, &p, place(arrangement), &project);
    let key = place(key);
    app.dock.tools_end(title_end, strip.right());
    let rect = full.with_min_y(body_top);
    let local = app.session.view.arrange.snap;
    crate::snap_picker(app, ui, "playlist.snap", key, local);
    let tool = app.session.view.arrange.tool;
    let (ctrl, shift, alt) = ui.input(|i| (i.modifiers.command, i.modifiers.shift, i.modifiers.alt));

    // Pattern picker. To the keyboard its rows are one Tab stop, walked by Up and Down, as are the
    // track headers (a column each for the name, the padlock, the arm light and the mute light).
    // (The grid keeps the room it needs: a narrow playlist has a narrower picker.)
    let picker = Rect::from_min_size(rect.min, vec2((rect.width() - HEAD_W - 400.0).clamp(PICK_MIN, PICK_W), rect.height()));
    let (listed, headed) = (egui::Id::unique("playlist.picker"), egui::Id::unique("playlist.heads"));
    let item = |row: usize| focus::Cell::at(listed, 0, row).stop(listed);
    p.rect_filled(picker, 0.0, t::INSET());
    let (row_hint, key_hint) = open_hints(prefs::always_piano_roll());
    if app.session.view.arrange.pattern_picks.is_some() && app.playlist.picks_held.stale(&project, |then, now| then.patterns == now.patterns) {
        app.session.view.arrange.pattern_picks = None;
    }
    // The patterns a picker row's Transpose… acts on.
    let mut transpose = None;
    for (i, pat) in project.patterns.iter().enumerate() {
        let row = Rect::from_min_size(picker.min + vec2(6.0, 6.0 + PICK_ROW * i as f32), vec2(picker.width() - 12.0, PICK_ROW - 3.0));
        if row.bottom() > picker.bottom() {
            break;
        }
        // From the keyboard Space selects the focused row, as a click does, and Enter opens it, as a
        // double-click does. (Which key pressed it is read before the press spends the key.)
        let enter = ui.input(|i| i.modifiers.is_none() && i.key_pressed(Key::Enter));
        let resp = widgets::hit(app, ui, &format!("playlist.pattern{i}"), row, Sense::click(), row_hint);
        app.focus.cell(ui, resp.id, item(i));
        let placing = app.session.pattern == i && app.playlist.source.is_none();
        let selected = app.session.view.arrange.pattern_picks.as_ref().map_or(placing, |picks| picks.contains(&i));
        // To a screen reader the row is the pattern by name, a button that is pressed while the
        // pattern is the one selected for placing, or one of those picked (pressing it selects it).
        // The one a click on the grid places says so, picked or not.
        widgets::access(app, ui, resp.id, |node| {
            node.set_label(pat.name.as_str());
            node.set_toggled(selected.into());
            if placing {
                node.set_description(format!("Placed by a click on the grid. {row_hint}"));
            }
        });
        picked(&p, picker, row, selected, placing, resp.contains_pointer(), t::rgb_of(pat.color));
        // The key at its right end opens it, as a double-click does: a control of its own, so that
        // assistive technology, which presses a row, can open one as well as select it.
        let key = Rect::from_center_size(pos2(row.right() - PICK_ROW / 2.0, row.center().y), vec2(20.0, 20.0));
        let name = Rect::from_min_max(row.min + vec2(15.0, 0.0), pos2(key.left() - 2.0, row.bottom()));
        widgets::label(&p, name, &pat.name, 13.5, if selected { t::TEXT() } else { t::TEXT_DIM() });
        let lit = selected || resp.contains_pointer();
        let open =
            widgets::bare_button(app, ui, &format!("playlist.pattern{i}.open"), key, Icon::Draw, false, if lit { t::TEXT() } else { t::TEXT_DIM() }, key_hint);
        app.focus.cell(ui, open.id, focus::Cell::at(listed, 1, i).stop(listed));
        widgets::access(app, ui, open.id, |node| node.set_label(format!("Open {} for editing", pat.name)));
        let keyed = resp.clicked() && !resp.clicked_by(PointerButton::Primary);
        if resp.clicked() && (ctrl || shift) {
            // Ctrl+click adds or takes away one; Shift+click picks the run from the selected pattern.
            let from = app.session.pattern.min(project.patterns.len() - 1);
            let picks = &mut app.session.view.arrange.pattern_picks;
            if shift {
                *picks = Some((from.min(i)..=from.max(i)).collect());
            } else {
                let picks = picks.get_or_insert_with(|| app.playlist.source.is_none().then_some(from).into_iter().collect());
                if let Some(at) = picks.iter().position(|p| *p == i) {
                    picks.remove(at);
                } else {
                    picks.push(i);
                }
            }
            app.playlist.picks_held.keep(&project);
        } else if resp.double_clicked() || keyed && enter || open.clicked() {
            open_pattern(app, &project, i, None);
        } else if resp.clicked() {
            app.session.view.arrange.pattern_picks = None;
            app.playlist.source = None;
            app.exec("pattern.select", json!({"pattern": i}));
        }
        resp.context_menu(|ui| {
            if widgets::menu_item(app, ui, &format!("playlist.pattern{i}.menu"), "transpose", "Transpose…", true) {
                // The picked patterns when the row is one of them, else the row's alone.
                transpose = Some(app.session.view.arrange.pattern_picks.as_ref().filter(|picks| picks.contains(&i)).cloned().unwrap_or_else(|| vec![i]));
            }
        });
    }
    if let Some(patterns) = transpose {
        crate::pianotools::open(app, "transposePatterns", &json!({"patterns": patterns}));
    }
    // Automation clips follow the patterns in the picker.
    app.playlist.source = app.playlist.source.filter(|i| *i < project.automation.len());
    for (i, auto) in project.automation.iter().enumerate() {
        let row =
            Rect::from_min_size(picker.min + vec2(6.0, 14.0 + PICK_ROW * (project.patterns.len() + i) as f32), vec2(picker.width() - 12.0, PICK_ROW - 3.0));
        if row.bottom() > picker.bottom() {
            break;
        }
        let resp = widgets::hit(
            app,
            ui,
            &format!("playlist.automation{i}"),
            row,
            Sense::click(),
            "Automation clip: click to select it, then click the grid to place it; right-click to delete",
        );
        app.focus.cell(ui, resp.id, item(project.patterns.len() + i));
        let selected = app.playlist.source == Some(i);
        picked(&p, picker, row, selected, selected, resp.hovered(), t::rgb_of(auto.color));
        let mark = Rect::from_min_size(row.min, vec2(4.0, row.height()));
        p.line_segment([mark.right_bottom() + vec2(6.0, -8.0), mark.right_top() + vec2(14.0, 8.0)], Stroke::new(1.3, t::rgb_of(auto.color)));
        widgets::label(&p, Rect::from_min_max(row.min + vec2(24.0, 0.0), row.max), &auto.name, 13.5, if selected { t::TEXT() } else { t::TEXT_DIM() });
        if resp.clicked() {
            app.playlist.source = Some(i);
        }
        if resp.secondary_clicked() {
            app.exec("automation.remove", json!({"automation": i}));
        }
    }

    // The overview over the ruler; under it the marker lane while there are markers to show, then
    // the tempo and signature lane while it is switched on. The scroll bar down runs at the right.
    let top = rect.top() + overview::HEIGHT;
    let ruler = Rect::from_min_max(pos2(picker.right() + HEAD_W, top), pos2(rect.right(), top + RULER_H));
    let marks = markerlane::shown(&project, lane_on);
    let marked = Rect::from_min_size(ruler.left_bottom(), vec2(ruler.width(), if marks.is_empty() { 0.0 } else { markerlane::HEIGHT }));
    let lane = Rect::from_min_size(marked.left_bottom(), vec2(ruler.width(), if lane_on { tempolane::HEIGHT } else { 0.0 }));
    let grid = Rect::from_min_max(lane.left_bottom(), pos2(rect.right() - SCROLL, rect.bottom()));
    let heads = Rect::from_min_max(pos2(picker.right(), grid.top()), grid.left_bottom());
    // The bars of the song, each as long as the signature in force there makes it; `bar` is one of
    // the project's own signature, for what only needs a rough measure.
    let (bars, bar) = (project.bars(), project.bar_ticks());
    // The top of each track, then the foot of the last. A group's header row sits above its first
    // track, and the tracks of a folded group take no height.
    let tops = rows(&project);
    // A clip on a folded track is out of reach: it leaves the selection as its group folds.
    let reach = |i: &usize| project.clips.get(*i).is_some_and(|c| !project.group_of(c.track).is_some_and(|g| g.folded));
    app.playlist.selected.retain(reach);
    let rows_h = tops.last().copied().unwrap_or(0.0);
    let max_scroll_y = (rows_h - grid.height()).max(0.0);
    let pinned = app.input_batched() || app.playlist.sweep.pins_view(ui) || app.playlist.knife.pins_view(ui);
    // The row of the track headers an arrow sends the keyboard to (a track's header or a group's
    // header row) comes into sight before the headers are laid out. A folded group's tracks take
    // no height: the first row shown beyond them, the way the arrow goes, comes into sight instead.
    let heading = app.focus.heading(headed).and_then(|(_, row, down)| {
        let shown = |r: &usize| if r.is_multiple_of(2) { starts_group(&project, r / 2) } else { shown_height(&project, r / 2) > 0.0 };
        let row = if down < 0 { (0..=row).rev().find(shown) } else { (row..2 * project.tracks.len()).find(shown) }?;
        let top = *tops.get(row / 2)?;
        Some(if row.is_multiple_of(2) { (top - GROUP_H, top) } else { (top, top + shown_height(&project, row / 2)) })
    });
    {
        let view = &mut app.playlist;
        if let Some((top, foot)) = heading {
            view.scroll_y = view.scroll_y.max(foot - grid.height()).min(top);
        }
        view.scroll_y = view.scroll_y.clamp(0.0, max_scroll_y);
        // A zoom command names the stretch of song to show, with a little air after it.
        if let Some((from, to)) = app.session.view.arrange.show.take() {
            view.px_per_tick = (grid.width() / (to.saturating_sub(from).max(1) as f32 * 1.04)).clamp(ZOOM.0, ZOOM.1);
            view.scroll = from as f32;
        }
        if app.session.record.auto_scroll && app.session.song_mode && app.transport.playing && !pinned {
            crate::follow(&mut view.scroll, app.transport.tick as f32, grid.width() / view.px_per_tick, bar, app.session.record.smooth_scroll);
        }
    }
    let (ppt, scroll, scroll_y) = (app.playlist.px_per_tick, app.playlist.scroll, app.playlist.scroll_y);
    let x_of = |tick: f32| grid.left() + (tick - scroll) * ppt;
    let tick_of = |x: f32| scroll + (x - grid.left()) / ppt;
    // A clip on a track the project does not have (a damaged file) draws below the last one.
    let y_of = |track: usize| grid.top() + tops.get(track).copied().unwrap_or(rows_h) - scroll_y;
    // (Not the gap to the next track's top, which takes in the header row of a group below it.)
    let h_of = |track: usize| if track < project.tracks.len() { shown_height(&project, track) } else { TRACK_H };
    // The track shown at a height: over a group's header row or past the last, the one shown
    // nearest above. With none shown (every track folded away), one the playlist does not have:
    // whatever is asked of it is refused, and nothing lands out of sight.
    let track_of = |y: f32| {
        let (at, shown) = (y - grid.top() + scroll_y, |i: &usize| h_of(*i) > 0.0);
        let mut tracks = 0..project.tracks.len();
        let above = tracks.clone().filter(shown).take_while(|i| tops.get(*i).is_some_and(|top| *top <= at)).last();
        above.or_else(|| tracks.find(shown)).unwrap_or(project.tracks.len())
    };
    // The track whose lane is at a height, for what is put down there: none over a group's
    // header row (a folded group's overview included), past the last, or with every track folded.
    let lane_of = |y: f32| {
        let at = y - grid.top() + scroll_y;
        (0..project.tracks.len()).find(|i| h_of(*i) > 0.0 && tops.get(*i).is_some_and(|top| (*top..top + h_of(*i)).contains(&at)))
    };
    // Alt takes edits off the grid, whose bars and beats are those of the signature in force at the place.
    // The playlist's own snap, or the toolbar's while it follows that.
    let mode = app.session.view.arrange.snap.unwrap_or(app.session.view.snap);
    // Line follows the zoom.
    let adaptive = |s: &Section| Snap::playlist_line(ppt, s);
    let snap_cell = |s: &Section| mode.cell(adaptive(s), s.beat, s.len);
    let cell = |s: &Section| if alt { 1 } else { snap_cell(s) };
    // The least a clip is dragged to: a cell of the project's own signature.
    let snap_to = cell(&bars.base);
    // The grid line at or before a song position, and the one nearest a pointer position.
    let on_grid = |tick: f32| bars.grid_lines(tick as u32, cell).0;
    let nearest = |x: f32| {
        let tick = f64::from(tick_of(x));
        let (before, after) = bars.grid_lines(tick as u32, cell);
        if tick - f64::from(before) < f64::from(after) - tick { before } else { after }
    };

    // Grid.
    let g = p.with_clip_rect(grid);
    g.rect_filled(grid, 0.0, t::GRID());
    let r = p.with_clip_rect(ruler);
    r.rect_filled(ruler, 0.0, t::RULER());
    let (first_bar, last_tick) = (bars.locate(scroll.max(0.0) as u32).0, tick_of(grid.right()).max(0.0) as u32);
    for (b, from) in (first_bar..u32::MAX).map(|b| (b, bars.bar_tick(b))).take_while(|(_, from)| *from <= last_tick) {
        let s = bars.at(from);
        let (x, wide) = (x_of(from as f32), s.len as f32 * ppt);
        // Thin the bar numbers out when zoomed far out.
        let label_every = ((36.0 / wide).ceil() as u32).max(1);
        if b / 4 % 2 == 1 {
            g.rect_filled(Rect::from_min_max(pos2(x, grid.top()), pos2(x + wide, grid.bottom())), 0.0, t::GRID_ALT());
        }
        if b % label_every == 0 {
            let size = if b % 4 == 0 { 15.0 } else { 13.0 };
            r.text(pos2(x + 3.0, ruler.center().y), Align2::LEFT_CENTER, (b + 1).to_string(), font(size), if b % 4 == 0 { t::TEXT() } else { t::TEXT_DIM() });
        }
    }
    // The lines of each signature's snap grid, counted from its start as the snap counts: bar lines
    // on it strongest, bar lines between its lines and its beats fainter, the rest faintest.
    let ends = bars.sections().skip(1).map(|next| next.tick.saturating_sub(1)).chain([u32::MAX]);
    for (s, end) in bars.sections().zip(ends) {
        let span = (s.tick.max(scroll.max(0.0) as u32), end.min(last_tick));
        let wide = s.len as f32 * ppt;
        for (tick, mark) in crate::grid_marks(s.tick, span, (s.len, s.beat), crate::drawn_grid(snap_cell(s), adaptive(s), ppt)) {
            let stroke = match mark {
                crate::Mark::Bar => Stroke::new(if wide > 40.0 { 2.0 } else { 1.0 }, t::GRID_BAR()),
                crate::Mark::Beat => line(t::GRID_LINE()),
                crate::Mark::Sub => line(t::GRID_LINE().gamma_multiply(0.5)),
            };
            let x = x_of(tick as f32);
            g.line_segment([pos2(x, grid.top()), pos2(x, grid.bottom())], stroke);
        }
    }
    if lane_on {
        let head = Rect::from_min_max(pos2(picker.right(), lane.top()), lane.left_bottom());
        tempolane::show(app, ui, &project, &bars, &tempolane::Place { lane, head, scroll, ppt });
    }
    // The time selection and the loop region: each a band over the ruler and, fainter, down the grid.
    let time = app.session.view.arrange.time;
    for ((from, to), color) in [(time, t::TEXT()), (app.session.loop_range, t::ACCENT())].into_iter().filter_map(|(span, color)| Some((span?, color))) {
        let (x0, x1) = (x_of(from as f32), x_of(to as f32));
        r.rect_filled(Rect::from_min_max(pos2(x0, ruler.top()), pos2(x1, ruler.bottom())), 0.0, color.gamma_multiply(0.35));
        g.rect_filled(Rect::from_min_max(pos2(x0, grid.top()), pos2(x1, grid.bottom())), 0.0, color.gamma_multiply(0.07));
        for x in [x0, x1] {
            p.with_clip_rect(ruler.union(grid)).line_segment([pos2(x, ruler.top()), pos2(x, grid.bottom())], line(color.gamma_multiply(0.7)));
        }
    }

    // Track headers and row separators. The track whose header a drag out of the browser is over, and the header's block.
    let mut dropped_on_head = None;
    let h = p.with_clip_rect(heads);
    for (i, track) in project.tracks.iter().enumerate() {
        let (y, tall) = (y_of(i), h_of(i));
        if y - GROUP_H > grid.bottom() {
            break;
        }
        if let Some(group) = project.group_of(i).filter(|_| starts_group(&project, i)) {
            let band = Rect::from_min_max(pos2(heads.left(), y - GROUP_H), pos2(grid.right(), y));
            let clips = project.clips.iter().filter(|c| project.tracks.get(c.track).is_some_and(|t| t.group == group.id));
            let slot = |col: usize| focus::Cell::at(headed, col, header_row(i) - 1).stop(headed);
            group_row(app, ui, (&h, &g), band, (heads, grid), (group, slot), clips.map(|c| (x_of(c.start as f32), x_of(c.end() as f32))));
        }
        if y > grid.bottom() {
            break;
        }
        if tall <= 0.0 || y + tall < grid.top() {
            continue;
        }
        // A header is a block of its own, with a gap to the next and to the grid.
        let head = Rect::from_min_size(pos2(heads.left() + 1.0, y + 1.5), vec2(HEAD_W - 12.0, tall - 3.0));
        let near = f32::from(u8::from(ui.rect_contains_pointer(head.intersect(heads))));
        h.rect_filled(head, t::RADIUS_SMALL, widgets::mix(t::TRACK_HEADER(), t::HAIRLINE(), 0.25 * near));
        h.rect_filled(Rect::from_min_size(head.min + vec2(3.0, 4.0), vec2(3.0, (tall - 11.0).max(4.0))), 1.5, t::rgb_of(track.color));
        // A track two lines tall has its name on the first and, on the second, its menu key, the
        // padlock, the arm light and the mute light. A shorter one keeps the name and the mute light.
        let two = tall >= TWO_LINES;
        let led_at = if two { head.right_bottom() - vec2(14.0, 12.0) } else { head.right_center() - vec2(14.0, 0.0) };
        let (arm_at, lock_at) = (led_at - vec2(18.0, 0.0), led_at - vec2(34.0, 0.0));
        let name_rect =
            Rect::from_min_max(head.min, pos2(head.right() - if two { 6.0 } else { ONE_LINE_NAME }, if two { head.top() + 22.0 } else { head.bottom() }));
        let name = if track.name.is_empty() { format!("Track {}", i + 1) } else { track.name.clone() };
        let lettering = if track.muted { t::TEXT_DIM().gamma_multiply(0.6) } else { t::TEXT_DIM() };
        widgets::label(&h, name_rect.with_min_x(head.left() + 9.0).with_min_y(head.top() + 1.0), &name, 14.0, lettering);
        let name_rect = name_rect.intersect(heads);
        // (Columns in the order laid out, without a gap where a track has no padlock.)
        let slot = |col: usize| focus::Cell::at(headed, col, header_row(i)).stop(headed);
        let after_lock = usize::from(track.locked);
        let id = format!("playlist.track{i}");
        // The track's whole row of the header column (the gaps around the block and the strip up
        // to the grid too) takes a drag out of the browser. It only senses the pointer, so the name
        // and the keys over it, laid out after it, keep their clicks.
        let whole_head = Rect::from_min_size(pos2(heads.left(), y), vec2(heads.width(), tall)).intersect(heads);
        if whole_head.is_positive() {
            let hint = "Track header: drop a sound, a pattern or an automation clip from the browser here to place it on this track at the playhead, or an effect to add it to the mixer track the track is linked to";
            let resp = widgets::hit(app, ui, &format!("{id}.head"), whole_head, Sense::hover(), hint);
            if app.drag.is_some() && resp.contains_pointer() {
                dropped_on_head = Some((i, head));
            }
        }
        let mut chosen: Option<(&str, Value)> = None;
        if name_rect.is_positive() {
            let resp =
                widgets::hit(app, ui, &format!("{id}.name"), name_rect, Sense::click(), "Track: double-click (or Enter) to rename, right-click for its menu");
            if app.drag.is_some() && resp.contains_pointer() {
                dropped_on_head = Some((i, head));
            }
            app.focus.cell(ui, resp.id, slot(0));
            // (A press from the keyboard is no click of the mouse: Enter renames, as a double-click does.)
            if resp.double_clicked() || resp.clicked() && !resp.clicked_by(PointerButton::Primary) {
                chosen = Some((RENAME, Value::Null));
            }
            resp.context_menu(|ui| chosen = track_menu(app, ui, &project, i, track).or(chosen.take()));
        }
        // The menu key: the same menu from a click.
        let more = Rect::from_min_size(pos2(head.left() + 9.0, led_at.y - 7.0), vec2(20.0, 14.0));
        if two && heads.contains_rect(more) {
            let resp = widgets::hit(
                app,
                ui,
                &format!("{id}.more"),
                more,
                Sense::click(),
                "Track menu: rename, colour, mute, solo, lock, freeze, height, mixer track, insert, delete, move",
            );
            app.focus.cell(ui, resp.id, slot(1));
            let ink = widgets::mix(t::TEXT_DIM(), t::TEXT(), widgets::hover(&h, &resp));
            for dot in [-4.0, 0.0, 4.0] {
                h.circle_filled(more.center() + vec2(dot, 0.0), 1.3, ink);
            }
            egui::Popup::menu(&resp).show(|ui| chosen = track_menu(app, ui, &project, i, track).or(chosen.take()));
        }
        match chosen {
            Some((RENAME, _)) => app.ask("Rename track", &name, "playlist.track", json!({"track": i})),
            Some((command, params)) => drop(app.exec(command, params)),
            None => {}
        }
        // A track locked to its content wears a padlock; a click takes it off.
        let lock = Rect::from_center_size(lock_at, vec2(11.0, 11.0));
        if two && track.locked && heads.contains(lock.center()) {
            let hint = "Locked to its content: it takes only clips of what it already holds. Click to unlock";
            let resp = widgets::hit(app, ui, &format!("playlist.track{i}.lock"), lock, Sense::click(), hint);
            app.focus.cell(ui, resp.id, slot(2));
            widgets::padlock(&h, lock, widgets::mix(t::ACCENT(), t::TEXT(), widgets::hover(&h, &resp)));
            if resp.clicked() {
                app.exec("playlist.track", json!({"track": i, "locked": false}));
            }
        }
        // The record-arm light: audio takes go to the one track that wears it lit.
        let arm = Rect::from_center_size(arm_at, vec2(11.0, 11.0));
        if two && heads.contains(arm.center()) {
            let hint = "Arm this track for recording: audio takes land on it, named after it. One track at a time";
            let resp = widgets::hit(app, ui, &format!("playlist.track{i}.arm"), arm, Sense::click(), hint);
            app.focus.cell(ui, resp.id, slot(2 + after_lock));
            widgets::light(&h, arm.center(), if resp.is_pointer_button_down_on() { 2.3 } else { 3.0 }, t::RECORD(), app.session.view.arrange.armed == Some(i));
            if resp.clicked() {
                app.exec("playlist.armTrack", json!({"track": i}));
            }
        }
        let led = Rect::from_center_size(led_at, egui::Vec2::splat(17.0));
        if heads.contains(led.center()) {
            let hint = "Mute / unmute this track; right-click to solo (again brings the others back)";
            let resp = widgets::led(app, ui, &format!("playlist.track{i}.mute"), led, !track.muted, hint);
            app.focus.cell(ui, resp.id, slot(3 + after_lock));
            if resp.clicked() {
                app.exec("playlist.track", json!({"track": i, "muted": !track.muted}));
            }
            if resp.secondary_clicked() {
                app.exec("playlist.soloTrack", json!({"track": i}));
            }
        }
        g.line_segment([pos2(grid.left(), y + tall), pos2(grid.right(), y + tall)], line(t::GRID_LINE()));
    }

    // Alt+wheel over a track's header or the grid makes the track taller or shorter, a notch at a
    // time; with Shift too, every track. One turn of the wheel is one undo step.
    let (notches, every) = alt_wheel(ui);
    let rows = heads.union(grid);
    if notches != 0.0
        && let Some(pos) = ui.input(|i| i.pointer.hover_pos()).filter(|pos| rows.contains(*pos) && ui.rect_contains_pointer(rows))
    {
        let (now, (last, carry)) = (ui.input(|i| i.time), app.playlist.wheel);
        let carry = if now - last > WHEEL_GESTURE {
            app.gesture += 1;
            notches
        } else {
            carry + notches
        };
        let whole = carry.trunc();
        app.playlist.wheel = (now, carry - whole);
        let track = track_of(pos.y);
        if let Some(from) = project.tracks.get(track).map(|track| track.height).filter(|_| whole != 0.0) {
            let mut params = json!({"height": from + HEIGHT_NOTCH * whole, "drag": app.drag_key("trackHeight")});
            if !every {
                params["track"] = json!(track);
            }
            app.exec("playlist.trackHeight", params);
        }
    }

    // Clips.
    let clip_rect = |c: &loopcraft_project::Clip| {
        let top = y_of(c.track);
        Rect::from_min_max(pos2(x_of(c.start as f32), top + 1.0), pos2(x_of(c.end() as f32) - 1.0, top + h_of(c.track) - 1.0))
    };
    // The edge of a clip a press at `x` takes hold of: its start (`true`), its end, or neither.
    let edge_at = |x: f32, cr: Rect| {
        if x > cr.right() - EDGE { Some(false) } else { (x < cr.left() + EDGE && cr.width() > 3.0 * EDGE).then_some(true) }
    };
    // Where the curve of an automation clip lies inside it: under the title bar, down to the foot.
    let curve_of = |c: &loopcraft_project::Clip, cr: Rect| autocurve::Frame {
        origin: x_of(c.start as f32 - c.offset as f32),
        ppt,
        floor: cr.bottom() - 3.0,
        ceiling: cr.top() + CLIP_TITLE + 3.0,
    };
    // The menu buttons on the clips' title bars; they take the pointer after the grid, so on top of it.
    let mut menu_buttons: Vec<(usize, Rect)> = Vec::new();
    // The fade handles of the audio clips, likewise: clip, whether it is the fade out, and where.
    let mut fade_handles: Vec<(usize, bool, Rect)> = Vec::new();
    // And their gain handles; and the clips in sight that fade out, which may cross into another.
    let (mut gain_handles, mut fading): (Vec<(usize, Rect)>, Vec<usize>) = Default::default();
    // The clips a frozen track's audio stands for stay out of sight, and out of the pointer's way,
    // as do those of a folded group's tracks.
    let shown = |clip: &loopcraft_project::Clip| !clip.frozen_original() && h_of(clip.track) > 0.0;
    for (i, clip) in project.clips.iter().enumerate().filter(|(_, clip)| shown(clip)) {
        let cr = clip_rect(clip);
        if !cr.intersects(grid) {
            continue;
        }
        app.register(&format!("playlist.clip{i}"), cr.intersect(grid));
        focus::item(app, ui, egui::Id::unique(("playlist.clip", i)), cr.intersect(grid), || {
            // In the bars of the signature in force where the clip starts.
            let metre = bars.at(clip.start);
            let place = focus::place(metre.bar_of(clip.start).saturating_mul(metre.len).saturating_add(metre.offset(clip.start)), clip.len, metre.len);
            (format!("{}, track {}, {place}", clip_name(&project, &clip.source).0, clip.track + 1), app.playlist.selected.contains(&i))
        });
        let (mut name, rgb) = clip_name(&project, &clip.source);
        if clip.audio.gain != 0.0 {
            name = format!("{name}  {:+.1} dB", clip.audio.gain);
        }
        if clip.audio.frozen != 0 {
            name = format!("{name}  (frozen)");
        }
        let muted = clip.muted || !project.track_audible(clip.track);
        // A muted clip is a faint shape of itself: its colour goes most of the way to the grid's.
        let (color, ink) = if muted { (widgets::mix(t::rgb_of(rgb), t::GRID(), 0.65), 0.4) } else { (t::rgb_of(rgb), 1.0) };
        // A clip is square at the foot, and its body is its colour well into the dark.
        let corners = egui::CornerRadius { nw: 4, ne: 4, sw: 0, se: 0 };
        g.rect_filled(cr, corners, widgets::mix(color, egui::Color32::BLACK, 0.55));
        g.rect_filled(Rect::from_min_size(cr.min, vec2(cr.width(), CLIP_TITLE.min(cr.height()))), corners, color);
        g.line_segment([cr.left_top() + vec2(2.0, 1.5), cr.right_top() + vec2(-2.0, 1.5)], line(egui::Color32::from_white_alpha(if muted { 24 } else { 80 })));
        g.rect_stroke(cr, corners, line(t::BORDER()), StrokeKind::Inside);
        if app.playlist.selected.contains(&i) {
            // Two rings, the text colour inside its opposite: one of them stands out on any clip.
            g.rect_stroke(cr, 3.0, Stroke::new(3.0, t::WINDOW()), StrokeKind::Inside);
            g.rect_stroke(cr, 3.0, Stroke::new(2.0, t::TEXT()), StrokeKind::Inside);
        }
        if clip.group != 0 {
            // A bracket along the foot: this clip moves with its group.
            let (left, right) = (cr.left_bottom() + vec2(3.5, -3.5), cr.right_bottom() + vec2(-3.5, -3.5));
            let bracket = vec![left - vec2(0.0, 5.0), left, right, right - vec2(0.0, 5.0)];
            g.with_clip_rect(cr.intersect(grid)).add(Shape::line(bracket, Stroke::new(1.5, t::ACCENT())));
        }
        // The name stays in view when the clip's start is scrolled off.
        let name_at = pos2(cr.left().max(grid.left()) + 4.0, cr.top() + CLIP_TITLE / 2.0);
        g.with_clip_rect(cr.intersect(grid)).text(name_at, Align2::LEFT_CENTER, name, font(12.0), if muted { t::TEXT_DIM() } else { t::TEXT_DARK() });
        let button = Rect::from_min_size(pos2(cr.right() - EDGE - MENU, cr.top() + (CLIP_TITLE - MENU) / 2.0), egui::Vec2::splat(MENU));
        if cr.width() > 44.0 && grid.contains_rect(button) {
            let tip = button.center() + vec2(0.0, 2.5);
            g.add(Shape::convex_polygon(vec![tip - vec2(3.0, 4.0), tip + vec2(3.0, -4.0), tip], t::TEXT_DARK(), Stroke::NONE));
            menu_buttons.push((i, button));
        }
        if let ClipSource::Pattern { index } = clip.source
            && index < project.patterns.len()
        {
            let len = project.pattern_len(index);
            let inner = Rect::from_min_size(
                pos2(cr.left() - clip.offset as f32 * ppt, cr.top() + CLIP_TITLE + 2.0),
                vec2(len as f32 * ppt, cr.height() - CLIP_TITLE - 4.0),
            );
            rack::mini_notes(&g.with_clip_rect(cr.intersect(grid)), inner, &project, index, None, t::TEXT().gamma_multiply(0.85 * ink));
        }
        if let ClipSource::Audio { channel } = clip.source
            && let Some(buf) = project.channels.iter().find(|c| c.id == channel).and_then(|c| app.session.sample(&c.plugin.sample))
        {
            // The sample at the length the clip plays it in song time, shifted by the clip's trim.
            let ticks = buf.frames() as f32 / buf.sample_rate.max(1) as f32 * project.tempo * loopcraft_project::PPQ as f32 / 60.0 / clip.audio.speed() as f32;
            // Reversed, it plays what it shows forwards from the far end back: the mirrored sample
            // lies so that the end of that part is at the clip's start.
            let lead = if clip.audio.reversed { ticks - ((clip.offset + clip.len) as f32).min(ticks) } else { clip.offset as f32 };
            let inner =
                Rect::from_min_size(pos2(cr.left() - lead * ppt, cr.top() + CLIP_TITLE + 1.0), vec2((ticks * ppt).max(1.0), cr.height() - CLIP_TITLE - 3.0));
            let c = g.with_clip_rect(cr.intersect(grid));
            crate::plugin::waveform_from(&c, inner, buf, clip.audio.reversed);
            // The fades: what each takes away is shaded, under the ramp the level follows, with a
            // handle where the ramp reaches full level.
            let (top, audio) = (cr.top() + CLIP_TITLE + 1.0, clip.audio);
            for (out, corner, reach, shape) in
                [(false, cr.left(), audio.fade_in as f32 * ppt, audio.curve_in), (true, cr.right(), -(audio.fade_out as f32) * ppt, audio.curve_out)]
            {
                // (A part cut off inside a fade keeps a fade longer than itself: its handle stays on it.)
                let full = pos2(corner + reach.clamp(-cr.width(), cr.width()), top);
                if reach != 0.0 {
                    let ramp = fade_line(corner, reach, top, cr.bottom(), shape);
                    let shade = egui::Color32::from_black_alpha(96);
                    c.extend(ramp.windows(2).map(|w| Shape::convex_polygon(vec![pos2(w[0].x, top), pos2(w[1].x, top), w[1], w[0]], shade, Stroke::NONE)));
                    c.add(Shape::line(ramp, Stroke::new(1.2, t::TEXT())));
                }
                let handle = Rect::from_center_size(full + vec2(0.0, HANDLE / 2.0), egui::Vec2::splat(HANDLE))
                    .translate(vec2(if out { -HANDLE } else { HANDLE } / 2.0, 0.0));
                if cr.width() > 44.0 && grid.contains_rect(handle) {
                    c.rect_filled(handle, 1.0, t::BORDER());
                    c.rect_filled(handle.shrink(1.0), 1.0, t::TEXT());
                    fade_handles.push((i, out, handle));
                }
            }
            if audio.fade_out > 0 {
                fading.push(i);
            }
            // The clip's gain: a line across it, lower the quieter, with a handle to drag in its middle.
            let y = top + (cr.bottom() - top - HANDLE) * (audio.gain / GAIN_FLOOR).clamp(0.0, 1.0);
            if audio.gain != 0.0 {
                c.line_segment([pos2(cr.left(), y), pos2(cr.right(), y)], Stroke::new(1.0, t::ACCENT()));
            }
            let handle = Rect::from_center_size(pos2(cr.center().x, y + HANDLE / 2.0), egui::Vec2::splat(HANDLE));
            if cr.width() > 44.0 && grid.contains_rect(handle) {
                c.rect_filled(handle, 1.0, t::BORDER());
                c.rect_filled(handle.shrink(1.0), 1.0, t::ACCENT());
                gain_handles.push((i, handle));
            }
        }
        if let ClipSource::Automation { index } = clip.source
            && let Some(auto) = project.automation.get(index)
        {
            // The curve as the song hears it, held flat beyond its first and last points, with its handles.
            let seen = cr.intersect(grid);
            autocurve::paint(&g.with_clip_rect(seen), &curve_of(clip, cr), auto, seen.x_range(), project.tempo, &[], t::TEXT());
        }
    }

    // A crossfade shows as an X: where a clip fades out into the next one of its channel, both
    // fades are drawn again over the overlap, whichever of the two clips covers the other.
    for a in fading.iter().filter_map(|i| project.clips.get(*i)) {
        let follows = |b: &&loopcraft_project::Clip| {
            shown(b) && b.track == a.track && b.source == a.source && b.start > a.start && b.start < a.end() && b.end() > a.end()
        };
        let Some(b) = project.clips.iter().find(follows) else { continue };
        let (ar, br) = (clip_rect(a), clip_rect(b));
        let x = g.with_clip_rect(Rect::from_min_max(pos2(br.left(), ar.top() + CLIP_TITLE + 1.0), ar.right_bottom()).intersect(grid));
        let lines = [(ar.right(), -(a.audio.fade_out as f32), a.audio.curve_out), (br.left(), b.audio.fade_in as f32, b.audio.curve_in)];
        x.extend(lines.map(|(corner, ticks, shape)| {
            Shape::line(fade_line(corner, ticks * ppt, ar.top() + CLIP_TITLE + 1.0, ar.bottom(), shape), Stroke::new(1.2, t::TEXT()))
        }));
    }

    // Playhead (the playlist follows song mode only).
    if app.session.song_mode {
        let x = x_of(app.transport.tick as f32);
        if x >= grid.left() && x <= grid.right() {
            // A flag on the ruler: a right triangle off the line, with a hairline of shadow.
            let flag = |dx: f32, dy: f32| vec![pos2(x + dx, ruler.top() + dy), pos2(x + 9.0 + dx, ruler.top() + dy), pos2(x + dx, ruler.top() + 9.0 + dy)];
            p.add(Shape::convex_polygon(flag(1.0, 1.0), egui::Color32::from_black_alpha(120), Stroke::NONE));
            p.line_segment([pos2(x, ruler.top()), pos2(x, grid.bottom())], Stroke::new(1.5, t::PLAYHEAD()));
            p.add(Shape::convex_polygon(flag(0.0, 0.0), t::PLAYHEAD(), Stroke::NONE));
        }
    }

    // Ruler: click or drag to move the song position. It is no Tab stop: all it does, it does where
    // the pointer is (the keyboard moves the song position with the transport's keys).
    let resp = widgets::hit(
        app,
        ui,
        "playlist.ruler",
        ruler,
        Sense::CLICK | Sense::DRAG,
        "Song position: click or drag (Alt: off the grid). Ctrl+drag sets the loop region, Shift+drag selects time (right-click it to cut, copy, paste or delete it); Ctrl+click and Shift+click clear them. Right-click adds a time marker",
    );
    // The range a modifier drags out, as the commands that set and clear it.
    let span = if ctrl {
        Some(("transport.loop", "transport.clearLoop"))
    } else if shift {
        Some(("playlist.selectTime", "playlist.selectTime"))
    } else {
        None
    };
    if let (Some((set, _)), true) = (span, resp.drag_started_by(PointerButton::Primary)) {
        app.playlist.ruler_from = ui.input(|i| i.pointer.press_origin()).map(|origin| (nearest(origin.x), set));
    }
    if let Some(pos) = resp.interact_pointer_pos().filter(|_| resp.clicked() || resp.dragged_by(PointerButton::Primary)) {
        match (app.playlist.ruler_from, span) {
            (Some((from, set)), _) => {
                let to = nearest(pos.x);
                if to != from {
                    app.exec(set, json!({"start": from.min(to), "end": from.max(to)}));
                }
            }
            (None, Some((_, clear))) => {
                if resp.clicked() {
                    app.exec(clear, json!({}));
                }
            }
            (None, None) => {
                app.exec("transport.seek", json!({"tick": on_grid(tick_of(pos.x))}));
            }
        }
    }
    if resp.drag_stopped() {
        app.playlist.ruler_from = None;
    }
    // A right-click on the selected time opens its menu; anywhere else it drops a marker.
    let clicked_at = resp.interact_pointer_pos().filter(|_| resp.secondary_clicked()).map(|pos| tick_of(pos.x));
    let on_time = clicked_at.is_some_and(|at| time.is_some_and(|(from, to)| at >= from as f32 && at < to as f32));
    if let Some(at) = clicked_at.filter(|_| !on_time) {
        app.exec("marker.add", json!({"tick": on_grid(at)}));
    }
    let open = if on_time {
        Some(egui::SetOpenCommand::Bool(true))
    } else if resp.clicked() || resp.secondary_clicked() {
        Some(egui::SetOpenCommand::Bool(false))
    } else {
        None
    };
    let mut action = None;
    egui::Popup::context_menu(&resp).open_memory(open).show(|ui| {
        for (label, command) in [
            ("Cut", "playlist.cutTime"),
            ("Copy", "playlist.copyTime"),
            ("Paste", "playlist.pasteTime"),
            ("Delete", "playlist.deleteTime"),
            ("", ""),
            ("Insert silence", "playlist.insertSilence"),
            ("Insert time", "playlist.insertTime"),
            ("Loop", "playlist.loopSelection"),
            ("Add markers", "playlist.markTime"),
            ("Select clips", "playlist.selectClipsInTime"),
            ("Zoom", "playlist.zoomSelection"),
            ("", ""),
            ("Deselect", "playlist.selectTime"),
        ] {
            if label.is_empty() {
                ui.separator();
            } else if widgets::menu_item(app, ui, "playlist.ruler.menu", &widgets::menu_id(label), label, true) {
                action = Some(command);
            }
        }
    });
    if let Some(command) = action {
        app.time_command(command);
    }
    if !marks.is_empty() {
        let head = Rect::from_min_max(pos2(picker.right(), marked.top()), marked.left_bottom());
        markerlane::show(app, ui, &project, &tempolane::Place { lane: marked, head, scroll, ppt }, &marks, grid.bottom(), &nearest);
    }

    // Grid: what the pointer does depends on the tool; Ctrl+drag on empty space always selects.
    let hint = TOOLS.iter().find(|(t, ..)| *t == tool).map_or("", |(.., hint)| hint);
    let resp = widgets::hit(
        app,
        ui,
        "playlist.grid",
        grid,
        Sense::click_and_drag(),
        &format!(
            "{hint}. Alt: off the grid. Right-click deletes a clip, Alt+right-click opens its menu. Shift+click adds to the selection, Shift+drag copies, Ctrl+click slices, Ctrl+drag on empty space selects. On an audio clip Shift+drag on its end stretches it and Ctrl+Alt+drag slides what it plays. Ctrl+X, C, V cut, copy and paste; Ctrl+B duplicates, Ctrl+E splits at the playhead, Ctrl+F crossfades; Ctrl+Enter selects the time of the selected clips, else of the view"
        ),
    );
    // The grid is a drawing: a screen reader is told what is on it, and of each clip in sight as an item of a list.
    widgets::access(app, ui, resp.id, |node| {
        node.set_label(format!("Playlist, {} clips on {} tracks, {} selected", project.clips.len(), project.tracks.len(), app.playlist.selected.len()));
    });
    // Something dragged out of the browser, over the grid (`playlist.grid`) or a track's header
    // (`playlist.track<n>.head`, or its name over it): the track and the grid line it would land
    // on. On a header it lands on that track at the playhead (the song's: in pattern mode it stands at the start).
    if app.drag.is_some()
        && let Some(pos) = ui.ctx().pointer_latest_pos()
    {
        let over_grid = resp.contains_pointer() && grid.contains(pos);
        let place = match (over_grid, dropped_on_head) {
            (true, _) => lane_of(pos.y).map(|track| (track, on_grid(tick_of(pos.x)))),
            (false, Some((track, _))) => Some((track, on_grid(if app.session.song_mode { app.transport.tick as f32 } else { 0.0 }))),
            (false, None) => None,
        };
        // On the header of a track linked to a mixer track, an effect joins that mixer track's chain.
        let linked = dropped_on_head.filter(|_| !over_grid).and_then(|(track, head)| Some((project.tracks.get(track)?.insert?, head)));
        if let Some((track, start)) = place
            && app.offer_drop(|payload| payload.on_playlist(track, start))
        {
            let landing = Rect::from_min_size(pos2(x_of(start as f32), y_of(track)), vec2((bar as f32 * ppt).max(24.0), h_of(track)));
            p.with_clip_rect(grid).rect_stroke(landing.shrink(1.0), 2.0, Stroke::new(1.5, t::ACCENT()), egui::StrokeKind::Inside);
        } else if let Some((insert, head)) = linked
            && app.offer_drop(|payload| payload.on_mixer(insert))
        {
            p.with_clip_rect(heads).rect_stroke(head, t::RADIUS_SMALL, Stroke::new(1.5, t::ACCENT()), StrokeKind::Inside);
        }
    }
    // The keyboard's cursor, while the grid has the keyboard: kept in sight, ringed in the focus
    // colour, and told to a screen reader as where it stands ("track 2, bar 2 beat 3").
    let keys = app.focus.canvas(ui, &resp, PLAYLIST_GRID);
    let distances = |tick| {
        let section = bars.at(tick);
        let cell = snap_cell(section);
        (if cell == 1 { section.beat } else { cell }, section.len)
    };
    if !keys.is_empty() {
        keyboard(app, &keys, distances);
        let (cell, _) = distances(app.playlist.cursor.0);
        let ((tick, track), view) = (app.playlist.cursor, &mut app.playlist);
        let (tick, top) = (tick as f32, tops.get(track).copied().unwrap_or(0.0));
        view.scroll = view.scroll.min(tick).max(tick + cell as f32 - grid.width() / ppt).max(0.0);
        view.scroll_y = view.scroll_y.min(top).max(top + h_of(track) - grid.height()).clamp(0.0, max_scroll_y);
        ui.ctx().request_repaint();
    }
    if resp.has_focus() {
        let (tick, track) = app.playlist.cursor;
        let (cell, _) = distances(tick);
        let at = Rect::from_min_max(pos2(x_of(tick as f32), y_of(track)), pos2(x_of(tick.saturating_add(cell) as f32), y_of(track) + h_of(track)));
        g.rect_stroke(at, 2.0, Stroke::new(2.0, t::FOCUS()), StrokeKind::Inside);
        widgets::access(app, ui, resp.id, |node| {
            let section = bars.at(tick);
            let place = section.bar_of(tick).saturating_mul(section.len).saturating_add(section.offset(tick));
            node.set_value(format!("track {}, {}", track + 1, focus::beat_place(place, section.beat, section.len)));
        });
    }
    // A click that closes the menu does nothing else.
    let menu_open = resp.context_menu_opened();
    // The delete tool's drag, and a right-button drag with any tool (Alt+right-click is the clip
    // menu's), take every clip the pointer's path crosses where the grid shows it, until the
    // button is let go: one undo step, a gesture of its own from the press on. The sweep is
    // taken before any click is acted on: a click its release makes was the sweep, and does
    // nothing more. A right-button press on a clip's fade or gain handle sweeps too; the delete
    // tool's press there is the handle's.
    let deleting = tool == Tool::Delete && !ctrl && !menu_open;
    let on_handle = |at: Pos2| fade_handles.iter().any(|(.., h)| h.contains(at)) || gain_handles.iter().any(|(_, h)| h.contains(at));
    // Whether a press sweeps goes by the keys held as it went down.
    let sweeps = |press: &widgets::Press| match press.button {
        _ if press.modifiers.command || menu_open => false,
        PointerButton::Secondary => !press.modifiers.alt,
        _ => tool == Tool::Delete && !on_handle(press.at),
    };
    for press in widgets::Sweep::presses_on(ui, &resp, &[PointerButton::Secondary, PointerButton::Primary]).into_iter().filter(sweeps) {
        app.gesture += 1;
        let key = app.drag_key("erase");
        app.playlist.sweep.press(ui, press, key);
    }
    // A sweep's release is no click; another click of the same frame still is, and goes by the
    // clips as they were when it was let go.
    let (all_swept, click_at, right_at) = app.playlist.sweep.take(ui, &resp);
    let (mut swept_off, mut took) = (false, false);
    for swept in all_swept {
        swept_off |= swept.done;
        // Only where the grid shows a clip: not behind the track headers, nor under a window over
        // the playlist, nor under a later clip drawn over it. Each sweep goes by the clips as the
        // one before it in the frame left them. The right button takes those alone, not the rest
        // of their groups; the Delete tool's drag takes their groups too, as its click does.
        let now = app.session.project.clone();
        let rects: Vec<Rect> = now.clips.iter().map(|c| if shown(c) { clip_rect(c).intersect(grid) } else { Rect::NOTHING }).collect();
        let gone = widgets::swept_over(ui.ctx(), resp.layer_id, &swept.path, &rects);
        if !gone.is_empty() {
            took = true;
            app.playlist.selected.clear();
            app.exec("playlist.removeClips", json!({"clips": gone, "drag": swept.key, "inSight": true, "alone": swept.button == PointerButton::Secondary}));
        }
    }
    // The slice tool's stroke, from its press to its release (in one frame or across several),
    // cuts every clip in sight on the lanes it crossed at the grid line nearest where it was let
    // go: those clips alone, in one undo step. Escape calls it off. A split only adds clips after
    // the rest, so the clips' places stay good for the clicks of this frame.
    let knifes = |press: &widgets::Press| tool == Tool::Slice && !press.modifiers.command && !menu_open && !on_handle(press.at);
    for press in widgets::Sweep::presses_on(ui, &resp, &[PointerButton::Primary]).into_iter().filter(knifes) {
        // One command: no undo key to share.
        app.playlist.knife.press(ui, press, String::new());
    }
    for stroke in app.playlist.knife.take(ui, &resp).0.into_iter().filter(widgets::Swept::finished) {
        let (from, to) = (stroke.origin, stroke.at);
        let (tick, top, bottom) = (nearest(to.x), from.y.min(to.y).max(grid.top()), from.y.max(to.y).min(grid.bottom()));
        let crossed = app.session.project.clips.iter().enumerate().filter(|(_, c)| {
            let cr = clip_rect(c);
            shown(c) && cr.top() < bottom && cr.bottom() > top && c.start < tick && tick < c.end()
        });
        let clips: Vec<usize> = crossed.map(|(i, _)| i).collect();
        if !clips.is_empty() {
            app.clip_command("playlist.split", json!({"clips": clips, "tick": tick, "inSight": true, "alone": true}));
        }
    }
    if let Some((from, to)) = app.playlist.knife.stroke() {
        let x = x_of(nearest(to.x) as f32);
        g.line_segment([pos2(x, from.y), pos2(x, to.y)], Stroke::new(2.0, t::ACCENT()));
    }
    let (clicked, right_clicked) = (click_at.is_some(), right_at.is_some());
    // The controls drawn on the clips (menu buttons, fade and gain handles) name them by their
    // places before a sweep in this frame, and keep those names for it: what they do goes by
    // where each clip is now, and one it took has none.
    let place: Option<Vec<Option<usize>>> = took.then(|| {
        let (now, mut j) = (&app.session.project.clips, 0);
        let place = |c: &loopcraft_project::Clip| {
            let kept = now.get(j) == Some(c);
            let at = kept.then_some(j);
            j += usize::from(kept);
            at
        };
        project.clips.iter().map(place).collect()
    });
    let now_at = |i: usize| place.as_ref().map_or(Some(i), |place| place.get(i).copied().flatten());
    // A click after a sweep in the same frame goes by the clips the sweep left, and what it picks
    // (a selection, a clip's menu) holds for them.
    let project = if took { app.session.project.clone() } else { project.clone() };
    if took {
        app.playlist.held.keep(&project);
    }
    let clip_at = |pos: Pos2| project.clips.iter().enumerate().rev().find(|(_, c)| shown(c) && clip_rect(c).contains(pos)).map(|(i, c)| (i, clip_rect(c), c));
    // An automation clip is drawn in, not moved about: under the pencil the hint says how.
    if tool == Tool::Draw && resp.hover_pos().and_then(clip_at).is_some_and(|(.., clip)| matches!(clip.source, ClipSource::Automation { .. })) {
        app.hint = if app.session.view.arrange.step_draw {
            "Automation clip: drag across the curve to write a point on each grid line (Shift: levels that hold), drag a point or the middle of a stretch to bend it. Double-click opens the curve's editor"
        } else {
            "Automation clip: click to add a point, drag a point, drag the middle of a stretch to bend it. Right-click a point for its menu; double-click opens the curve's editor"
        }
        .into();
    }
    // Picking a clip picks the group it is in.
    let with_group = |clips: Vec<usize>| loopcraft_engine::workspace::grouped(&project, clips, true);
    // What of an automation curve is under a position: (clip, automation clip, the point or handle).
    let point_at = |pos: Pos2| {
        let (i, cr, c) = clip_at(pos)?;
        let ClipSource::Automation { index } = c.source else { return None };
        Some((i, index, autocurve::hit(&curve_of(c, cr), project.automation.get(index)?, pos)?))
    };
    let key = app.drag_key("clip");
    let pressed_at = ui.input(|i| i.pointer.press_origin()).filter(|_| !menu_open && resp.drag_started_by(PointerButton::Primary));
    if let Some(origin) = pressed_at {
        let point = point_at(origin).filter(|_| tool == Tool::Draw && !ctrl);
        // Step drawing takes a drag that starts on an automation clip's curve, not its title bar or edges.
        let step = clip_at(origin).filter(|_| tool == Tool::Draw && !ctrl && app.session.view.arrange.step_draw).and_then(|(clip, cr, c)| match c.source {
            ClipSource::Automation { index } if edge_at(origin.x, cr).is_none() && origin.y > cr.top() + CLIP_TITLE => {
                Some(Drag::Step { clip, automation: index, end: c.end(), tick: tick_of(origin.x).max(0.0), level: curve_of(c, cr).level(origin.y) })
            }
            _ => None,
        });
        app.playlist.drag = match (tool, clip_at(origin)) {
            _ if point.is_some() => point.map(|(clip, automation, hit)| Drag::Curve { clip, automation, hit }),
            _ if step.is_some() => {
                app.playlist.stroke = StepStroke::default();
                step
            }
            (Tool::Paint, _) if !ctrl => {
                // The whole run is one undo step.
                app.playlist.selected.clear();
                let (track, start) = (lane_of(origin.y), on_grid(tick_of(origin.x)));
                let laid = track.and_then(|track| app.place_clip(track, start, Some(&key)));
                let step = laid.and_then(|clip| app.session.project.clips.get(clip)).map(|c| c.len.max(1));
                step.zip(track).map(|(step, track)| Drag::Paint { origin: start, step, last: (track, 0) })
            }
            // The pencil on empty space places a clip and keeps hold of it.
            (Tool::Draw, None) if !ctrl => {
                app.playlist.selected.clear();
                let clip = lane_of(origin.y).and_then(|track| app.place_clip(track, on_grid(tick_of(origin.x)), Some(&key)));
                clip.map(|clip| Drag::Move { clip, grab: tick_of(origin.x) - on_grid(tick_of(origin.x)) as f32 })
            }
            (Tool::Draw | Tool::Select, Some((i, cr, c))) => {
                let grab = tick_of(origin.x) - c.start as f32;
                if !shift && !app.playlist.selected.contains(&i) {
                    app.playlist.selected = with_group(vec![i]);
                }
                let audio = matches!(c.source, ClipSource::Audio { .. });
                let slips = audio || matches!(c.source, ClipSource::Automation { .. });
                Some(match edge_at(origin.x, cr) {
                    // Shift or Stretch mode on either edge of an audio clip stretches what it plays, where a plain drag trims or uncovers it.
                    Some(left) if (shift || app.session.view.arrange.stretch_mode) && audio => Drag::Stretch { clip: i, left, origin_len: c.len },
                    Some(left) => Drag::Resize { clip: i, left },
                    // Ctrl+Alt slides what an audio or automation clip plays under it.
                    None if ctrl && alt && slips => Drag::Slip { clip: i, grab: tick_of(origin.x), offset: c.offset },
                    // Shift+V leaves the clip and its pattern alone: the copy is made where it is let go.
                    None if shift && ui.input(|i| i.key_down(Key::V)) && matches!(c.source, ClipSource::Pattern { .. }) => {
                        Drag::Unique { clip: i, grab, to: None }
                    }
                    None if shift => {
                        // Shift-drag leaves the clip where it is and carries off a copy.
                        let copy = app.clip_command("playlist.duplicateClip", json!({"clip": i})).and_then(|v| v["clip"].as_u64()).map_or(i, |n| n as usize);
                        app.clip_command("playlist.setClip", json!({"clip": copy, "start": c.start}));
                        app.playlist.selected = vec![copy];
                        Drag::Move { clip: copy, grab }
                    }
                    None => Drag::Move { clip: i, grab },
                })
            }
            (Tool::Select, None) => Some(Drag::Band { origin }),
            (_, None) if ctrl => Some(Drag::Band { origin }),
            _ => None,
        };
    }
    // The final pointer move may arrive in the same frame as release.
    let take_release = matches!(app.playlist.drag, Some(Drag::Step { .. } | Drag::Stretch { .. }));
    if let (Some(drag), Some(pos)) = (app.playlist.drag, resp.interact_pointer_pos().filter(|_| resp.dragged() || take_release && resp.drag_stopped())) {
        match drag {
            Drag::Curve { clip, automation, hit } => {
                if let Some(c) = project.clips.get(clip) {
                    autocurve::drag(app, &curve_of(c, clip_rect(c)), automation, hit, pos, 1, &key);
                }
            }
            Drag::Step { clip, automation, end, tick, level } => {
                if let Some(c) = project.clips.get(clip) {
                    // Drawing can resize the placement. Clip every frame to the bounds at pointer-down.
                    let (to, now) = (tick_of(pos.x).max(0.0), curve_of(c, clip_rect(c)).level(pos.y));
                    let over = |x: f32| {
                        let x = x.clamp((c.start as f32 - 0.5).max(0.0), end as f32 + 0.5);
                        (x, if to == tick { now } else { level + (now - level) * (x - tick) / (to - tick) })
                    };
                    let crossed = autocurve::crossings(over(tick), over(to), |at| bars.grid_lines(at, cell));
                    // Shift as each line is crossed: the stretch arriving there holds the level before.
                    let curve = app.session.project.automation.get(automation).map_or(&[][..], |auto| &auto.points);
                    let (mut wrote, mut short) = (false, false);
                    for (line, at) in crossed.into_iter().filter(|(line, _)| (c.start..=end).contains(line)) {
                        let fits = app.playlist.stroke.add(line - c.start + c.offset, at, shift, |a, b| autocurve::room(curve, a, b));
                        (wrote, short) = (wrote || fits, short || !fits);
                    }
                    if wrote {
                        // The whole stroke each time, under one key: it replaces what it spans, and is one undo step.
                        app.exec("automation.draw", json!({"automation": automation, "points": app.playlist.stroke.points(), "drag": key}));
                    }
                    if short {
                        autocurve::full(app);
                    }
                    app.playlist.drag = Some(Drag::Step { clip, automation, end, tick: to, level: now });
                }
            }
            Drag::Move { clip, grab } => {
                // Over a group's header row (a folded group's overview included) the clips keep
                // their tracks and only move in time.
                let (start, lane) = (nearest(pos.x - grab * ppt), lane_of(pos.y));
                let group = &app.playlist.selected;
                match project.clips.get(clip) {
                    // A selected clip drags the whole selection by the same amount.
                    Some(c) if group.len() > 1 && group.contains(&clip) => {
                        let (dstart, dtrack) = (i64::from(start) - i64::from(c.start), lane.map_or(0, |track| track as i64 - c.track as i64));
                        if dstart != 0 || dtrack != 0 {
                            let params = json!({"clips": group, "dstart": dstart, "dtrack": dtrack, "drag": key, "inSight": true});
                            app.clip_command("playlist.moveClips", params);
                        }
                    }
                    Some(c) => {
                        let track = lane.unwrap_or(c.track);
                        app.clip_command("playlist.setClip", json!({"clip": clip, "start": start, "track": track, "drag": key}));
                    }
                    None => {}
                }
            }
            Drag::Unique { clip, grab, .. } => {
                if let Some(c) = project.clips.get(clip) {
                    let to = (nearest(pos.x - grab * ppt), lane_of(pos.y).unwrap_or(c.track));
                    let ghost = clip_rect(&loopcraft_project::Clip { start: to.0, track: to.1, ..c.clone() });
                    g.rect_stroke(ghost, 2.0, line(t::ACCENT()), StrokeKind::Inside);
                    app.playlist.drag = Some(Drag::Unique { clip, grab, to: Some(to) });
                }
            }
            Drag::Resize { clip, left } => {
                if let Some(c) = project.clips.get(clip) {
                    let (at, least) = (nearest(pos.x), snap_to.min(c.len));
                    // From the start, the clip gives up or takes back what it plays, which stays
                    // where it is: no earlier than the start of its source.
                    let start = if left { at.clamp(c.start.saturating_sub(c.offset), c.end().saturating_sub(least)) } else { c.start };
                    let len = if left { c.end().saturating_sub(start) } else { at.saturating_sub(start).max(snap_to) };
                    if (start, len) != (c.start, c.len) {
                        let offset = c.offset.saturating_add(start).saturating_sub(c.start);
                        app.clip_command("playlist.setClip", json!({"clip": clip, "start": start, "len": len, "offset": offset, "drag": key}));
                    }
                }
            }
            // Keep the drag key so the engine stretches from the original sample span.
            Drag::Stretch { clip, left, origin_len } => {
                // Clamping can change the stretch without moving the visible edge.
                if let Some(c) = project.clips.get(clip) {
                    let target = if left { c.end().saturating_sub(nearest(pos.x)) } else { nearest(pos.x).saturating_sub(c.start) };
                    let len = target.max(snap_to.min(origin_len).max(1));
                    app.clip_command("playlist.clipProps", json!({"clip": clip, "len": len, "anchor_end": left, "drag": key}));
                }
            }
            Drag::Slip { clip, grab, offset } => {
                if let Some(c) = project.clips.get(clip) {
                    // No further than the sample or curve goes: it starts no later than the clip and ends no earlier.
                    let whole = match c.source {
                        ClipSource::Automation { index } => project.automation.get(index).map(|auto| auto.end() as f32),
                        _ => app.session.clip_audio(c).map(|audio| audio.ticks() as f32),
                    };
                    let room = whole.map_or(0.0, |whole| whole - c.len as f32).max(0.0);
                    let to = (offset as f32 - (tick_of(pos.x) - grab)).clamp(0.0, room).round() as u32;
                    if to != c.offset {
                        app.clip_command("playlist.setClip", json!({"clip": clip, "offset": to, "drag": key}));
                    }
                }
            }
            Drag::Band { origin } => {
                let band = Rect::from_two_pos(origin, pos);
                g.rect_filled(band, 2.0, t::ACCENT().gamma_multiply(0.15));
                g.rect_stroke(band, 2.0, line(t::ACCENT()), StrokeKind::Inside);
                let inside = project.clips.iter().enumerate().filter(|(_, c)| shown(c) && clip_rect(c).intersects(band));
                app.playlist.selected = with_group(inside.map(|(i, _)| i).collect());
            }
            // Over a group's header row nothing is laid, and the stroke goes on from where it was
            // once the pointer is back over a lane.
            Drag::Paint { .. } if lane_of(pos.y).is_none() => {}
            Drag::Paint { origin, step, last } => {
                // One clip per clip length on the pointer's track, for every step it crossed.
                let (track, reached) = (lane_of(pos.y).unwrap_or(last.0), ((tick_of(pos.x) - origin as f32) / step as f32).floor() as i64);
                let (mut at, mut moved) = (last.1, track != last.0);
                for _ in 0..PAINT_BURST {
                    if at != reached {
                        at += (reached - at).signum();
                    } else if !moved {
                        break;
                    }
                    moved = false;
                    // Back over what is already laid adds nothing.
                    if let Ok(start) = u32::try_from(i64::from(origin).saturating_add(at.saturating_mul(i64::from(step))))
                        && !app.session.project.clips.iter().any(|c| c.track == track && c.start == start)
                    {
                        app.place_clip(track, start, Some(&key));
                    }
                }
                app.playlist.drag = Some(Drag::Paint { origin, step, last: (track, at) });
            }
        }
    }
    if resp.drag_stopped() {
        if let Some(Drag::Unique { clip, to: Some((start, track)), .. }) = app.playlist.drag {
            let made = app.clip_command("playlist.duplicateUnique", json!({"clip": clip, "start": start, "track": track}));
            if let Some(copy) = made.and_then(|v| v["clip"].as_u64()) {
                app.playlist.selected = vec![copy as usize];
            }
        }
        app.playlist.drag = None;
    }
    // A click with the delete tool takes the clip under it; its drags are swept with the right button's, below.
    if let Some((i, ..)) = click_at.filter(|_| deleting).and_then(clip_at) {
        app.playlist.selected.clear();
        app.exec("playlist.removeClips", json!({"clips": [i], "inSight": true}));
    }
    if let Some(pos) = click_at.filter(|_| !menu_open) {
        // A second click in quick succession (a third counts the click before the pair with it). Only
        // the click before it can have added the point it takes back.
        let twice = resp.double_clicked() || resp.triple_clicked();
        let added = app
            .curves
            .added
            .take()
            .filter(|a| twice && !ctrl && !shift && matches!(tool, Tool::Draw | Tool::Paint) && a.revision == app.session.revision && a.rect.contains(pos));
        let hit = added.as_ref().and_then(|a| Some((a.clip, a.rect, project.clips.get(a.clip)?))).or_else(|| clip_at(pos));
        match (tool, hit) {
            // Ctrl-click (or the slice tool) cuts the clip at the grid line nearest the pointer.
            (_, Some((i, ..))) if ctrl || tool == Tool::Slice => {
                app.clip_command("playlist.sliceClip", json!({"clip": i, "tick": nearest(pos.x)}));
            }
            (_, Some((i, ..))) if shift => {
                let selected = &mut app.playlist.selected;
                match selected.iter().position(|s| *s == i) {
                    Some(at) => drop(selected.remove(at)),
                    None => selected.push(i),
                }
            }
            (Tool::Mute, Some((i, ..))) => {
                app.clip_command("playlist.muteClips", json!({"clips": [i], "inSight": true}));
            }
            (Tool::Select, hit) => app.playlist.selected = with_group(hit.map(|(i, ..)| i).into_iter().collect()),
            (Tool::Draw | Tool::Paint, Some((i, cr, c))) => {
                if !app.playlist.selected.contains(&i) {
                    app.playlist.selected = with_group(vec![i]);
                }
                match c.source {
                    // A double-click opens the pattern in its editor: at its first bar, or at the bar of
                    // the pattern under the pointer (past what the clip trims off its start).
                    ClipSource::Pattern { index } if twice => {
                        let bar = project.bar_ticks();
                        let source = ((tick_of(pos.x) - c.start as f32).max(0.0) as u32).saturating_add(c.offset);
                        let at = if prefs::piano_roll_at_click() { source.min(loopcraft_project::MAX_TICK) / bar * bar } else { 0 };
                        open_pattern(app, &project, index, Some(at));
                    }
                    ClipSource::Pattern { index } => {
                        app.playlist.source = None;
                        app.exec("pattern.select", json!({"pattern": index}));
                    }
                    // An audio clip opens what it plays in the audio editor.
                    ClipSource::Audio { channel } if twice => {
                        if let Some(at) = project.channels.iter().position(|ch| ch.id == channel) {
                            app.exec("audio.edit", json!({"channel": at}));
                        }
                    }
                    // A double-click opens the curve in the automation editor; the point its first click added goes again.
                    ClipSource::Automation { index } if twice => {
                        if let Some(added) = added {
                            app.exec("automation.point", json!({"cancel": true, "drag": added.drag}));
                        }
                        app.exec("automation.edit", json!({"automation": index}));
                    }
                    // A click on an automation clip adds a point there.
                    ClipSource::Automation { index } if point_at(pos).is_none() => {
                        let curve = curve_of(c, cr);
                        // Separate single clicks are separate edits, even with no drag between them.
                        let drag = format!("playlist.point#{}", app.session.revision);
                        let params = json!({"automation": index, "tick": curve.tick(pos.x), "value": curve.level(pos.y), "drag": drag});
                        if app.exec("automation.point", params).is_some() {
                            app.curves.added = Some(autocurve::AddedPoint { clip: i, rect: cr, revision: app.session.revision, drag });
                        }
                    }
                    _ => {}
                }
            }
            (Tool::Draw | Tool::Paint, None) if !ctrl => {
                app.playlist.selected.clear();
                if let Some(track) = lane_of(pos.y) {
                    app.place_clip(track, on_grid(tick_of(pos.x)), None);
                }
            }
            _ => {}
        }
    }
    // The clip menu opens from a clip's menu button or with Alt+right-click.
    let (mut opened, mut point_menu) = (None, None);
    if let Some(pos) = right_at {
        if alt {
            opened = clip_at(pos).map(|(i, ..)| (i, nearest(pos.x)));
        } else if let Some((_, automation, hit)) = point_at(pos) {
            // Right-click opens the menu of the point under the pointer, straightens the stretch whose
            // handle is there, and else deletes the clip.
            match hit {
                autocurve::Hit::Point(index) => point_menu = Some((automation, index)),
                autocurve::Hit::Handle(index) => drop(app.exec("automation.shape", json!({"automation": automation, "index": index, "tension": 0}))),
            }
        } else if let Some((i, ..)) = clip_at(pos) {
            // Right-clicking one of several selected clips deletes them all.
            let group = std::mem::take(&mut app.playlist.selected);
            app.exec("playlist.removeClips", json!({"clips": if group.contains(&i) { group } else { vec![i] }, "inSight": true}));
        }
    }
    for (i, button) in menu_buttons {
        let id = format!("playlist.clip{i}.menu");
        if widgets::hit(app, ui, &id, button, Sense::click(), "Clip menu: mute, duplicate, slice, make unique, group, consolidate to audio, select alike; an audio clip's gain, fades, pitch and stretch, crossfade, chop and strip silence")
            .clicked()
            && let Some(i) = now_at(i)
        {
            opened = Some((i, app.transport.tick as u32));
        }
    }
    for (i, out, handle) in fade_handles {
        let (name, param) = if out { ("fadeOut", "fade_out") } else { ("fadeIn", "fade_in") };
        let hint = "Fade: drag along the clip to set how long it takes; Alt+drag up bends it to equal power, down to an S, back level to a straight line";
        let resp = widgets::hit(app, ui, &format!("playlist.clip{i}.{name}"), handle, Sense::drag(), hint);
        if resp.hovered() || resp.dragged() {
            ui.ctx().set_cursor_icon(if alt { egui::CursorIcon::ResizeVertical } else { egui::CursorIcon::ResizeHorizontal });
        }
        let Some(i) = now_at(i) else { continue };
        if let (Some(pos), Some(c)) = (resp.interact_pointer_pos().filter(|_| resp.dragged_by(PointerButton::Primary)), project.clips.get(i)) {
            let mut params = json!({"clip": i, "drag": app.drag_key(name)});
            if alt {
                // How far the pointer is above or below where it took hold picks the shape.
                let dy = ui.input(|i| i.pointer.press_origin()).map_or(0.0, |from| pos.y - from.y);
                let shape = [FadeCurve::EqualPower, FadeCurve::Linear, FadeCurve::SCurve][usize::from(dy >= -BEND) + usize::from(dy > BEND)];
                params[if out { "curve_out" } else { "curve_in" }] = json!(shape);
            } else {
                let at = tick_of(pos.x - if out { -HANDLE } else { HANDLE } / 2.0).clamp(c.start as f32, c.end() as f32);
                params[param] = json!(if out { c.end() as f32 - at } else { at - c.start as f32 });
            }
            app.clip_command("playlist.clipProps", params);
        }
    }
    for (i, handle) in gain_handles {
        let hint = "Clip gain: drag up or down; double-click for 0 dB";
        let resp = widgets::hit(app, ui, &format!("playlist.clip{i}.gain"), handle, Sense::click_and_drag(), hint);
        // (A right-button drag on it is the playlist's sweep.)
        if resp.dragged_by(PointerButton::Secondary) {
            continue;
        }
        let Some(i) = now_at(i) else { continue };
        let Some(gain) = project.clips.get(i).map(|c| c.audio.gain).filter(|_| resp.hovered() || resp.dragged() || resp.double_clicked()) else { continue };
        ui.ctx().set_cursor_icon(egui::CursorIcon::ResizeVertical);
        // The level it is at, over the handle.
        let said = g.layout_no_wrap(format!("{gain:+.1} dB"), font(9.5), t::TEXT());
        let plate = Align2::CENTER_BOTTOM.anchor_size(handle.center_top() - vec2(0.0, 4.0), said.size());
        g.rect_filled(plate.expand(2.0), 2.0, t::INSET());
        g.galley(plate.min, said, t::TEXT());
        if resp.drag_started() {
            app.playlist.gain_grab = gain;
        }
        let dragged = resp
            .interact_pointer_pos()
            .filter(|_| resp.dragged_by(PointerButton::Primary))
            .zip(ui.input(|i| i.pointer.press_origin()))
            .map(|(at, from)| at.y - from.y);
        let to = match dragged {
            _ if resp.double_clicked() => 0.0,
            Some(dy) => ((app.playlist.gain_grab - dy * GAIN_PER_PX) * 10.0).round() / 10.0,
            None => gain,
        };
        if to.clamp(CLIP_GAIN_DB.0, CLIP_GAIN_DB.1) != gain {
            app.clip_command("playlist.clipProps", json!({"clip": i, "gain": to, "drag": app.drag_key("gain")}));
        }
    }
    let open = if opened.is_some() || point_menu.is_some() {
        (app.playlist.menu, app.curves.menu) = (opened, point_menu);
        Some(egui::SetOpenCommand::Bool(true))
    } else if clicked || right_clicked || swept_off {
        Some(egui::SetOpenCommand::Bool(false))
    } else {
        None
    };
    let point_menu = app.curves.menu;
    let menu = app.playlist.menu.and_then(|(i, tick)| Some((i, tick, project.clips.get(i)?)));
    // Mute and duplicate take the whole selection when the clip is part of it.
    let group = menu.map_or(Vec::new(), |(i, ..)| if app.playlist.selected.contains(&i) { app.playlist.selected.clone() } else { vec![i] });
    let playhead = app.transport.tick as u32;
    let mut action: Option<(&str, Value)> = None;
    // A tool that asks for numbers first: its dialog, and what it opens on.
    let mut dialog: Option<(&str, Value)> = None;
    let mut alike = None;
    // A click on a pattern chooser's scroll bar must not close it: its entries close it when chosen.
    egui::Popup::context_menu(&resp).open_memory(open).close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside).show(|ui| {
        if let Some((automation, index)) = point_menu {
            return autocurve::point_menu(app, ui, "playlist.point", automation, index);
        }
        let Some((i, tick, clip)) = menu else { return ui.close() };
        // The submenus' own entries, registered once the items have let go of the app.
        let mut subs: Vec<(&str, &str, egui::Response)> = Vec::new();
        let mut item = |ui: &mut Ui, id: &str, label: &str, enabled: bool| widgets::menu_item(app, ui, "playlist.menu", id, label, enabled);
        if item(ui, "mute", if clip.muted { "Unmute" } else { "Mute" }, true) {
            action = Some(("playlist.muteClips", json!({"clips": group, "muted": !clip.muted, "inSight": true})));
        }
        if item(ui, "duplicate", "Duplicate", true) {
            action = Some(("playlist.duplicateClips", json!({"clips": group, "inSight": true})));
        }
        // Where the menu was opened when that is inside the clip, else under the playhead.
        let cut = [tick, playhead].into_iter().find(|at| *at > clip.start && *at < clip.end());
        if item(ui, "slice", if cut == Some(tick) { "Slice here" } else { "Slice at the playhead" }, cut.is_some()) {
            action = Some(("playlist.sliceClip", json!({"clip": i, "tick": cut})));
        }
        if item(ui, "quantize", "Quantize start times", true) {
            action = Some((QUANTIZE, json!({"clips": group, "zoom": ppt})));
        }
        if item(ui, "split", "Split selected at the playhead", true) {
            action = Some(("playlist.split", json!({"clips": group, "tick": playhead, "inSight": true})));
        }
        if matches!(clip.source, ClipSource::Pattern { .. } | ClipSource::Audio { .. }) && item(ui, "unique", "Make unique", clip.audio.frozen == 0) {
            action = Some(("playlist.makeUnique", json!({"clip": i})));
        }
        if let ClipSource::Pattern { index } = clip.source
            && clip.audio.frozen == 0
            && project.patterns.len() > 1
        {
            for (id, label, preserve) in
                [("playlist.menu.replace", "Replace with full pattern", false), ("playlist.menu.preserve", "Replace pattern and keep trim", true)]
            {
                let entry = widgets::sub_menu(ui, label, |ui| {
                    egui::ScrollArea::vertical().max_height(320.0).show(ui, |ui| {
                        for (pattern, pat) in project.patterns.iter().enumerate() {
                            if item(ui, &format!("pattern{pattern}"), &pat.name, pattern != index) {
                                action = Some(("playlist.setClip", json!({"clip": i, "pattern": pattern, "preserveTrim": preserve})));
                            }
                        }
                    });
                });
                subs.push((id, label, entry));
            }
        }
        // The selection becomes one group; a grouped clip can leave with the rest of its group.
        if item(ui, "group", "Group", group.len() > 1) {
            action = Some(("playlist.group", json!({"clips": group, "inSight": true})));
        }
        if item(ui, "ungroup", "Ungroup", clip.group != 0) {
            action = Some(("playlist.ungroup", json!({"clips": [i], "inSight": true})));
        }
        if !matches!(clip.source, ClipSource::Automation { .. }) && item(ui, "consolidate", "Consolidate selected clips to audio…", true) {
            dialog = Some(("consolidate", json!({"clips": group, "effects": true})));
        }
        if let ClipSource::Audio { channel } = clip.source {
            ui.separator();
            let audio = clip.audio;
            // The takes of one loop recording lie over each other in one group, all muted but one.
            let lies_over = |other: &loopcraft_project::Clip| {
                other.group == clip.group && other.track == clip.track && other.start < clip.end() && clip.start < other.end()
            };
            if clip.group != 0 && project.clips.iter().filter(|other| lies_over(other)).count() > 1 {
                for (id, label, enabled, step) in
                    [("useTake", "Use this take", clip.muted, 0), ("nextTake", "Use next take", true, 1), ("previousTake", "Use previous take", true, -1)]
                {
                    if item(ui, id, label, enabled) {
                        action = Some(("playlist.useTake", json!({"clip": i, "step": step})));
                    }
                }
                if item(ui, "deleteOtherTakes", "Delete other takes", true) {
                    action = Some(("playlist.deleteOtherTakes", json!({"clip": i})));
                }
                ui.separator();
            }
            if item(ui, "edit", "Edit sample…", true) {
                action = Some(("audio.edit", json!({"channel": project.channels.iter().position(|c| c.id == channel)})));
            }
            if item(ui, "reverse", if audio.reversed { "Play forwards" } else { "Reverse" }, true) {
                action = Some(("playlist.clipProps", json!({"clip": i, "reversed": !audio.reversed})));
            }
            let gain = widgets::sub_menu(ui, "Gain", |ui| {
                for db in CLIP_GAINS {
                    if item(ui, &format!("gain{db}"), &format!("{db:+} dB"), audio.gain != db) {
                        action = Some(("playlist.clipProps", json!({"clip": i, "gain": db})));
                    }
                }
            });
            if item(ui, "removeFades", "Remove fades", audio.fade_in > 0 || audio.fade_out > 0) {
                action = Some(("playlist.clipProps", json!({"clip": i, "fade_in": 0, "fade_out": 0})));
            }
            let curve = widgets::sub_menu(ui, "Fade curve", |ui| {
                for (shape, label) in FadeCurve::ALL.into_iter().zip(["Straight", "Equal power", "S-curve"]) {
                    if item(ui, &format!("curve{shape:?}"), label, (audio.curve_in, audio.curve_out) != (shape, shape)) {
                        action = Some(("playlist.clipProps", json!({"clip": i, "curve_in": shape, "curve_out": shape})));
                    }
                }
            });
            if item(ui, "crossfade", "Crossfade", true) {
                action = Some(("playlist.crossfade", crossing(&group)));
            }
            ui.separator();
            if item(ui, "pitch", "Pitch and stretch…", true) {
                dialog = Some((
                    "clipPitch",
                    json!({"clip": i, "transpose": audio.transpose, "fine": audio.fine, "stretch": audio.stretch, "keep_length": audio.keep_length}),
                ));
            }
            if item(ui, "fitBars", "Fit to bars…", true) {
                dialog = Some(("fitBars", json!({"clip": i, "bars": (clip.len as f32 / bars.at(clip.start).len as f32).round().max(1.0)})));
            }
            if item(ui, "resetStretch", "Reset stretch", audio.stretched()) {
                action = Some(("playlist.clipProps", json!({"clip": i, "reset_stretch": true})));
            }
            let resample_label = if audio.resample { "Stretch mode: Resample (change pitch) ✓" } else { "Stretch mode: Resample (change pitch)" };
            if item(ui, "resample", resample_label, true) {
                action = Some(("playlist.clipProps", json!({"clip": i, "resample": !audio.resample})));
            }
            if item(ui, "chop", "Chop at transients…", !audio.reversed) {
                dialog = Some(("chopClip", json!({"clip": i})));
            }
            if item(ui, "stripSilence", "Strip silence…", !audio.reversed) {
                dialog = Some(("stripSilence", json!({"clip": i})));
            }
            subs = vec![("playlist.menu.gain", "Gain", gain), ("playlist.menu.fadeCurve", "Fade curve", curve)];
        }
        if let ClipSource::Automation { index } = clip.source {
            ui.separator();
            if item(ui, "editCurve", "Edit curve…", true) {
                action = Some(("automation.edit", json!({"automation": index})));
            }
            if item(ui, "properties", "Properties and LFO…", true) {
                action = Some(("automation.props", json!({"automation": index})));
            }
            if item(ui, "mergeAutomation", "Merge selected clips", group.len() > 1) {
                action = Some(("playlist.mergeAutomation", json!({"clips": group, "inSight": true})));
            }
        }
        ui.separator();
        if item(ui, "selectSource", "Select all of this source", true) {
            alike = Some(&clip.source);
        }
        for (id, label, command) in [
            ("selectStacked", "Select stacked clips", "playlist.selectStacked"),
            ("selectOverlapping", "Select overlapping clips", "playlist.selectOverlapping"),
        ] {
            if item(ui, id, label, true) {
                action = Some((command, json!({})));
            }
        }
        for (id, label, entry) in subs {
            widgets::submenu(app, ui, id, label, &entry);
        }
    });
    if let Some((command, params)) = action {
        app.clip_command(command, params);
    }
    if let Some((tool, given)) = dialog {
        crate::pianotools::open(app, tool, &given);
    }
    if let Some(source) = alike {
        app.playlist.selected = project.clips.iter().enumerate().filter(|(_, c)| c.source == *source).map(|(i, _)| i).collect();
    }

    app.playlist.hovered = ui.rect_contains_pointer(full);
    app.playlist.seen = ui.ctx().cumulative_frame_nr();
    app.playlist.body = full.intersect(ui.clip_rect());
    if std::mem::take(&mut app.playlist.quantize_pressed) && !app.playlist.selected.is_empty() {
        app.clip_command(QUANTIZE, json!({"clips": app.playlist.selected, "zoom": app.playlist.px_per_tick}));
    }
    if app.playlist.hovered && !ui.ctx().text_edit_focused() {
        let pressed = |modifiers: Modifiers, key: Key| ui.input_mut(|i| i.consume_key(modifiers, key));
        if pressed(Modifiers::COMMAND, Key::A) {
            app.playlist.selected = (0..project.clips.len()).filter(reach).collect();
        }
        // Delete, cut and copy take the selected clips, else the selected time.
        let group = app.playlist.selected.clone();
        let edits = [(Key::Delete, "remove", "delete"), (Key::Backspace, "remove", "delete"), (Key::X, "cut", "cut"), (Key::C, "copy", "copy")];
        for (key, clips, of_time) in edits {
            if resp.has_focus() && matches!(key, Key::Delete | Key::Backspace) {
                continue;
            }
            if !pressed(if clips == "remove" { Modifiers::NONE } else { Modifiers::COMMAND }, key) {
                continue;
            }
            if !group.is_empty() {
                app.exec(&format!("playlist.{clips}Clips"), json!({"clips": group, "inSight": true}));
            } else if time.is_some() {
                app.time_command(&format!("playlist.{of_time}Time"));
            }
        }
        // The copies follow the span the selection covers, and take the selection.
        if !group.is_empty() && (pressed(Modifiers::COMMAND, Key::D) || pressed(Modifiers::COMMAND, Key::B)) {
            app.clip_command("playlist.duplicateClips", json!({"clips": group, "inSight": true}));
        }
        // Ctrl+F crosses them over, Ctrl+E cuts them at the playhead.
        if !group.is_empty() && pressed(Modifiers::COMMAND, Key::F) {
            app.clip_command("playlist.crossfade", crossing(&group));
        }
        if !group.is_empty() && pressed(Modifiers::COMMAND, Key::E) {
            app.clip_command("playlist.split", json!({"clips": group, "tick": playhead, "inSight": true}));
        }
        // Ctrl+Enter selects the time the selected clips span, else the time in sight.
        if pressed(Modifiers::COMMAND, Key::Enter) {
            let (start, end) = (scroll.round(), (scroll + grid.width() / ppt).round());
            app.exec("playlist.selectSpan", json!({"clips": group, "start": start, "end": end, "inSight": true}));
        }
        // With Shift the song opens up for what is pasted; without, the clips land at the
        // playhead, on the first selected clip's track or the one under the pointer.
        if pressed(Modifiers::COMMAND | Modifiers::SHIFT, Key::V) {
            app.time_command("playlist.pasteTime");
        }
        if pressed(Modifiers::COMMAND, Key::V) {
            let under = ui.input(|i| i.pointer.hover_pos()).filter(|pos| grid.contains(*pos)).and_then(|pos| lane_of(pos.y));
            let track = group.first().and_then(|first| project.clips.get(*first)).map(|c| c.track).or(under);
            app.clip_command("playlist.pasteClips", json!({"at": app.transport.tick, "track": track, "inSight": true}));
        }
    }
    // (Alt turns the wheel to the tracks' heights.)
    if resp.hovered() && !alt {
        let (delta, zoom) = ui.input(|i| (i.smooth_scroll_delta, i.zoom_delta()));
        let view = &mut app.playlist;
        if zoom != 1.0 {
            view.px_per_tick = (view.px_per_tick * zoom).clamp(ZOOM.0, ZOOM.1);
        }
        view.scroll = (view.scroll - delta.x / ppt).max(0.0);
        view.scroll_y = (view.scroll_y - delta.y).clamp(0.0, max_scroll_y);
    }
    // The overview of the song (and some bars after it) across the top, the scroll bar down the tracks.
    let page = grid.width() / ppt;
    let song = (project.song_len().saturating_add(bar.saturating_mul(8)) as f32).max(scroll + page);
    p.rect_filled(Rect::from_min_max(pos2(picker.right(), rect.top()), pos2(rect.right(), ruler.top())), 0.0, t::INSET());
    overview::show(app, ui, &project, Rect::from_min_max(pos2(grid.left(), rect.top()), pos2(grid.right(), ruler.top())), grid.width(), song);
    let down = Rect::from_min_max(grid.right_top(), pos2(rect.right(), grid.bottom()));
    if let Some(to) = widgets::scrollbar(app, ui, &p, "playlist.scroll.y", down, scroll_y, grid.height(), rows_h, "Scroll through the tracks") {
        app.playlist.scroll_y = to;
    }
    // The pointer shows what a press would do: take hold of a clip, or use the tool in hand. A
    // right-button drag holds the delete tool for as long as it lasts.
    if let Some(pos) = app.playlist.sweep.at() {
        widgets::tool_cursor(ui, pos, Tool::Delete);
    } else if let Some(pos) = resp.hover_pos() {
        match clip_at(pos).filter(|_| matches!(tool, Tool::Draw | Tool::Select)) {
            Some((_, cr, _)) => {
                ui.ctx().set_cursor_icon(if edge_at(pos.x, cr).is_some() { egui::CursorIcon::ResizeHorizontal } else { egui::CursorIcon::Grab })
            }
            None if tool == Tool::Select => ui.ctx().set_cursor_icon(egui::CursorIcon::Crosshair),
            None => widgets::tool_cursor(ui, pos, tool),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ControlRequest;
    use loopcraft_engine::Session;

    #[test]
    fn keyboard_focus_scrolls_the_mixer_track_menu_before_assignment() {
        let mut rig = crate::rig::Rig::with(Session::default(), 1.0 / 60.0);
        rig.h.ctx.memory_mut(|m| m.request_focus(egui::Id::unique("playlist.track0.more")));
        rig.frames(3);
        let press = |rig: &mut crate::rig::Rig, key| {
            rig.h.key_press(key);
            rig.frames(8);
        };
        let open_menu = |rig: &mut crate::rig::Rig| {
            for key in [Key::Space, Key::End, Key::ArrowRight] {
                press(rig, key);
            }
        };
        open_menu(&mut rig);
        let menu = "playlist.track0.menu.mixer";
        let last = rig.app().session.project.mixer.len() - 1;
        let first_hidden = (0..last)
            .find(|i| rig.app().last_clipped.iter().any(|&row| rig.app().last_widgets[row].0 == format!("{menu}.{i}")))
            .expect("the default mixer extends below the menu");
        let visible_focus = |rig: &crate::rig::Rig, item: &str| {
            let id = rig.h.ctx.memory(|m| m.focused()).unwrap();
            let row = rig.h.ctx.read_response(id).unwrap();
            assert_eq!(row.rect, rig.rect(&format!("{menu}.{item}")));
            assert!(row.interact_rect.top() <= row.rect.top() && row.interact_rect.bottom() >= row.rect.bottom());
        };
        // None comes first, followed by the master (0) and the inserts.
        for _ in 0..=first_hidden {
            press(&mut rig, Key::ArrowDown);
        }
        visible_focus(&rig, &first_hidden.to_string());
        press(&mut rig, Key::End);
        visible_focus(&rig, &last.to_string());
        assert_eq!(rig.app().session.project.tracks[0].insert, None);
        press(&mut rig, Key::Enter);
        assert_eq!(rig.app().session.project.tracks[0].insert, Some(last));
        open_menu(&mut rig);
        visible_focus(&rig, "none");
        press(&mut rig, Key::Enter);
        assert_eq!(rig.app().session.project.tracks[0].insert, None);
    }

    #[test]
    fn the_picker_transposes_the_patterns_picked_together() {
        let mut rig = crate::rig::Rig::with(Session::default(), 1.0 / 60.0);
        let add = |rig: &mut crate::rig::Rig, name: &str, key: u8| {
            let i = rig.run("pattern.add", json!({"name": name}))["pattern"].as_u64().unwrap() as usize;
            rig.run("note.add", json!({"pattern": i, "channel": 0, "start": 0, "key": key}));
            i
        };
        let (bass, drums, lead) = (add(&mut rig, "Bass", 36), add(&mut rig, "Drums", 60), add(&mut rig, "Lead", 72));
        let key = |rig: &crate::rig::Rig, i: usize| rig.app().session.project.patterns[i].notes.values().flatten().next().unwrap().key;
        let row = |i: usize| format!("playlist.pattern{i}");

        // Shift+click picks the run from the selected pattern; a plain click lets it go.
        rig.click(&row(bass));
        rig.send("ui.click", json!({"id": row(lead), "shift": true}));
        assert_eq!(rig.app().session.view.arrange.pattern_picks.as_deref(), Some([bass, drums, lead].as_slice()));
        rig.click(&row(bass));
        assert!(rig.app().session.view.arrange.pattern_picks.is_none());

        // Ctrl+click adds Lead to Bass; the menu of a picked row opens the dialog on both.
        rig.send("ui.click", json!({"id": row(lead), "ctrl": true}));
        assert_eq!(rig.app().session.view.arrange.pattern_picks.as_deref(), Some([bass, lead].as_slice()));
        let open = |rig: &mut crate::rig::Rig| {
            rig.send("ui.click", json!({"id": row(lead), "button": "secondary"}));
            rig.click(&format!("{}.menu.transpose", row(lead)));
            assert_eq!(rig.app().session.view.piano.dialog.as_ref().map(|d| d.params["patterns"].clone()), Some(json!([bass, lead])));
        };
        open(&mut rig);
        // Escape leaves it with nothing changed.
        let before = rig.app().session.project.clone();
        rig.key("Escape");
        assert!(rig.app().session.view.piano.dialog.is_none() && *rig.app().session.project == *before);

        open(&mut rig);
        rig.click("piano.dialog.semitones.more");
        rig.click("piano.dialog.semitones.more");
        rig.click("piano.dialog.go");
        assert_eq!((key(&rig, bass), key(&rig, drums), key(&rig, lead)), (38, 60, 74));
        assert_eq!(rig.app().session.view.arrange.pattern_picks.as_deref(), Some([bass, lead].as_slice()), "the picks stay for another go");
        rig.run("edit.undo", json!({}));
        assert_eq!((key(&rig, bass), key(&rig, lead)), (36, 72), "one undo step");
        assert!(rig.app().session.view.arrange.pattern_picks.is_none(), "an undo lets the picks go");
        rig.frames(32);
        rig.click(&row(bass));
        rig.send("ui.click", json!({"id": row(lead), "ctrl": true}));

        // A reorder cancels the open dialog before its old indexes can be submitted.
        open(&mut rig);
        rig.click("piano.dialog.semitones.more");
        rig.run("pattern.moveUp", json!({"pattern": drums}));
        assert!(!rig.has("piano.dialog.go") && rig.app().session.view.piano.dialog.is_none());
        assert_eq!((key(&rig, drums), key(&rig, bass), key(&rig, lead)), (36, 60, 72));
        rig.run("edit.undo", json!({}));

        // Removing the last pick leaves the selection empty until another row is picked.
        rig.click(&row(bass));
        for (i, expected) in [(lead, vec![bass, lead]), (bass, vec![lead]), (lead, vec![]), (drums, vec![drums])] {
            rig.frames(32);
            rig.send("ui.click", json!({"id": row(i), "ctrl": true}));
            assert_eq!(rig.app().session.view.arrange.pattern_picks.as_ref(), Some(&expected));
        }
        rig.click(&row(bass));
        // A row that is not picked transposes alone.
        rig.send("ui.click", json!({"id": row(drums), "button": "secondary"}));
        rig.click(&format!("{}.menu.transpose", row(drums)));
        assert_eq!(rig.app().session.view.piano.dialog.as_ref().map(|d| d.params["patterns"].clone()), Some(json!([drums])));
    }

    #[test]
    fn the_picker_clears_its_selection_when_opening_another_song() {
        let dir = crate::rig::sandbox("picker-song");
        std::fs::create_dir_all(&dir).unwrap();
        let mut rig = crate::rig::Rig::with(Session::default(), 1.0 / 60.0);
        for (name, key) in [("Bass", 36), ("Lead", 72)] {
            let pattern = rig.run("pattern.add", json!({"name": name}))["pattern"].clone();
            rig.run("note.add", json!({"pattern": pattern, "channel": 0, "start": 0, "key": key}));
        }
        let other = dir.join("other.loopproj");
        rig.run("file.save", json!({"path": other}));
        rig.run("pattern.transpose", json!({"pattern": 1, "semitones": 2}));
        rig.run("file.save", json!({"path": dir.join("current.loopproj")}));
        rig.click("playlist.pattern1");
        rig.send("ui.click", json!({"id": "playlist.pattern2", "ctrl": true}));
        assert_eq!(rig.app().session.view.arrange.pattern_picks, Some(vec![1, 2]));

        rig.run("file.open", json!({"path": other}));
        assert!(rig.app().session.view.arrange.pattern_picks.is_none());
        rig.send("ui.click", json!({"id": "playlist.pattern2", "button": "secondary"}));
        rig.click("playlist.pattern2.menu.transpose");
        rig.click("piano.dialog.semitones.more");
        rig.click("piano.dialog.go");
        let project = &rig.app().session.project;
        let channel = project.channels[0].id;
        assert_eq!((project.patterns[1].notes[&channel][0].key, project.patterns[2].notes[&channel][0].key), (36, 73));
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// A typed amount goes through whole, as far as the command takes it: five octaves either way.
    #[test]
    fn the_picker_transposes_by_a_typed_amount_beyond_four_octaves() {
        for (key, typed, to) in [(36, "60", 96), (96, "-60", 36)] {
            let mut rig = crate::rig::Rig::with(Session::default(), 1.0 / 60.0);
            rig.run("note.add", json!({"pattern": 0, "channel": 0, "start": 0, "key": key}));
            rig.send("ui.click", json!({"id": "playlist.pattern0", "button": "secondary"}));
            rig.click("playlist.pattern0.menu.transpose");
            rig.click("piano.dialog.semitones");
            rig.key("Backspace");
            rig.text(typed);
            // Enter takes the typed value and applies the dialog.
            rig.key("Enter");
            assert!(rig.app().session.view.piano.dialog.is_none());
            assert_eq!(rig.app().session.project.patterns[0].notes.values().flatten().next().map(|n| n.key), Some(to), "{typed}");
        }
    }

    #[test]
    fn the_picker_honors_ctrl_on_a_quick_second_click() {
        let mut rig = crate::rig::Rig::with(Session::default(), 1.0 / 240.0);
        rig.run("note.add", json!({"channel": 0, "pattern": 0, "start": 0, "key": 72, "len": 96}));
        rig.click("playlist.pattern0");
        rig.send("ui.click", json!({"id": "playlist.pattern0", "ctrl": true}));
        assert_eq!(rig.app().session.view.arrange.pattern_picks, Some(vec![]));
        assert!(!rig.app().session.view.piano_roll);

        rig.frames(240);
        rig.double_click("playlist.pattern0");
        assert!(rig.app().session.view.piano_roll);
    }

    /// Patterns have no ids, so a reorder (or an undo of one) lets the picks go rather than pass them
    /// to whichever pattern took a picked place, even one of the same name.
    #[test]
    fn the_picker_lets_its_picks_go_when_patterns_move() {
        let mut rig = crate::rig::Rig::with(Session::default(), 1.0 / 60.0);
        for (name, key) in [("Bass", 36), ("Bass", 40), ("Lead", 72)] {
            let i = rig.run("pattern.add", json!({"name": name}))["pattern"].clone();
            rig.run("note.add", json!({"pattern": i, "channel": 0, "start": 0, "key": key}));
        }
        let keys =
            |rig: &crate::rig::Rig| rig.app().session.project.patterns[1..].iter().map(|p| p.notes.values().flatten().next().unwrap().key).collect::<Vec<_>>();
        for (command, undo) in [("pattern.moveDown", false), ("pattern.moveDown", true), ("pattern.moveUp", false)] {
            // The Bass pattern picked with Lead, which then swaps places with the other Bass.
            let first = if command == "pattern.moveUp" { 2 } else { 1 };
            rig.frames(32);
            rig.click(&format!("playlist.pattern{first}"));
            rig.send("ui.click", json!({"id": "playlist.pattern3", "ctrl": true}));
            assert_eq!(rig.app().session.view.arrange.pattern_picks, Some(vec![first, 3]));
            let before = keys(&rig);
            rig.run(command, json!({"pattern": first}));
            if undo {
                rig.frames(2);
                rig.run("edit.undo", json!({}));
            }
            rig.frames(2);
            assert!(rig.app().session.view.arrange.pattern_picks.is_none(), "{command} undo={undo}");
            // Lead's menu now transposes Lead alone: neither Bass changes.
            rig.send("ui.click", json!({"id": "playlist.pattern3", "button": "secondary"}));
            rig.click("playlist.pattern3.menu.transpose");
            rig.click("piano.dialog.semitones.more");
            rig.click("piano.dialog.go");
            let after = keys(&rig);
            let moved = if undo { before.clone() } else { vec![before[1], before[0], before[2]] };
            assert_eq!(after, vec![moved[0], moved[1], moved[2] + 1], "{command} undo={undo}");
        }
    }

    #[test]
    fn moving_identical_patterns_and_stepping_history_release_picker_targets() {
        // `pattern.move` is a drag in the pattern list: the first Bass below the second.
        for command in ["pattern.moveDown", "pattern.move", "edit.undo", "edit.redo"] {
            let mut rig = crate::rig::Rig::with(Session::default(), 1.0 / 60.0);
            for (i, name, key) in [(1, "Bass", 36), (2, "Bass", 36), (3, "Lead", 72)] {
                rig.run("pattern.add", json!({"name": name}));
                rig.run("note.add", json!({"pattern": i, "channel": 0, "start": 0, "key": key}));
                rig.run("playlist.addClip", json!({"pattern": i, "start": i * 384}));
            }
            assert_eq!(rig.app().session.project.patterns[1], rig.app().session.project.patterns[2]);
            if command.starts_with("edit.") {
                rig.run("pattern.moveDown", json!({"pattern": 1}));
            }
            if command == "edit.redo" {
                rig.run("edit.undo", json!({}));
            }
            let bass = if command == "edit.undo" { 2 } else { 1 };
            rig.click(&format!("playlist.pattern{bass}"));
            rig.send("ui.click", json!({"id": "playlist.pattern3", "ctrl": true}));
            assert_eq!(rig.app().session.view.arrange.pattern_picks, Some(vec![bass, 3]));
            rig.run(command, json!({"pattern": 1, "to": 2}));
            rig.send("ui.click", json!({"id": "playlist.pattern3", "button": "secondary"}));
            rig.click("playlist.pattern3.menu.transpose");
            rig.click("piano.dialog.semitones.more");
            rig.click("piano.dialog.go");

            let project = &rig.app().session.project;
            let clips: Vec<_> = project
                .clips
                .iter()
                .map(|clip| {
                    let ClipSource::Pattern { index } = clip.source else { panic!("expected a pattern clip") };
                    (clip.start, project.patterns[index].notes.values().flatten().next().unwrap().key)
                })
                .collect();
            assert_eq!(clips, [(384, 36), (768, 36), (1152, 73)], "{command}");
        }
    }

    /// The pattern a click on the grid places keeps its mark while others are picked for transposing.
    #[test]
    fn the_picker_marks_the_placed_pattern_outside_the_picks() {
        use egui::accesskit::Role;
        use egui_kittest::kittest::{NodeT, Queryable};
        let mut rig = crate::rig::Rig::with(Session::default(), 1.0 / 60.0);
        for name in ["Bass", "Lead"] {
            rig.run("pattern.add", json!({"name": name}));
        }
        let placed = |rig: &crate::rig::Rig, name: &str| {
            rig.h.get_by_role_and_label(Role::Button, name).accesskit_node().description().is_some_and(|d| d.starts_with("Placed"))
        };
        rig.click("playlist.pattern1");
        rig.send("ui.click", json!({"id": "playlist.pattern2", "ctrl": true}));
        rig.frames(32);
        rig.send("ui.click", json!({"id": "playlist.pattern1", "ctrl": true}));
        rig.frames(2);
        assert_eq!(rig.app().session.view.arrange.pattern_picks, Some(vec![2]));
        assert_eq!(rig.app().session.pattern, 1);
        assert!(placed(&rig, "Bass") && !placed(&rig, "Lead"));
    }

    /// An effect dragged out of the browser onto the header of a track linked to a mixer track joins
    /// that mixer track's chain, whichever mixer track is selected; an unlinked header and the grid take none.
    #[test]
    fn an_effect_dropped_on_a_linked_track_header_joins_its_mixer_track() {
        let dir = crate::rig::sandbox("playlist-head-effect");
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("linked.loopproj");
        let mut rig = crate::rig::Rig::with(Session::default(), 1.0 / 60.0);
        // The plugins tab, with the effects in sight.
        rig.h.state_mut().browser_tab = 2;
        rig.h.state_mut().browser_closed.push("generators");
        rig.run("playlist.track", json!({"track": 0, "insert": 3}));
        rig.run("mixer.select", json!({"insert": 1}));
        let kinds = |rig: &crate::rig::Rig| {
            let project = &rig.app().session.project;
            let effects = project.mixer.iter().map(|m| m.effects.iter().map(|fx| fx.plugin.kind).collect::<Vec<_>>()).collect::<Vec<_>>();
            (project.channels.len(), project.clips.len(), effects)
        };
        let before = kinds(&rig);
        let drop_on = |rig: &mut crate::rig::Rig, to: Value| {
            rig.send("ui.drag", json!({"from": "browser.plugin.reverb", "to": to}));
            assert!(rig.app().drag.is_none());
        };

        // An unlinked header and the grid leave the project as it was.
        drop_on(&mut rig, json!("playlist.track1.name"));
        let on_grid = pos2(rig.rect("playlist.grid").left() + 40.0, rig.rect("playlist.track0.name").center().y);
        drop_on(&mut rig, json!([on_grid.x, on_grid.y]));
        assert_eq!(kinds(&rig), before);

        // The linked header: one Reverb on insert 3, no channel, no clip, one undo step.
        let steps = rig.app().session.history().0.len();
        drop_on(&mut rig, json!("playlist.track0.name"));
        assert_eq!(rig.app().session.history().0.len(), steps + 1);
        let (channels, clips, effects) = kinds(&rig);
        assert_eq!((channels, clips, effects[3].as_slice()), (before.0, before.1, [loopcraft_project::PluginKind::Reverb].as_slice()));
        assert!(effects.iter().enumerate().all(|(i, fx)| i == 3 || *fx == before.2[i]), "{effects:?}");
        rig.run("edit.undo", json!({}));
        assert_eq!(kinds(&rig), before);
        rig.run("edit.redo", json!({}));
        rig.run("file.save", json!({"path": path}));
        rig.run("edit.undo", json!({}));
        rig.run("file.open", json!({"path": path}));
        assert_eq!(kinds(&rig).2[3], [loopcraft_project::PluginKind::Reverb]);
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// A stack of two on the first track, a partial overlap on the second, a pair that only touch on the
    /// third: the clip menu selects what lies over a lower clip.
    #[test]
    fn the_clip_menu_selects_stacked_and_overlapping_clips() {
        let mut rig = crate::rig::Rig::with(Session::default(), 1.0 / 60.0);
        for (track, start) in [(0, 0), (0, 0), (1, 0), (1, 192), (2, 0), (2, 384), (1, 576)] {
            rig.run("playlist.addClip", json!({"track": track, "start": start, "len": 384}));
        }
        rig.run("playlist.muteClips", json!({"clips": [0], "muted": true}));
        rig.run("playlist.group", json!({"clips": [0, 1]}));
        assert!(loopcraft_engine::workspace::groups_on());
        // (The last clip only touches the end of the overlap.)
        for (item, selected) in [("selectStacked", [1].as_slice()), ("selectOverlapping", &[1, 3])] {
            rig.click("playlist.clip4.menu");
            rig.click(&format!("playlist.menu.{item}"));
            assert_eq!(rig.app().playlist.selected, selected, "{item}");
        }
        let lower = rig.app().session.project.clips[0].clone();
        rig.run("options.groups", json!({"on": false}));
        rig.send("ui.move", json!({"id": "playlist.clip4"}));
        rig.key("Delete");
        rig.run("options.groups", json!({"on": true}));
        let clips = &rig.app().session.project.clips;
        assert_eq!(clips.len(), 5);
        assert_eq!(clips[0], lower);
    }

    /// Only the playlist's own keys and drags: the preferences are one per process, and other tests rebind shortcuts.
    #[test]
    fn edges_resize_the_ruler_selects_time_and_the_clipboard_keys_work_on_clips() {
        let mut session = Session::default();
        session.view.browser = false;
        session.execute("playlist.addClip", &json!({"start": 384})).unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        let mut h = egui_kittest::Harness::builder().with_size(vec2(1400.0, 860.0)).build_eframe(|_| LoopcraftApp::new(session).with_control(rx));
        // A control request, then the frames its pointer events take to play back.
        let mut send = |method: &str, params: Value| {
            let (reply, replies) = std::sync::mpsc::channel();
            tx.send(ControlRequest::new(method, params, reply)).unwrap();
            for _ in 0..24 {
                for event in h.state_mut().take_synthetic_input() {
                    h.event(event);
                }
                h.step();
            }
            let reply = replies.try_recv().unwrap();
            assert_eq!(reply["ok"], true, "{method}: {reply}");
            let app = h.state();
            let rect = |id: &str| app.last_widgets.iter().rev().find(|(widget, _)| widget == id).map(|(_, rect)| *rect);
            let clips: Vec<_> = app.session.project.clips.iter().map(|c| (c.track, c.start, c.len, c.offset)).collect();
            (clips, app.session.view.arrange.time, app.playlist.selected.clone(), rect("playlist.clip0"), rect("playlist.ruler"))
        };
        let (.., clip, ruler) = send("ui.widgets", json!({}));
        let (clip, ruler, beat) = (clip.unwrap(), ruler.unwrap(), View::default().px_per_tick * 96.0);

        // The start moves a beat later and the offset with it: what the clip plays stays put.
        let edge = clip.left_center() + vec2(2.0, 0.0);
        let (clips, ..) = send("ui.drag", json!({"from": [edge.x, edge.y], "to": [edge.x + beat, edge.y]}));
        assert_eq!(clips, [(0, 480, 288, 96)]);
        // No earlier than the start of its source.
        let (clips, ..) = send("ui.drag", json!({"from": [edge.x + beat, edge.y], "to": [edge.x - 3.0 * beat, edge.y]}));
        assert_eq!(clips, [(0, 384, 384, 0)]);
        // With Alt the edge leaves the grid.
        let (clips, ..) = send("ui.drag", json!({"from": [edge.x, edge.y], "to": [edge.x + beat / 2.0, edge.y], "alt": true}));
        assert!(clips[0].1 > 384 && clips[0].1 % 96 != 0 && clips[0].1 + clips[0].2 == 768 && clips[0].3 == clips[0].1 - 384, "{clips:?}");
        send("engine.execute", json!({"command": "edit.undo"}));

        let from = ruler.left_center() + vec2(beat, 0.0);
        let (_, time, ..) = send("ui.drag", json!({"from": [from.x, from.y], "to": [from.x + 4.0 * beat, from.y], "shift": true}));
        assert_eq!(time, Some((96, 480)));
        let (_, time, ..) = send("ui.click", json!({"x": from.x, "y": from.y, "shift": true}));
        assert_eq!(time, None, "Shift+click clears it");

        // Over the playlist, copy and paste are the playlist's: the copy lands at the playhead and is selected.
        send("ui.click", json!({"id": "playlist.tool.select"}));
        send("ui.click", json!({"id": "playlist.clip0"}));
        send("ui.key", json!({"key": "C", "ctrl": true}));
        let (clips, _, selected, ..) = send("ui.key", json!({"key": "V", "ctrl": true}));
        assert_eq!((clips, selected), (vec![(0, 384, 384, 0), (0, 0, 384, 0)], vec![1]));
        let (clips, _, selected, ..) = send("ui.key", json!({"key": "B", "ctrl": true}));
        assert_eq!((clips.len(), clips[2], selected), (3, (0, 384, 384, 0), vec![2]), "Ctrl+B duplicates to the right");
        let (clips, ..) = send("ui.key", json!({"key": "X", "ctrl": true}));
        assert_eq!(clips.len(), 2);

        // The selection names clips by their place: it rides out a drag of its own clip and an
        // edit of something else.
        let (_, _, selected, clip, _) = send("ui.click", json!({"id": "playlist.clip0"}));
        let at = clip.unwrap().center();
        let (clips, _, dragged, ..) = send("ui.drag", json!({"from": [at.x, at.y], "to": [at.x + beat, at.y]}));
        let (_, _, kept, ..) = send("engine.execute", json!({"command": "mixer.set", "params": {"insert": 1, "volume": 0.5}}));
        assert_eq!((selected, dragged, kept, clips[0].1), (vec![0], vec![0], vec![0], 480));
        // When the clips change behind the playlist (here one goes and another comes, which
        // leaves as many as before) it lets go of them.
        let app = h.state_mut();
        app.exec("playlist.removeClip", json!({"clip": 0}));
        app.exec("playlist.addClip", json!({"start": 1536}));
        h.step();
        assert!(h.state().session.project.clips.len() == 2 && h.state().playlist.selected.is_empty());
    }

    #[test]
    fn shift_v_drag_drops_a_copy_with_its_own_pattern() {
        let mut session = Session::default();
        session.view.browser = false;
        for (command, params) in [
            ("channel.step", json!({"channel": 0, "step": 4})),
            ("playlist.addClip", json!({"start": 0, "track": 0})),
            ("playlist.addClip", json!({"start": 384, "track": 1})),
            ("playlist.setClip", json!({"clip": 1, "start": 480, "len": 288, "offset": 96})),
        ] {
            session.execute(command, &params).unwrap();
        }
        let originals = session.project.clips.clone();
        let (tx, rx) = std::sync::mpsc::channel();
        let mut h = egui_kittest::Harness::builder().with_size(vec2(1400.0, 860.0)).build_eframe(|_| LoopcraftApp::new(session).with_control(rx));
        let mut send = |method: &str, params: Value| {
            let (reply, replies) = std::sync::mpsc::channel();
            tx.send(ControlRequest::new(method, params, reply)).unwrap();
            for _ in 0..24 {
                for event in h.state_mut().take_synthetic_input() {
                    h.event(event);
                }
                h.step();
            }
            let reply = replies.try_recv().unwrap();
            assert_eq!(reply["ok"], true, "{method}: {reply}");
            let app = h.state();
            let rect = |id: &str| app.last_widgets.iter().rev().find(|(widget, _)| widget == id).map_or(Rect::NOTHING, |(_, rect)| *rect);
            let project = &app.session.project;
            (project.clips.clone(), project.patterns.len(), app.playlist.selected.clone(), rect("playlist.clip0"), rect("playlist.clip1"))
        };
        let (.., top, trimmed) = send("ui.widgets", json!({}));
        let (at, beat) = (trimmed.center(), View::default().px_per_tick * 96.0);
        // Four beats later (into the next bar), a track further down.
        let to = at + vec2(4.0 * beat, trimmed.center().y - top.center().y);
        let drag = json!({"from": [at.x, at.y], "to": [to.x, to.y], "shift": true});

        // With V held the copy lands with a pattern of its own and the clip's trim: one step.
        send("ui.key", json!({"key": "V", "shift": true, "action": "down"}));
        let (clips, patterns, selected, ..) = send("ui.drag", drag.clone());
        send("ui.key", json!({"key": "V", "shift": true, "action": "up"}));
        let copy = loopcraft_project::Clip { source: ClipSource::Pattern { index: 1 }, start: 864, track: 2, ..originals[1].clone() };
        assert_eq!((&clips[..2], &clips[2], clips.len(), patterns, selected), (&originals[..], &copy, 3, 2, vec![2]));
        let (clips, patterns, ..) = send("engine.execute", json!({"command": "edit.undo"}));
        assert_eq!((clips, patterns), (originals.clone(), 1), "one undo takes the clip and the pattern");

        // A locked track turns the drop away and nothing is left behind.
        send("engine.execute", json!({"command": "playlist.track", "params": {"track": 2, "locked": true}}));
        send("ui.key", json!({"key": "V", "shift": true, "action": "down"}));
        let (clips, patterns, ..) = send("ui.drag", drag.clone());
        send("ui.key", json!({"key": "V", "shift": true, "action": "up"}));
        assert_eq!((&clips, patterns), (&originals, 1));

        // Shift alone still drags a copy that shares the pattern.
        let (clips, patterns, ..) = send("ui.drag", drag);
        assert_eq!((clips.len(), patterns, &clips[2].source), (3, 1, &ClipSource::Pattern { index: 0 }));
    }

    #[test]
    fn shift_q_quantizes_only_selected_group_members() {
        let mut rig = crate::rig::Rig::with(Session::default(), 0.1);
        for (track, start) in [(0, 22), (1, 50)] {
            rig.run("playlist.addClip", json!({"track": track, "start": start}));
        }
        rig.run("playlist.group", json!({"clips": [0, 1]}));
        rig.run("playlist.snap", json!({"snap": "step"}));
        rig.click("playlist.tool.select");
        rig.click("playlist.clip0");
        let starts = |rig: &crate::rig::Rig| rig.app().session.project.clips.iter().map(|c| c.start).collect::<Vec<_>>();
        rig.send("ui.key", json!({"key": "Q", "shift": true}));
        assert_eq!(starts(&rig), [24, 48]);
        rig.run("edit.undo", json!({}));
        rig.click("playlist.clip0");
        rig.send("ui.click", json!({"id": "playlist.clip1", "shift": true}));
        rig.send("ui.key", json!({"key": "Q", "shift": true}));
        assert_eq!(starts(&rig), [24, 50]);
    }

    #[test]
    fn shift_q_on_line_quantizes_to_the_lines_the_zoom_shows() {
        let mut rig = crate::rig::Rig::with(Session::default(), 0.1);
        for (track, start) in [(0, 24), (1, 17)] {
            rig.run("playlist.addClip", json!({"track": track, "start": start}));
        }
        rig.h.state_mut().playlist.px_per_tick = 1.0;
        rig.frames(2);
        rig.click("playlist.tool.select");
        rig.click("playlist.clip0");
        rig.send("ui.click", json!({"id": "playlist.clip1", "shift": true}));
        let starts = |rig: &crate::rig::Rig| rig.app().session.project.clips.iter().map(|c| c.start).collect::<Vec<_>>();
        // At a point a tick Line is half steps: the clip on one stays, the other takes the nearest.
        rig.send("ui.key", json!({"key": "Q", "shift": true}));
        assert_eq!(starts(&rig), [24, 12]);
        // At the usual zoom it is beats.
        rig.h.state_mut().playlist.px_per_tick = 0.165;
        rig.frames(2);
        rig.send("ui.key", json!({"key": "Q", "shift": true}));
        assert_eq!(starts(&rig), [0, 0]);
    }

    #[test]
    fn the_grid_draws_the_snap_lines_counted_from_each_signature() {
        let mut rig = crate::rig::Rig::with(Session::default(), 0.1);
        // The ticks up to `last` of the lines drawn across the grid in `color` at a zoom.
        let lines = |rig: &mut crate::rig::Rig, ppt: f32, color: egui::Color32, last: u32| {
            let view = &mut rig.h.state_mut().playlist;
            (view.px_per_tick, view.scroll) = (ppt, 0.0);
            rig.frames(2);
            let grid = rig.rect("playlist.grid");
            let at = crate::painted_grid(rig.h.output(), grid).into_iter().filter(|(_, c)| *c == color);
            let mut ticks: Vec<u32> = at.map(|(x, _)| ((x - grid.left()) / ppt).round() as u32).filter(|t| *t <= last).collect();
            ticks.sort_unstable();
            ticks
        };
        let (bar, guide, sub) = (t::GRID_BAR(), t::GRID_LINE(), t::GRID_LINE().gamma_multiply(0.5));
        // Line of one bar, then zoomed out to two: every other bar line becomes a guide.
        assert_eq!((lines(&mut rig, 0.02, bar, 1536), lines(&mut rig, 0.02, guide, 1536)), (vec![0, 384, 768, 1152, 1536], vec![]));
        assert_eq!((lines(&mut rig, 0.015, bar, 1536), lines(&mut rig, 0.015, guide, 1536)), (vec![0, 768, 1536], vec![384, 1152]));
        // A sixth of a beat too dense to draw thins to lines it still snaps to.
        rig.run("playlist.snap", json!({"snap": "sixthbeat"}));
        for color in [bar, guide, sub] {
            assert!(lines(&mut rig, 0.4, color, 3000).iter().all(|t| t.is_multiple_of(16)));
        }
        // In 3/32 steps run on across the 36-tick bars, whose lines stay, strong where a step lands.
        rig.run("pattern.timeSignature", json!({"numerator": 3, "denominator": 32}));
        rig.run("playlist.snap", json!({"snap": "step"}));
        assert_eq!((lines(&mut rig, 1.0, bar, 144), lines(&mut rig, 1.0, guide, 144)), (vec![0, 72, 144], vec![24, 36, 48, 96, 108, 120]));
        // A 4/4 from bar 3 (tick 72) starts a step grid of its own there.
        rig.run("marker.signature", json!({"bar": 3, "numerator": 4, "denominator": 4}));
        assert_eq!(
            (lines(&mut rig, 1.0, bar, 200), lines(&mut rig, 1.0, guide, 200), lines(&mut rig, 1.0, sub, 200)),
            (vec![0, 72], vec![24, 36, 48, 168], vec![96, 120, 144, 192])
        );
    }

    #[test]
    fn shift_q_quantizes_from_the_focused_grid_with_the_pointer_elsewhere() {
        use egui::{Key, Modifiers};
        use egui_kittest::kittest::Queryable;
        let mut rig = crate::rig::Rig::with(Session::default(), 1.0 / 60.0);
        for (track, start) in [(0, 22), (1, 50), (2, 70)] {
            rig.run("playlist.addClip", json!({"track": track, "start": start}));
        }
        rig.run("playlist.snap", json!({"snap": "step"}));
        rig.h.get_by_label_contains("Playlist,").focus();
        rig.frames(3);
        rig.send("ui.move", json!({"x": 1.0, "y": 1.0}));
        let press = |rig: &mut crate::rig::Rig, modifiers, key| {
            rig.h.key_press_modifiers(modifiers, key);
            rig.frames(8);
        };
        // From the first track's start, Shift and the arrows take in the clips at 22 and 50.
        for key in [Key::ArrowRight, Key::ArrowRight, Key::ArrowDown] {
            press(&mut rig, Modifiers::SHIFT, key);
        }
        assert!(!rig.app().playlist.hovered && rig.app().playlist.selected == [0, 1]);
        press(&mut rig, Modifiers::SHIFT, Key::Q);
        let starts = rig.app().session.project.clips.iter().map(|c| c.start).collect::<Vec<_>>();
        assert_eq!(starts, [24, 48, 70], "the unselected clip stays put");
    }

    #[test]
    fn quantize_follows_its_bound_key_on_the_focused_grid_and_under_the_pointer() {
        use egui::{Key, Modifiers};
        use egui_kittest::kittest::Queryable;
        let mut rig = crate::rig::Rig::with(Session::default(), 1.0 / 60.0);
        for (track, start) in [(0, 22), (1, 50)] {
            rig.run("playlist.addClip", json!({"track": track, "start": start}));
        }
        rig.run("playlist.snap", json!({"snap": "step"}));
        rig.run("options.shortcut", json!({"command": QUANTIZE, "shortcut": "Q"}));
        rig.h.get_by_label_contains("Playlist,").focus();
        rig.frames(3);
        rig.send("ui.move", json!({"x": 1.0, "y": 1.0}));
        let press = |rig: &mut crate::rig::Rig, modifiers, key| {
            rig.h.key_press_modifiers(modifiers, key);
            rig.frames(8);
        };
        let starts = |rig: &crate::rig::Rig| rig.app().session.project.clips.iter().map(|c| c.start).collect::<Vec<_>>();
        for key in [Key::ArrowRight, Key::ArrowRight, Key::ArrowDown] {
            press(&mut rig, Modifiers::SHIFT, key);
        }
        assert_eq!(rig.app().playlist.selected, [0, 1]);
        press(&mut rig, Modifiers::SHIFT, Key::Q);
        assert_eq!(starts(&rig), [22, 50], "Shift+Q is no longer quantize's");
        for (binding, modifiers, key) in [("Q", Modifiers::NONE, Key::Q), ("Alt+Right", Modifiers::ALT, Key::ArrowRight), ("F6", Modifiers::NONE, Key::F6)] {
            rig.run("options.shortcut", json!({"command": QUANTIZE, "shortcut": binding}));
            press(&mut rig, modifiers, key);
            assert_eq!(starts(&rig), [24, 48], "{binding} on the focused grid");
            rig.run("edit.undo", json!({}));
            rig.h.state_mut().playlist.selected = vec![0, 1];
        }
        // Under the pointer too, and the default comes back with a reset.
        rig.h.ctx.memory_mut(|m| m.surrender_focus(egui::Id::unique("playlist.grid")));
        let over = rig.rect("playlist.grid").center();
        rig.send("ui.move", json!({"x": over.x, "y": over.y}));
        rig.send("ui.key", json!({"key": "F6"}));
        assert!(rig.app().playlist.hovered);
        assert_eq!(starts(&rig), [24, 48]);
        rig.run("edit.undo", json!({}));
        rig.run("options.resetShortcuts", json!({}));
        rig.h.state_mut().playlist.selected = vec![0, 1];
        rig.send("ui.key", json!({"key": "Q", "shift": true}));
        assert_eq!(starts(&rig), [24, 48]);
    }

    #[test]
    fn quantize_and_the_grid_commands_take_a_key_from_each_other() {
        use egui::{Key, Modifiers};
        use egui_kittest::kittest::Queryable;
        let mut rig = crate::rig::Rig::with(Session::default(), 1.0 / 60.0);
        for (track, start) in [(0, 22), (1, 50)] {
            rig.run("playlist.addClip", json!({"track": track, "start": start}));
        }
        rig.run("playlist.snap", json!({"snap": "step"}));
        let later = "playlist.cursorLater";
        let moved = rig.h.state_mut().session.execute("options.shortcut", &json!({"command": QUANTIZE, "shortcut": "Alt+Right"})).unwrap();
        assert_eq!(moved["unbound"], json!(["marker.next", later]), "the global Alt+Right too, as before");
        assert_eq!((prefs::shortcut_of(QUANTIZE).as_str(), prefs::shortcut_of(later).as_str()), ("Alt+Right", ""));
        let back = rig.h.state_mut().session.execute("options.shortcut", &json!({"command": later, "shortcut": "Alt+Right"})).unwrap();
        assert_eq!(back["unbound"], json!([QUANTIZE]));
        assert_eq!((prefs::shortcut_of(QUANTIZE).as_str(), prefs::shortcut_of(later).as_str()), ("", "Alt+Right"));
        rig.h.get_by_label_contains("Playlist,").focus();
        rig.frames(3);
        rig.h.state_mut().playlist.selected = vec![0, 1];
        rig.h.key_press_modifiers(Modifiers::ALT, Key::ArrowRight);
        rig.frames(8);
        let starts: Vec<_> = rig.app().session.project.clips.iter().map(|c| c.start).collect();
        assert_eq!(starts, [46, 74], "Alt+Right moves the clips a step, not onto the grid");
    }

    #[test]
    fn quantize_cannot_take_the_keys_that_move_focus_off_the_grid() {
        use egui::{Key, Modifiers};
        use egui_kittest::kittest::Queryable;
        let mut rig = crate::rig::Rig::with(Session::default(), 1.0 / 60.0);
        for (track, start) in [(0, 22), (1, 50)] {
            rig.run("playlist.addClip", json!({"track": track, "start": start}));
        }
        rig.run("playlist.snap", json!({"snap": "step"}));
        rig.run("options.shortcut", json!({"command": QUANTIZE, "shortcut": "Q"}));
        for keys in ["Tab", "Shift+Tab", "Escape"] {
            let refused = rig.h.state_mut().session.execute("options.shortcut", &json!({"command": QUANTIZE, "shortcut": keys}));
            assert!(refused.is_err_and(|e| e.to_string().contains("cannot run a grid command")), "{keys}");
            assert_eq!(prefs::shortcut_of(QUANTIZE), "Q", "{keys} leaves the binding as it was");
        }
        rig.run("options.set", json!({"shortcuts": {(QUANTIZE): "Tab"}}));
        assert_eq!(prefs::shortcut_of(QUANTIZE), "", "the settings API cannot bind Tab either");
        rig.h.get_by_label_contains("Playlist,").focus();
        rig.frames(3);
        rig.h.state_mut().playlist.selected = vec![0, 1];
        let grid = egui::Id::unique("playlist.grid");
        assert!(rig.h.ctx.memory(|m| m.has_focus(grid)));
        rig.h.key_press_modifiers(Modifiers::NONE, Key::Tab);
        rig.frames(8);
        assert!(!rig.h.ctx.memory(|m| m.has_focus(grid)), "Tab still moves focus on");
        let starts: Vec<_> = rig.app().session.project.clips.iter().map(|c| c.start).collect();
        assert_eq!(starts, [22, 50]);
    }

    #[test]
    fn a_cut_before_the_selected_pattern_keeps_delete_on_the_pattern() {
        for (command, params) in [("playlist.sliceClip", json!({"clip": 0, "tick": 192})), ("playlist.insertSilence", json!({"start": 192, "end": 288}))] {
            let mut session = Session::default();
            session.execute("automation.add", &json!({"target": {"type": "tempo"}, "points": [[0, 0.2], [768, 0.8]]})).unwrap();
            session.execute("playlist.addClip", &json!({"automation": 0, "start": 0})).unwrap();
            session.execute("playlist.addClip", &json!({"track": 1, "start": 768})).unwrap();
            let mut rig = crate::rig::Rig::with(session, 1.0 / 60.0);
            let app = rig.h.state_mut();
            app.playlist.selected = vec![1];
            app.clip_command(command, params).unwrap();
            assert_eq!(app.playlist.selected, [2]);
            app.exec("playlist.removeClips", json!({"clips": app.playlist.selected})).unwrap();
            assert_eq!(app.session.project.clips.len(), 2);
            assert!(app.session.project.clips.iter().all(|clip| matches!(clip.source, ClipSource::Automation { .. })));
        }
    }

    #[test]
    fn the_time_menu_inserts_time_whole_or_cut() {
        let mut session = Session::default();
        session.view.browser = false;
        // A sustained four-bar clip, a fill from bar 3 on and one bar selected there.
        session.execute("playlist.addClip", &json!({"track": 0, "start": 0, "len": 1536})).unwrap();
        session.execute("playlist.addClip", &json!({"track": 1, "start": 768, "len": 384})).unwrap();
        session.execute("playlist.selectTime", &json!({"start": 768, "end": 1152})).unwrap();
        let mut rig = crate::rig::Rig::with(session, 1.0 / 60.0);
        let (grid, ruler, ppt) = (rig.rect("playlist.grid"), rig.rect("playlist.ruler"), rig.app().playlist.px_per_tick);
        let on_time = pos2(grid.left() + 900.0 * ppt, ruler.center().y);
        let spans = |rig: &crate::rig::Rig| rig.app().session.project.clips.iter().map(|c| (c.track, c.start, c.len)).collect::<Vec<_>>();
        rig.pick(on_time, "playlist.ruler.menu", "insertTime");
        assert_eq!(spans(&rig), [(0, 0, 1536), (1, 1152, 384)], "the fill a bar later, the sustained clip whole");
        rig.run("edit.undo", json!({}));
        rig.pick(on_time, "playlist.ruler.menu", "insertSilence");
        assert_eq!(spans(&rig), [(0, 0, 768), (1, 1152, 384), (0, 1152, 768)], "the sustained clip in two");
        rig.run("edit.undo", json!({}));
        rig.pick(on_time, "playlist.ruler.menu", "addMarkers");
        let marks = rig.app().session.project.markers.iter().map(|m| m.tick).collect::<Vec<_>>();
        assert_eq!(marks, [768, 1152], "a marker at each end of the selection");
    }

    #[test]
    fn ctrl_enter_selects_the_time_of_the_selected_clips_else_the_time_in_sight() {
        let mut session = Session::default();
        session.view.browser = false;
        session.execute("playlist.addClip", &json!({"track": 0, "start": 96, "len": 192})).unwrap();
        session.execute("playlist.addClip", &json!({"track": 2, "start": 240, "len": 96})).unwrap();
        let mut rig = crate::rig::Rig::with(session, 1.0 / 60.0);
        let state = |rig: &crate::rig::Rig| {
            let app = rig.app();
            (app.session.view.arrange.time, app.session.loop_range, app.playlist.selected.clone(), app.playlist.px_per_tick, app.session.history().0.len())
        };
        rig.h.state_mut().playlist.selected = vec![0, 1];
        rig.send("ui.move", json!({"id": "playlist.grid"}));
        let (.., zoom, undo) = state(&rig);
        rig.send("ui.key", json!({"key": "Enter", "ctrl": true}));
        assert_eq!(state(&rig), (Some((96, 336)), None, vec![0, 1], zoom, undo), "the clips' span; the clips, zoom and loop stay");
        rig.run("playlist.loopSelection", json!({}));
        assert_eq!(rig.app().session.loop_range, Some((96, 336)));

        // With no clips selected, the time in sight.
        let (width, undo) = (rig.rect("playlist.grid").width(), state(&rig).4);
        let view = &mut rig.h.state_mut().playlist;
        (view.selected, view.scroll, view.px_per_tick) = (Vec::new(), 384.0, width / 768.0);
        rig.send("ui.key", json!({"key": "Enter", "ctrl": true}));
        assert_eq!(state(&rig), (Some((384, 1152)), Some((96, 336)), vec![], width / 768.0, undo), "no undo step");
    }

    #[test]
    fn the_playlist_snaps_to_its_own_grid_or_follows_the_toolbar() {
        use loopcraft_engine::views::Snap;
        let mut session = Session::default();
        session.view.browser = false;
        // The piano roll on a grid of its own leaves the playlist on the toolbar's bars.
        (session.view.snap, session.view.piano.snap) = (Snap::Bar, Some(Snap::Step));
        let mut h = egui_kittest::Harness::builder().with_size(vec2(1400.0, 860.0)).build_eframe(|_| LoopcraftApp::new(session));
        h.run_steps(3);
        type H<'a> = egui_kittest::Harness<'a, LoopcraftApp>;
        let rect = |h: &H<'_>, id: &str| h.state().last_widgets.iter().rev().find(|w| w.0 == id).unwrap_or_else(|| panic!("no '{id}'")).1;
        let press = |h: &mut H<'_>, at: Pos2| {
            h.event(egui::Event::PointerMoved(at));
            for pressed in [true, false] {
                h.event(egui::Event::PointerButton { pos: at, button: PointerButton::Primary, pressed, modifiers: egui::Modifiers::NONE });
            }
            h.run_steps(3);
        };
        let click = |h: &mut H<'_>, id: &str| press(h, rect(h, id).center());
        // Draws a clip at `tick` on the first track: where it starts.
        let draw_at = |h: &mut H<'_>, tick: f32| {
            let (grid, view) = (rect(h, "playlist.grid"), &h.state().playlist);
            let at = pos2(grid.left() + (tick - view.scroll) * view.px_per_tick + 1.0, grid.top() + 10.0);
            press(h, at);
            h.state().session.project.clips.last().map(|c| c.start)
        };
        assert_eq!(draw_at(&mut h, 411.0), Some(384));
        // A grid of its own, then back on the toolbar's, which it follows as that changes.
        click(&mut h, "playlist.snap");
        click(&mut h, "playlist.snap.3");
        assert_eq!(h.state().session.view.arrange.snap, Some(Snap::Beat));
        assert_eq!(draw_at(&mut h, 1700.0), Some(1632));
        click(&mut h, "playlist.snap");
        click(&mut h, "playlist.snap.0");
        h.state_mut().session.view.snap = Snap::Step;
        h.run_steps(2);
        assert_eq!((h.state().session.view.arrange.snap, draw_at(&mut h, 2340.0)), (None, Some(2328)));
        // Line follows the zoom: beats as the playlist starts out, bars zoomed out, half steps zoomed in.
        h.state_mut().session.view.snap = Snap::Auto;
        for (ppt, tick, start) in [(0.165, 3000.0, 2976), (0.05, 4000.0, 3840), (1.0, 5010.0, 5004)] {
            let view = &mut h.state_mut().playlist;
            (view.px_per_tick, view.scroll) = (ppt, tick - 200.0);
            h.run_steps(2);
            assert_eq!(draw_at(&mut h, tick), Some(start), "at {ppt} points a tick");
        }
    }

    #[test]
    fn fine_snap_subdivisions_work_through_the_playlist_picker_and_toolbar() {
        use loopcraft_engine::views::Snap;
        let mut session = Session::default();
        session.view.browser = false;
        let mut h = egui_kittest::Harness::builder().with_size(vec2(1400.0, 860.0)).build_eframe(|_| LoopcraftApp::new(session));
        h.run_steps(3);
        type H<'a> = egui_kittest::Harness<'a, LoopcraftApp>;
        let rect = |h: &H<'_>, id: &str| h.state().last_widgets.iter().rev().find(|w| w.0 == id).unwrap_or_else(|| panic!("no '{id}'")).1;
        let press = |h: &mut H<'_>, at: Pos2| {
            h.event(egui::Event::PointerMoved(at));
            for pressed in [true, false] {
                h.event(egui::Event::PointerButton { pos: at, button: PointerButton::Primary, pressed, modifiers: egui::Modifiers::NONE });
            }
            h.run_steps(3);
        };
        let click = |h: &mut H<'_>, id: &str| press(h, rect(h, id).center());
        let draw_at = |h: &mut H<'_>, tick: f32| {
            let (grid, view) = (rect(h, "playlist.grid"), &h.state().playlist);
            let at = pos2(grid.left() + (tick - view.scroll) * view.px_per_tick + 1.0, grid.top() + 10.0);
            press(h, at);
            h.state().session.project.clips.last().map(|c| c.start)
        };
        // In 4/4 (step=24, beat=96): 1/2 step is 12 ticks, 1/3 beat is 32 ticks.
        click(&mut h, "playlist.snap");
        click(&mut h, "playlist.snap.10");
        assert_eq!(h.state().session.view.arrange.snap, Some(Snap::HalfStep));
        assert_eq!(draw_at(&mut h, 400.0), Some(396));
        click(&mut h, "playlist.snap");
        click(&mut h, "playlist.snap.13");
        assert_eq!(h.state().session.view.arrange.snap, Some(Snap::ThirdBeat));
        assert_eq!(draw_at(&mut h, 804.0), Some(800));
        // In 6/8 (beat=48): 1/3 beat is 16 ticks, so 1172 floors to 1168 (vs 1152 for 1/3 of 96).
        let proj = std::sync::Arc::make_mut(&mut h.state_mut().session.project);
        (proj.beats_per_bar, proj.beat_unit) = (6, 8);
        h.run_steps(2);
        assert_eq!(draw_at(&mut h, 1172.0), Some(1168));
        // Toolbar snap cycles through all 13 choices back to Line (Snap::Auto).
        assert_eq!(h.state().session.view.snap, Snap::Auto);
        let mut seen = Vec::new();
        for _ in 0..13 {
            click(&mut h, "snap");
            seen.push(h.state().session.view.snap);
        }
        assert_eq!(seen.len(), 13);
        assert_eq!(seen.last(), Some(&Snap::Auto));
        assert!(seen.contains(&Snap::SixthStep) && seen.contains(&Snap::HalfStep) && seen.contains(&Snap::ThirdBeat));
    }

    #[test]
    fn playlist_snap_remains_accessible_after_narrowing_the_tiled_window() {
        use crate::rig::Rig;
        use loopcraft_engine::views::Snap;
        let mut rig = Rig::with(Session::default(), 0.1);
        rig.click("playlist.snap");
        rig.click("playlist.snap.2");
        assert_eq!(rig.app().session.view.arrange.snap, Some(Snap::Step));
        rig.key("F7");
        rig.click("panel.playlist.tab");
        rig.h.set_size(vec2(1258.0, 768.0));
        rig.frames(3);
        let playlist = rig.rect("panel.playlist.tab");
        let piano = rig.rect("panel.pianoRoll.tab");
        assert!(playlist.right() <= piano.left() && piano.right() <= rig.rect("panel.playlist.float").left());
        assert!(rig.rect("playlist.snap").top() >= playlist.bottom());
        rig.click("playlist.snap");
        rig.click("playlist.snap.3");
        assert_eq!(rig.app().session.view.arrange.snap, Some(Snap::Beat));
        rig.click("panel.pianoRoll.tab");
        assert!(rig.has("piano.snap"));
        rig.click("panel.playlist.tab");
        rig.h.set_size(vec2(1024.0, 768.0));
        rig.frames(3);
        rig.click("playlist.snap");
        rig.click("playlist.snap.0");
        assert_eq!(rig.app().session.view.arrange.snap, None);
    }

    #[test]
    fn the_knife_cuts_the_clips_of_every_lane_it_crosses_in_one_undo_step() {
        use crate::rig::Rig;
        use loopcraft_engine::views::Snap;
        let mut session = Session::default();
        (session.view.browser, session.view.snap, session.view.arrange.tool) = (false, Snap::Beat, Tool::Slice);
        for track in 0..4 {
            session.execute("playlist.addClip", &json!({"track": track, "start": 0, "len": 384})).unwrap();
        }
        session.execute("playlist.setClip", &json!({"clip": 1, "offset": 48})).unwrap();
        let mut rig = Rig::with(session, 1.0 / 60.0);
        // The first clip is grouped with the fourth, which the stroke does not cross.
        rig.run("options.groups", json!({"on": true}));
        rig.run("playlist.group", json!({"clips": [0, 3]}));
        let clips = |rig: &Rig| rig.app().session.project.clips.iter().map(|c| (c.track, c.start, c.len, c.offset)).collect::<Vec<_>>();
        let before = clips(&rig);
        // Down through the first three lanes, let go just past the half-bar line: the fourth is left alone.
        let (first, third) = (rig.rect("playlist.clip0"), rig.rect("playlist.clip2"));
        let x = first.left() + 200.0 * rig.app().playlist.px_per_tick;
        let (from, to) = (pos2(x, first.center().y), pos2(x, third.center().y));
        let cut = [(0, 0, 192, 0), (1, 0, 192, 48), (2, 0, 192, 0), (3, 0, 384, 0), (0, 192, 192, 192), (1, 192, 192, 240), (2, 192, 192, 192)];
        let undone = |rig: &mut Rig| {
            assert_eq!(clips(rig), cut, "{}", rig.app().status);
            assert_eq!(rig.app().session.history().0.last(), Some(&"Split at playhead"));
            rig.run("edit.undo", json!({}));
            assert_eq!(clips(rig), before, "one undo joins them all again");
        };
        rig.drag(from, to);
        undone(&mut rig);
        // The whole stroke in one frame.
        let button = |pos, pressed| egui::Event::PointerButton { pos, button: PointerButton::Primary, pressed, modifiers: egui::Modifiers::NONE };
        let stroke = vec![egui::Event::PointerMoved(from), button(from, true), egui::Event::PointerMoved(to), button(to, false)];
        let mut events = rig.h.state_mut().pace_input(stroke);
        loop {
            rig.h.input_mut().events.extend(events);
            rig.h.step();
            if !rig.app().input_waits() {
                break;
            }
            events = rig.h.state_mut().pace_input(Vec::new());
        }
        rig.frames(3);
        undone(&mut rig);
        // A stroke that crosses no clip at its line changes nothing.
        let history = rig.app().session.history();
        let empty = x + 600.0 * rig.app().playlist.px_per_tick;
        rig.drag(pos2(empty, from.y), pos2(empty, to.y));
        assert_eq!((clips(&rig), rig.app().session.history()), (before.clone(), history.clone()));
        // Escape calls a stroke off: it shows no more, and letting go of it cuts nothing.
        for event in [egui::Event::PointerMoved(from), button(from, true), egui::Event::PointerMoved(to)] {
            rig.h.input_mut().events.push(event);
            rig.h.step();
        }
        assert_eq!(rig.app().playlist.knife.stroke(), Some((from, to)));
        rig.key("Escape");
        assert_eq!(rig.app().playlist.knife.stroke(), None);
        rig.h.input_mut().events.push(button(to, false));
        rig.frames(3);
        assert_eq!((clips(&rig), rig.app().session.history()), (before, history));
    }

    /// Ctrl+Alt slides a trimmed automation clip's curve under it, no further than the curve goes;
    /// another clip of the same curve keeps its own offset.
    #[test]
    fn a_trimmed_automation_clip_slips_its_curve_within_the_curve() {
        use crate::rig::Rig;
        let mut session = Session::default();
        session.view.browser = false;
        // A four-beat curve, trimmed to two beats, and placed again later.
        let curve = json!({"target": {"type": "insert-volume", "insert": 1}, "place": true, "points": [[0, 0.0], [384, 1.0]]});
        session.execute("automation.add", &curve).unwrap();
        session.execute("playlist.setClip", &json!({"clip": 0, "len": 192})).unwrap();
        let track = session.project.clips[0].track;
        session.execute("playlist.addClip", &json!({"automation": 0, "track": track, "start": 768, "len": 192})).unwrap();
        let mut rig = Rig::with(session, 0.1);
        let clip = rig.rect("playlist.clip0");
        let beat = rig.app().playlist.px_per_tick * 96.0;
        let slip = |rig: &mut Rig, by: f32| {
            let from = clip.center();
            rig.send("ui.drag", json!({"from": [from.x, from.y], "to": [from.x + by, from.y], "ctrl": true, "alt": true}));
            rig.app().session.project.clips.iter().map(|c| (c.start, c.len, c.offset)).collect::<Vec<_>>()
        };
        // Left by a beat: the clip stays put and plays beats two and three.
        let clips = slip(&mut rig, -beat);
        assert!((clips[0].0, clips[0].1) == (0, 192) && clips[0].2.abs_diff(96) <= 1 && clips[1] == (768, 192, 0), "{clips:?}");
        // No further than the curve's end, nor before its start.
        assert_eq!(slip(&mut rig, -4.0 * beat)[0], (0, 192, 192));
        assert_eq!(slip(&mut rig, 4.0 * beat), [(0, 192, 0), (768, 192, 0)]);
    }

    /// An eight-bar tune placed twice, the second time trimmed by two bars on the left: a double-click
    /// on its third bar opens the piano roll at the tune's fifth bar, or at its first with the
    /// preference off. Neither clip changes and nothing is added to undo.
    #[test]
    fn a_double_clicked_pattern_clip_opens_the_piano_roll_at_the_bar_clicked() {
        use crate::rig::Rig;
        crate::rig::scratch_data();
        let mut session = Session::default();
        session.view.browser = false;
        let bar = session.project.bar_ticks();
        for i in 0..8 {
            session.execute("note.add", &json!({"pattern": 0, "start": i * bar, "len": bar / 2, "key": 60 + i})).unwrap();
        }
        assert_eq!(session.project.pattern_len(0), 8 * bar);
        session.execute("playlist.addClip", &json!({"pattern": 0, "track": 0, "start": 0, "len": 8 * bar})).unwrap();
        session.execute("playlist.addClip", &json!({"pattern": 0, "track": 1, "start": 0, "len": 6 * bar})).unwrap();
        session.execute("playlist.setClip", &json!({"clip": 1, "offset": 2 * bar})).unwrap();
        let mut rig = Rig::with(session, 0.1);
        let (clips, undo) = (rig.app().session.project.clips.clone(), rig.app().session.history().0.len());
        let open = |rig: &mut Rig, at_click: bool| {
            rig.run("options.set", json!({"piano_roll_at_click": at_click}));
            let (clip, bar_px) = (rig.rect("playlist.clip1"), rig.app().playlist.px_per_tick * bar as f32);
            rig.click_at(pos2(clip.left() + 2.5 * bar_px, clip.center().y), json!({"double": true}));
            assert!(rig.app().session.view.piano_roll, "{}", rig.app().status);
            rig.app().piano.scroll
        };
        assert_eq!(open(&mut rig, true), (4 * bar) as f32, "the fifth bar of the tune");
        // A row of the picker opens the piano roll where it already is.
        rig.click("panel.pianoRoll.close");
        rig.double_click("playlist.pattern0");
        assert_eq!(rig.app().piano.scroll, (4 * bar) as f32);
        rig.click("panel.pianoRoll.close");
        assert_eq!(open(&mut rig, false), 0.0, "the first bar");
        let app = rig.app();
        assert_eq!((&app.session.project.clips, app.session.history().0.len()), (&clips, undo));
    }

    /// Opened while the pattern plays near its start, the clicked bar stays in view as it goes on.
    #[test]
    fn the_clicked_bar_stays_in_view_while_the_pattern_plays() {
        use crate::rig::Rig;
        let mut rig = Rig::with(Session::default(), 0.1);
        let bar = rig.app().session.project.bar_ticks();
        rig.run("note.add", json!({"start": 7 * bar, "len": bar / 2, "key": 64}));
        rig.run("playlist.addClip", json!({"pattern": 0, "track": 0, "start": 0, "len": 6 * bar}));
        rig.run("playlist.setClip", json!({"clip": 0, "offset": 2 * bar}));
        rig.run("options.set", json!({"piano_roll_at_click": true, "always_piano_roll": true}));
        let app = rig.h.state_mut();
        (app.session.song_mode, app.session.record.auto_scroll) = (false, true);
        app.exec("transport.play", json!({}));
        let (clip, bar_px) = (rig.rect("playlist.clip0"), rig.app().playlist.px_per_tick * bar as f32);
        rig.click_at(pos2(clip.left() + 2.5 * bar_px, clip.center().y), json!({"double": true}));
        for _ in 0..10 {
            rig.h.state_mut().session.with_renderer(|r| (0..4).for_each(|_| r.render(&mut vec![0.0; 1024])));
            rig.frames(1);
        }
        let app = rig.app();
        assert!(app.transport.playing && app.transport.tick > 0.0, "{}", app.transport.tick);
        assert_eq!(app.piano.scroll, (4 * bar) as f32, "the fifth bar of the pattern");
        // Stopped and played again with the editor closed, it follows the new playhead once reopened.
        rig.click("panel.pianoRoll.close");
        rig.run("transport.stop", json!({}));
        rig.frames(1);
        rig.run("transport.play", json!({}));
        rig.frames(1);
        rig.double_click("playlist.pattern0");
        rig.frames(2);
        assert!(rig.app().session.view.piano_roll && rig.app().piano.scroll < bar as f32, "{}", rig.app().piano.scroll);
    }

    #[test]
    fn clicked_bar_at_extreme_clip_offset_stays_within_the_ruler() {
        use crate::rig::Rig;
        use loopcraft_project::MAX_TICK;

        let mut rig = Rig::with(Session::default(), 0.1);
        rig.run("note.add", json!({"start": 0, "len": 96, "key": 64}));
        rig.run("playlist.addClip", json!({"pattern": 0, "track": 0, "start": 0, "len": MAX_TICK}));
        rig.run("playlist.setClip", json!({"clip": 0, "offset": MAX_TICK}));
        rig.run("options.set", json!({"piano_roll_at_click": true, "always_piano_roll": true}));
        rig.h.state_mut().playlist.scroll = (MAX_TICK - 2048) as f32;
        rig.frames(2);
        rig.double_click("playlist.clip0");
        assert!(rig.has("piano.grid"));
        let bar = rig.app().session.project.bar_ticks();
        assert_eq!(rig.app().piano.scroll, (MAX_TICK / bar * bar) as f32);
    }

    #[test]
    fn step_drawing_crosses_the_grid_lines_either_way() {
        // The playlist's grid, by its signature sections, and the editor's even one cross alike.
        let bars = Project::default().bars();
        let playlist = |at: u32| bars.grid_lines(at, |_: &Section| 96);
        let lines = |from: f32, to: f32| autocurve::crossings((from, 0.0), (to, 1.0), playlist).into_iter().map(|(line, _)| line).collect::<Vec<_>>();
        assert_eq!(lines(10.0, 300.0), [96, 192, 288]);
        assert_eq!(lines(300.0, 10.0), [288, 192, 96]);
        assert_eq!(autocurve::crossings((10.0, 0.0), (300.0, 1.0), autocurve::every(96)), autocurve::crossings((10.0, 0.0), (300.0, 1.0), playlist));
        // The line it starts on is behind it; the one it stops on is crossed. Each at the height
        // of the straight way between.
        assert_eq!(autocurve::crossings((96.0, 0.0), (192.0, 1.0), playlist), [(192, 1.0)]);
        assert_eq!(autocurve::crossings((0.0, 0.0), (200.0, 1.0), playlist), [(96, 0.48), (192, 0.96)]);
        assert!(lines(150.0, 150.0).is_empty());
        // However many lines one move crosses, every one, up to what a curve holds.
        assert_eq!(autocurve::crossings((0.0, 0.0), (2000.0, 1.0), autocurve::every(1)).len(), 2000);
        assert_eq!(autocurve::crossings((0.0, 0.0), (1e6, 1.0), autocurve::every(1)).len(), loopcraft_project::MAX_POINTS);
    }

    /// Each line of a step drawing holds or not as Shift was when it was crossed, and the stroke
    /// counts its points as it goes: a line that would overfill the curve is not written.
    #[test]
    fn a_step_stroke_holds_line_by_line_and_keeps_to_the_room_it_has() {
        let all = |_: u32, _: u32| usize::MAX;
        let mut stroke = StepStroke::default();
        assert!(stroke.add(96, 0.25, true, all) && stroke.add(192, 0.5, true, all) && stroke.add(288, 0.75, false, all));
        // The first line has nothing before it to hold.
        assert_eq!(stroke.points(), [[96.0, 0.25], [192.0, 0.25], [192.0, 0.5], [288.0, 0.75]]);
        // A new first line gives the held one that was first a level to hold from; a line written
        // again takes the new level and Shift.
        assert!(stroke.add(0, 0.125, false, all) && stroke.add(288, 0.875, true, all));
        assert_eq!(stroke.points(), [[0.0, 0.125], [96.0, 0.125], [96.0, 0.25], [192.0, 0.25], [192.0, 0.5], [288.0, 0.5], [288.0, 0.875]]);
        assert_eq!(stroke.len, 7);
        // The room asked for is the stretch the stroke would span; a line that does not fit is left out.
        let spans = std::cell::Cell::new((0, 0));
        assert!(!stroke.add(384, 1.0, true, |a, b| {
            spans.set((a, b));
            8
        }));
        assert_eq!((spans.get(), stroke.len, stroke.points().len()), ((0, 384), 7, 7));
        assert!(stroke.add(384, 1.0, false, |_, _| 8));
        assert_eq!(stroke.points().len(), 8);
        // What a curve keeps outside a stretch leaves the rest of what it holds for a stroke there.
        let curve = [0, 100, 150, 200].map(|tick| loopcraft_project::AutoPoint::at(tick, 0.5));
        assert_eq!(autocurve::room(&curve, 150, 50), loopcraft_project::MAX_POINTS - 2);
    }

    /// With step drawing on, the pencil dragged up through a trimmed automation clip writes a point
    /// on each beat it crosses, where the curve has it; Shift makes them holds. Each stroke is one
    /// undo step, and survives a save.
    #[test]
    fn step_drawing_writes_a_point_on_each_crossed_grid_line() {
        use crate::rig::Rig;
        use egui::accesskit::{Role, Toggled};
        use egui_kittest::kittest::{NodeT, Queryable};
        use loopcraft_engine::views::Snap;
        let dir = crate::rig::sandbox("playlist-step-draw");
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("steps.loopproj");
        let mut session = Session::default();
        session.view.browser = false;
        session.view.arrange.snap = Some(Snap::Beat);
        // A flat two-bar curve, and the same curve again later with its first beat trimmed off.
        let curve = json!({"target": {"type": "insert-volume", "insert": 1}, "place": true, "points": [[0, 0.0], [768, 0.0]]});
        session.execute("automation.add", &curve).unwrap();
        let track = session.project.clips[0].track;
        session.execute("playlist.addClip", &json!({"automation": 0, "track": track, "start": 1632, "len": 672})).unwrap();
        session.execute("playlist.setClip", &json!({"clip": 1, "offset": 96})).unwrap();
        let mut rig = Rig::with(session, 0.1);
        let clips = |rig: &Rig| rig.app().session.project.clips.iter().map(|c| (c.start, c.len, c.offset)).collect::<Vec<_>>();
        let points = |rig: &Rig| rig.app().session.project.automation[0].points.iter().map(|p| (p.tick, p.value)).collect::<Vec<_>>();
        let (placed, flat) = (clips(&rig), points(&rig));
        assert_eq!(placed[1], (1632, 672, 96));
        let toggled = |rig: &Rig| rig.h.get_by_role_and_label(Role::Button, "Step drawing").accesskit_node().toggled();
        assert_eq!(toggled(&rig), Some(Toggled::False));
        rig.click("playlist.stepDraw");
        assert!(rig.app().session.view.arrange.step_draw);
        assert_eq!(toggled(&rig), Some(Toggled::True));
        // From half a beat in, at the foot, up to three and a half beats in, near the top.
        let (clip, beat) = (rig.rect("playlist.clip1"), rig.app().playlist.px_per_tick * 96.0);
        let stroke = |rig: &mut Rig, shift: bool| {
            let (from, to) = ((clip.left() + 0.6 * beat, clip.bottom() - 5.0), (clip.left() + 3.6 * beat, clip.top() + CLIP_TITLE + 5.0));
            rig.send("ui.drag", json!({"from": [from.0, from.1], "to": [to.0, to.1], "shift": shift}));
            points(rig)
        };
        // Song beats 1728, 1824 and 1920 are the curve's 192, 288 and 384, rising.
        let drawn = stroke(&mut rig, false);
        assert_eq!(drawn.iter().map(|p| p.0).collect::<Vec<_>>(), [0, 192, 288, 384, 768], "{drawn:?}");
        assert!(0.0 < drawn[1].1 && drawn[1].1 < drawn[2].1 && drawn[2].1 < drawn[3].1, "{drawn:?}");
        assert_eq!(clips(&rig), placed, "the clips stay where they were");
        rig.run("edit.undo", json!({}));
        assert_eq!(points(&rig), flat);
        // The last move arriving with the release, in one frame, still writes the lines it crossed.
        let (from, to) = (pos2(clip.left() + 0.6 * beat, clip.bottom() - 5.0), pos2(clip.left() + 3.6 * beat, clip.top() + CLIP_TITLE + 5.0));
        let button = |pos: Pos2, pressed: bool| egui::Event::PointerButton { pos, button: PointerButton::Primary, pressed, modifiers: Modifiers::NONE };
        rig.h.event(egui::Event::PointerMoved(from));
        rig.h.event(button(from, true));
        rig.frames(2);
        // (Straight up: far enough to be a drag, across no beat.)
        rig.h.event(egui::Event::PointerMoved(from - vec2(0.0, 10.0)));
        rig.frames(2);
        assert_eq!(points(&rig), flat, "no beat crossed yet");
        rig.h.event(egui::Event::PointerMoved(to));
        rig.h.event(button(to, false));
        rig.frames(3);
        assert_eq!(points(&rig).iter().map(|p| p.0).collect::<Vec<_>>(), [0, 192, 288, 384, 768]);
        rig.run("edit.undo", json!({}));
        assert_eq!(points(&rig), flat);
        // Shift is read as each line is crossed: pressed after the first, and let go before the
        // last, it holds only the lines crossed while it was down. One undo takes the whole stroke.
        let shift = |rig: &mut Rig, on: bool| rig.h.event(egui::Event::ModifiersChanged(if on { Modifiers::SHIFT } else { Modifiers::NONE }));
        for (first, last) in [(false, true), (true, false)] {
            rig.h.event(egui::Event::PointerMoved(from));
            rig.h.event(button(from, true));
            rig.frames(2);
            rig.h.event(egui::Event::PointerMoved(from - vec2(0.0, 10.0)));
            rig.frames(2);
            for (beats, on) in [(1.0, first), (2.0, true), (3.0, last)] {
                shift(&mut rig, on);
                rig.h.event(egui::Event::PointerMoved(from + (to - from) * (beats / 3.0)));
                rig.frames(2);
            }
            rig.h.event(button(to, false));
            shift(&mut rig, false);
            rig.frames(3);
            let ticks: Vec<u32> = points(&rig).iter().map(|p| p.0).collect();
            let held = if last { vec![0, 192, 288, 288, 384, 384, 768] } else { vec![0, 192, 288, 288, 384, 768] };
            assert_eq!(ticks, held, "Shift at the first line {first}, at the last {last}");
            rig.run("edit.undo", json!({}));
            assert_eq!(points(&rig), flat);
        }
        // Move the last point left without shortening the placement, then cross
        // three more beats in separate frames. The first resize must not stop the stroke.
        rig.run("automation.point", json!({"automation": 0, "index": 1, "tick": 384, "value": 0.0, "slide": false}));
        let full = rig.rect("playlist.clip0");
        let start = pos2(full.left() + 4.5 * beat, full.bottom() - 5.0);
        rig.drag(start, start + vec2(3.0 * beat, -10.0));
        assert_eq!(points(&rig).iter().map(|p| p.0).collect::<Vec<_>>(), [0, 384, 480, 576, 672]);
        rig.run("edit.undo", json!({}));
        assert_eq!(clips(&rig), placed);
        rig.run("edit.undo", json!({}));
        assert_eq!(points(&rig), flat);
        // With Shift each level holds until the next point, and jumps there.
        let held = stroke(&mut rig, true);
        assert_eq!(held.iter().map(|p| p.0).collect::<Vec<_>>(), [0, 192, 288, 288, 384, 384, 768], "{held:?}");
        assert!(held[1].1 == held[2].1 && held[3].1 == held[4].1 && held[2].1 < held[3].1 && held[4].1 < held[5].1, "{held:?}");
        let level = |rig: &Rig, tick: f64| rig.app().session.project.automation[0].value_at(tick, 120.0);
        assert_eq!((level(&rig, 240.0), level(&rig, 336.0)), (Some(held[1].1), Some(held[3].1)));
        assert_eq!(clips(&rig), placed);
        rig.run("edit.undo", json!({}));
        assert_eq!(points(&rig), flat);
        rig.run("edit.redo", json!({}));
        assert_eq!(points(&rig), held);
        rig.run("file.save", json!({"path": path}));
        rig.run("edit.undo", json!({}));
        rig.run("file.open", json!({"path": path}));
        assert_eq!(points(&rig), held);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn releasing_a_clamped_stretch_at_its_start_leaves_no_edit() {
        let mut rig = crate::rig::Rig::with(Session::default(), 0.1);
        let channel = rig.run("channel.add", json!({"kind": "sampler"}))["channel"].clone();
        rig.run("playlist.addClip", json!({"audio": channel, "start": 384, "len": 768}));
        rig.run("playlist.clipProps", json!({"clip": 0, "transpose": 24}));
        let original = rig.app().session.project.clone();
        let history = rig.app().session.history();
        let edge = rig.rect("playlist.clip0").right_bottom() - vec2(2.0, 8.0);
        let button = |pressed| egui::Event::PointerButton { pos: edge, button: PointerButton::Primary, pressed, modifiers: Modifiers::SHIFT };
        rig.h.event(egui::Event::ModifiersChanged(Modifiers::SHIFT));
        rig.h.event(egui::Event::PointerMoved(edge));
        rig.h.event(button(true));
        rig.frames(2);
        rig.h.event(egui::Event::PointerMoved(edge - vec2(96.0, 0.0)));
        rig.frames(2);
        let clip = &rig.app().session.project.clips[0];
        assert_eq!((clip.len, clip.audio.stretch), (768, 0.25));
        rig.h.input_mut().events.extend([egui::Event::PointerMoved(edge), button(false)]);
        rig.frames(3);
        assert_eq!(rig.app().session.project, original);
        assert_eq!(rig.app().session.history(), history);
    }

    #[test]
    fn str_mode_command_and_left_edge_release_frame_clamp() {
        let mut rig = crate::rig::Rig::with(Session::default(), 0.1);
        let channel = rig.run("channel.add", json!({"kind": "sampler"}))["channel"].clone();
        rig.run("playlist.addClip", json!({"audio": channel, "start": 240, "len": 384}));
        rig.run("playlist.setClip", json!({"clip": 0, "offset": 48}));
        rig.run("playlist.clipProps", json!({"clip": 0, "fade_in": 48}));
        // STR mode is set through the registered engine command and reported by inspect.
        rig.run("playlist.stretchMode", json!({"open": true}));
        assert_eq!(rig.app().session.inspect()["view"]["arrange"]["stretch_mode"], json!(true));
        // Bar snap (384) is larger than the 240 ticks of space available before the clip.
        rig.run("playlist.snap", json!({"snap": "bar"}));
        let edge = rig.rect("playlist.clip0").left_bottom() + vec2(2.0, -8.0);
        let grid_left = rig.rect("playlist.grid").left();
        let at_zero = pos2(grid_left, edge.y);
        let button = |pos, pressed| egui::Event::PointerButton { pos, button: PointerButton::Primary, pressed, modifiers: Modifiers::NONE };
        rig.h.event(egui::Event::PointerMoved(edge));
        rig.h.event(button(edge, true));
        rig.frames(2);
        // Drag slightly right so the clip stays above tick 0 before release, then deliver the final move to tick 0 with release.
        rig.h.event(egui::Event::PointerMoved(edge + vec2(10.0, 0.0)));
        rig.frames(2);
        assert!(matches!(rig.app().playlist.drag, Some(Drag::Stretch { left: true, .. })), "drag should start as left stretch");
        assert!(rig.app().session.project.clips[0].start > 0, "clip must stay above tick 0 before the release-frame move");
        rig.h.input_mut().events.extend([egui::Event::PointerMoved(at_zero), button(at_zero, false)]);
        rig.frames(3);
        let clip = &rig.app().session.project.clips[0];
        assert_eq!((clip.start, clip.end(), clip.len, clip.offset, clip.audio.fade_in), (0, 624, 624, 78, 78));
        // Dragging inward on a clip shorter than the Bar snap cell never lengthens it and keeps its right edge fixed.
        rig.run("playlist.addClip", json!({"audio": channel, "start": 672, "len": 96}));
        // Zoom in enough so the 1-beat clip is wider than 3 * EDGE and exposes its left edge.
        rig.h.state_mut().playlist.px_per_tick = 0.5;
        rig.frames(2);
        let short = rig.rect("playlist.clip1");
        let left_edge = short.left_bottom() + vec2(2.0, -8.0);
        let outward = pos2(grid_left + 384.0 * 0.5, left_edge.y);
        let inward = pos2(short.right(), left_edge.y);
        rig.h.event(egui::Event::PointerMoved(left_edge));
        rig.h.event(button(left_edge, true));
        rig.frames(2);
        // Drag outward to tick 384 (length 384), then back inward to tick 768: restores length 96 with end fixed at 768.
        rig.h.event(egui::Event::PointerMoved(outward));
        rig.frames(2);
        assert_eq!((rig.app().session.project.clips[1].start, rig.app().session.project.clips[1].end()), (384, 768));
        rig.h.event(egui::Event::PointerMoved(inward));
        rig.frames(2);
        rig.h.event(button(inward, false));
        rig.frames(2);
        let short_clip = &rig.app().session.project.clips[1];
        assert_eq!((short_clip.start, short_clip.len, short_clip.end()), (672, 96, 768));
    }

    /// An audio clip's own handles and drags, its keys, and the dialog its menu opens.
    #[test]
    fn an_audio_clip_is_stretched_slipped_faded_and_crossed_over_by_hand() {
        let mut session = Session::default();
        session.view.browser = false;
        // Ten seconds of a tone: 2080 ticks at 130 BPM.
        let tone = (0..80_000).map(|i| (i as f32 * 0.05).sin() * 0.4).collect();
        session.add_sample("take.wav", loopcraft_dsp::AudioBuffer { sample_rate: 8000, channels: vec![tone] });
        let channel = session.execute("channel.add", &json!({"kind": "sampler", "sample": "take.wav"})).unwrap()["channel"].clone();
        session.execute("playlist.addClip", &json!({"audio": channel, "start": 384, "len": 768})).unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        let mut h = egui_kittest::Harness::builder().with_size(vec2(1400.0, 860.0)).build_eframe(|_| LoopcraftApp::new(session).with_control(rx));
        // A control request and the frames its pointer events take; then the clips, and where a control is.
        let mut send = |method: &str, params: Value, id: &str| {
            let (reply, replies) = std::sync::mpsc::channel();
            tx.send(ControlRequest::new(method, params, reply)).unwrap();
            for _ in 0..24 {
                // (A frame's events together: the two clicks of a double-click stay close.)
                let events = h.state_mut().take_synthetic_input();
                h.input_mut().events.extend(events);
                h.step();
            }
            let reply = replies.try_recv().unwrap();
            assert_eq!(reply["ok"], true, "{method}: {reply}");
            let app = h.state();
            let rect = app.last_widgets.iter().rev().find(|(widget, _)| widget == id).map(|(_, rect)| *rect);
            (app.session.project.clips.clone(), rect.unwrap_or(Rect::NOTHING), app.session.view.piano.dialog.is_some())
        };
        let drag = |from: Pos2, by: egui::Vec2, keys: &str| {
            let mut params = json!({"from": [from.x, from.y], "to": [from.x + by.x, from.y + by.y]});
            for key in keys.split_whitespace() {
                params[key] = json!(true);
            }
            params
        };
        let run = |command: &str, params: Value| json!({"command": command, "params": params});
        let beat = View::default().px_per_tick * 96.0;
        let (_, clip, _) = send("ui.widgets", json!({}), "playlist.clip0");

        // Shift on the end stretches: the clip is two beats longer and plays what it played, slower.
        // (Below the handles, which sit in the upper half of the clip.)
        let (end, middle) = (clip.right_bottom() - vec2(2.0, 8.0), clip.center() + vec2(30.0, 8.0));
        let (clips, ..) = send("ui.drag", drag(end, vec2(2.0 * beat, 0.0), "shift"), "");
        assert_eq!((clips[0].start, clips[0].len, clips[0].offset, clips[0].audio.stretch), (384, 960, 0, 1.25));
        // Without Shift the end uncovers more of the sample, as it did.
        let (clips, ..) = send("ui.drag", drag(end + vec2(2.0 * beat, 0.0), vec2(-2.0 * beat, 0.0), ""), "");
        assert_eq!((clips[0].len, clips[0].audio.stretch), (768, 1.25));
        send("engine.execute", run("edit.undo", json!({})), "");
        send("engine.execute", run("edit.undo", json!({})), "");

        // At double speed, half the length needs a quarter-length copy.
        send("engine.execute", run("playlist.clipProps", json!({"clip": 0, "transpose": 12})), "");
        let (clips, ..) = send("ui.drag", drag(end, vec2(-4.0 * beat, 0.0), "shift"), "");
        assert_eq!((clips[0].len, clips[0].audio.stretch), (384, 0.25));
        send("engine.execute", run("edit.undo", json!({})), "");
        send("engine.execute", run("edit.undo", json!({})), "");

        // Ctrl+Alt slides the sample under the clip: left to hear what comes later, and no further than there is.
        let (clips, ..) = send("ui.drag", drag(middle, vec2(-2.0 * beat, 0.0), "ctrl alt"), "");
        assert!((clips[0].start, clips[0].len) == (384, 768) && clips[0].offset.abs_diff(192) <= 1, "{:?}", clips[0]);
        let (clips, ..) = send("ui.drag", drag(middle, vec2(-400.0, 0.0), "ctrl alt"), "");
        assert_eq!(clips[0].offset, 2080 - 768, "the sample ends where the clip does");
        let (clips, _, _) = send("ui.drag", drag(middle, vec2(400.0, 0.0), "ctrl alt"), "playlist.clip0.gain");
        assert_eq!((clips[0].start, clips[0].offset), (384, 0));

        // The gain handle: down is quieter, a double-click is back at 0 dB.
        let (_, gain, _) = send("ui.widgets", json!({}), "playlist.clip0.gain");
        let (clips, lower, _) = send("ui.drag", drag(gain.center(), vec2(0.0, 20.0), ""), "playlist.clip0.gain");
        assert!(clips[0].audio.gain == -5.0 && lower.center().y > gain.center().y, "{}", clips[0].audio.gain);
        let at = lower.center();
        let (clips, _, _) = send("ui.click", json!({"x": at.x, "y": at.y, "double": true}), "playlist.clip0.fadeIn");
        assert_eq!(clips[0].audio.gain, 0.0);

        // A fade handle sets the fade's length; with Alt, up and down bend it.
        let (_, fade, _) = send("ui.widgets", json!({}), "playlist.clip0.fadeIn");
        let (clips, fade, _) = send("ui.drag", drag(fade.center(), vec2(2.0 * beat, 0.0), ""), "playlist.clip0.fadeIn");
        assert!(clips[0].audio.fade_in.abs_diff(192) <= 2 && clips[0].audio.curve_in == FadeCurve::Linear, "{:?}", clips[0].audio);
        let length = clips[0].audio.fade_in;
        for (dy, shape) in [(-12.0, FadeCurve::EqualPower), (12.0, FadeCurve::SCurve), (2.0, FadeCurve::Linear)] {
            let (clips, ..) = send("ui.drag", drag(fade.center(), vec2(0.0, dy), "alt"), "");
            assert_eq!((clips[0].audio.curve_in, clips[0].audio.fade_in), (shape, length), "Alt+drag by {dy}");
        }

        // Ctrl+F crosses the selected clip over into the one that overlaps it; Ctrl+E cuts it at the playhead.
        send("engine.execute", run("playlist.duplicateClip", json!({"clip": 0})), "");
        send("engine.execute", run("playlist.setClip", json!({"clip": 1, "start": 960})), "");
        send("ui.click", json!({"x": middle.x, "y": middle.y}), "");
        let (clips, ..) = send("ui.key", json!({"key": "F", "ctrl": true}), "");
        assert_eq!(
            (clips[0].audio.fade_out, clips[0].audio.curve_out, clips[1].audio.fade_in, clips[1].audio.curve_in),
            (192, FadeCurve::EqualPower, 192, FadeCurve::EqualPower)
        );
        send("engine.execute", run("transport.seek", json!({"tick": 600})), "");
        let (clips, ..) = send("ui.key", json!({"key": "E", "ctrl": true}), "");
        assert_eq!((clips.len(), clips[0].len, clips[2].start, clips[2].offset), (3, 216, 600, 216));

        // The menu's tools that take numbers open the dialog on what the clip has; Apply runs them.
        let (_, menu, _) = send("ui.widgets", json!({}), "playlist.clip1.menu");
        send("ui.click", json!({"x": menu.center().x, "y": menu.center().y}), "");
        let (_, _, open) = send("ui.click", json!({"id": "playlist.menu.pitch"}), "");
        assert!(open, "the pitch and stretch dialog");
        send("ui.click", json!({"id": "piano.dialog.transpose.more"}), "");
        send("ui.click", json!({"id": "piano.dialog.stretch.more"}), "");
        send("ui.click", json!({"id": "piano.dialog.keep_length"}), "");
        let (clips, _, open) = send("ui.click", json!({"id": "piano.dialog.go"}), "");
        assert!(!open && clips[1].audio.transpose == 1.0 && (clips[1].audio.stretch - 1.05).abs() < 1e-6 && clips[1].len == 806, "{:?}", clips[1]);
        assert!(clips[1].audio.keep_length && !clips[0].audio.keep_length, "the switch reaches the clip");
    }
}
