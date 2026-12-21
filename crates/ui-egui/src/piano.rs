//! The piano roll for the selected channel in the selected pattern. The strip along the top picks
//! the tool (draw, paint, delete, mute, select, slice), whether the notes drawn are slide or
//! portamento notes, the channel being edited, the scale to
//! highlight (and to snap to), whether the other channels' notes show through as ghosts (and can
//! be grabbed), the chord or scale run the draw tool stamps, the view and the note tools. With the
//! draw tool, click to add a note, drag to move, drag the right edge to resize; double-click or
//! Alt+click a note for its properties. Right-click deletes a note, or opens the note tools on empty space;
//! drag on the ruler selects a stretch of time for them, and the handle on it where the selection
//! ends stretches the selected notes as a phrase. The lane at the bottom edits velocity,
//! pan or fine pitch. Muted notes are hollow, slide notes carry a ramp, portamento notes a tab
//! in the corner they start at.
//!
//! What is switched on here beyond the tool in hand is `Session::view.piano` (so `inspect` shows
//! it); the tools that take numbers open the dialog in [`crate::pianotools`].

use std::collections::HashSet;

use egui::{Align2, Color32, Key, KeyboardShortcut, Modifiers, PointerButton, Pos2, Rect, Response, Sense, Shape, Stroke, Ui, pos2, vec2};
use loopcraft_engine::pianoroll::{CHORDS, KEY_HEIGHTS, SCALES, STAMP_RUN, in_scale, stamped, stretched};
use loopcraft_engine::views::Snap;
use loopcraft_engine::{Held, gridkeys, prefs};
use loopcraft_project::{MAX_TICK, Note, Project, STEP};
use serde_json::{Value, json};

use crate::pianotools::{self, PROPS, PROPS_MANY};
use crate::theme::{self as t, font, line};
use crate::{LoopcraftApp, control, focus, snap, widgets};

/// The piano roll auditions one note at a time, above the keyboard and rack preview holds.
pub(crate) const PREVIEW_HOLD: u8 = u8::MAX;
const KEYS_W: f32 = 64.0;
const TOOLS_H: f32 = 26.0;
const RULER_H: f32 = 18.0;
const VEL_H: f32 = 64.0;
const EDGE: f32 = 5.0;
const WHITE_KEY: Color32 = Color32::from_rgb(214, 220, 224);
const BLACK_KEY: Color32 = Color32::from_rgb(40, 48, 54);
pub(crate) const NOTE_NAMES: [&str; 12] = ["C", "C#", "D", "D#", "E", "F", "F#", "G", "G#", "A", "A#", "B"];
/// The most notes the paint tool lays down in one frame, however far the pointer jumped.
const PAINT_BURST: usize = 64;
/// How far a press of the View menu's key-height entries goes.
const KEY_ZOOM: f32 = 1.25;
/// The narrowest cell of the Line grid, in points: a step at the usual zoom, half steps once they are this wide.
const LINE_PX: f32 = 20.0;

pub(crate) use crate::widgets::Tool;

/// Each tool with its automation name and hint.
const TOOLS: [(Tool, &str, &str); 6] = [
    (Tool::Draw, "draw", "Draw: click to add a note (or the stamp), drag to move it or its right edge to resize"),
    (Tool::Paint, "paint", "Paint: drag to lay down a run of notes on the snap grid"),
    (Tool::Delete, "delete", "Delete: click or drag over notes to remove them"),
    (Tool::Mute, "mute", "Mute: click a note to silence it or bring it back"),
    (Tool::Select, "select", "Select: drag a box around notes, click one to pick it"),
    (Tool::Slice, "slice", "Slice: click a note to cut it in two, or drag up or down across notes to cut them all"),
];

/// Semitone moves of the selection: shortcut, automation name and menu label.
const TRANSPOSE: [(Modifiers, Key, i32, &str, &str); 4] = [
    (Modifiers::COMMAND, Key::ArrowUp, 12, "octaveUp", "Octave up (Ctrl+Up)"),
    (Modifiers::COMMAND, Key::ArrowDown, -12, "octaveDown", "Octave down (Ctrl+Down)"),
    (Modifiers::SHIFT, Key::ArrowUp, 1, "semitoneUp", "Semitone up (Shift+Up)"),
    (Modifiers::SHIFT, Key::ArrowDown, -1, "semitoneDown", "Semitone down (Shift+Down)"),
];

/// The arrows that rotate the notes with Ctrl+Shift, and the way each goes (in grid steps).
const ROTATE: [(Key, i64); 2] = [(Key::ArrowLeft, -1), (Key::ArrowRight, 1)];

/// What the lane under the grid edits.
#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub(crate) enum Lane {
    #[default]
    Velocity,
    Pan,
    Fine,
    Cutoff,
    Resonance,
    Release,
}

impl Lane {
    const ALL: [Lane; 6] = [Lane::Velocity, Lane::Pan, Lane::Fine, Lane::Cutoff, Lane::Resonance, Lane::Release];

    /// The label and the automation name, which is also the level's name in the note tools.
    fn names(self) -> (&'static str, &'static str) {
        match self {
            Lane::Velocity => ("Velocity", "velocity"),
            Lane::Pan => ("Pan", "pan"),
            Lane::Fine => ("Fine pitch", "fine"),
            Lane::Cutoff => ("Filter cutoff", "cutoff"),
            Lane::Resonance => ("Resonance", "resonance"),
            Lane::Release => ("Release", "release"),
        }
    }

    /// Pan, pitch, the filter and the release rest in the middle of the lane.
    fn bipolar(self) -> bool {
        self != Lane::Velocity
    }

    /// The note's value as a height in the lane, 0..1.
    fn frac(self, n: &Note) -> f32 {
        match self {
            Lane::Velocity => n.vel,
            Lane::Pan => (n.pan + 1.0) / 2.0,
            Lane::Fine => (n.fine + 100.0) / 200.0,
            Lane::Cutoff => (n.cutoff + 1.0) / 2.0,
            Lane::Resonance => (n.resonance + 1.0) / 2.0,
            Lane::Release => (n.release + 1.0) / 2.0,
        }
    }

    /// The value at height `frac`, as the note stores it (fine pitch in whole cents).
    fn level(self, frac: f32) -> f32 {
        match self {
            Lane::Velocity => frac,
            Lane::Fine => (frac * 200.0 - 100.0).round(),
            _ => frac * 2.0 - 1.0,
        }
    }

    /// The command that gives note `index` the value at height `frac`.
    fn set(self, index: usize, frac: f32) -> (&'static str, Value) {
        let (level, field) = (self.level(frac), self.names().1);
        match self {
            Lane::Velocity => ("note.set", json!({"index": index, "vel": level})),
            Lane::Fine => ("note.fine", json!({"indexes": [index], "cents": level})),
            _ => ("note.set", json!({"index": index, field: level})),
        }
    }
}

#[derive(Clone, Copy)]
enum Drag {
    Move {
        index: usize,
        grab: f32,
    },
    /// The notes it resizes are [`View::resizing`].
    Resize {
        index: usize,
        /// Where the press that began the resize landed, in ticks (so a scroll does not move it):
        /// a release on the grid line it snaps to changes nothing.
        press_tick: f32,
        /// The channel and pattern it began in.
        within: (usize, usize),
    },
    /// Rubber-band selection from this corner.
    Select {
        origin: Pos2,
    },
    /// A run of notes from the tick `origin`, laid so far over the steps `lo..=hi` from it.
    Paint {
        origin: u32,
        lo: i64,
        hi: i64,
    },
    /// A cut from the pitch pressed at `origin` to the pointer's, made where the pointer is let go.
    Slice {
        origin: Pos2,
        /// The channel id and pattern in which the press landed.
        within: (u32, usize),
    },
}

/// The primary button pressed on a note's right edge: a resize begins from it once the pointer
/// crosses a grid line (or drags), on the notes as they were when it landed ([`View::resize_list`]).
#[derive(Clone)]
struct EdgePress {
    /// Where the press landed, on the screen and in ticks (so a scroll does not move it).
    at: Pos2,
    tick: f32,
    /// The note it landed on, by index.
    index: usize,
    /// Pressed with Ctrl: a drag from it selects, not resizes, but let go where it was pressed it
    /// is still a click on the note, by the modifiers it is let go with. With Shift too, the box
    /// adds to the selection instead of replacing it.
    ctrl: bool,
    shift: bool,
    /// The channel and pattern it landed in.
    within: (usize, usize),
    /// The selection as the press makes it (with the Shift it was made with), and the notes it
    /// resizes: that selection when the note is in it, the note alone otherwise.
    selected: Vec<usize>,
    group: Vec<usize>,
    /// The channel (by id) and all its notes in the pattern as the press found them: the
    /// [`View::resize_list`] of the resize it begins.
    notes: (u32, Vec<Note>),
}

/// A drag of the stretch handle at the end of the selection, as the press found the notes.
struct Stretch {
    /// The channel (by id) and pattern, and all the channel's notes there: the indexes of `held`
    /// name the same notes only while these are so.
    within: (u32, usize),
    list: Vec<Note>,
    /// The selected notes' indexes, and the notes.
    indexes: Vec<usize>,
    held: Vec<Note>,
    /// Where the press landed, along the ruler: a release on the grid line it snaps to changes nothing.
    at: f32,
}

/// The notes a click asked the properties of: the channel (by id) and pattern it was in, and the
/// notes by place, as they were then.
struct Asked {
    channel: u32,
    pattern: usize,
    notes: Vec<(usize, Note)>,
}

/// What was picked from the note tools, by menu or by key.
enum Pick {
    /// A command to run on the notes the tools act on.
    Run(&'static str, Value),
    /// A command acting on the ruler selection, independently of the picked notes.
    Time(&'static str, Value),
    /// The notes rotated this many ticks round the pattern ([`LoopcraftApp::rotate_notes`]).
    Rotate(i64),
    /// A tool of [`pianotools::TOOLS`] whose dialog to open.
    Dialog(&'static str),
    /// The properties of the notes a click on one asked about, which a later click in the same
    /// frame does not change; of the selection when picked from the menu.
    Props(Option<Asked>),
    ExportMidi,
    SelectAll,
    /// The extra notes of exact stacks, as `note.stacked` finds them.
    Stacked,
    Invert,
}

pub(crate) struct View {
    pub px_per_tick: f32,
    pub scroll: f32,
    /// Source bar requested by a Playlist clip, consumed when the grid first draws.
    pub open_at: Option<u32>,
    /// That bar holds the view against playback follow until the transport stops, open or not.
    pub open_held: bool,
    /// The key in the top row when scrolling freely.
    pub top_key: f32,
    /// Length given to new notes: the last length drawn or resized to, or the grid cell picked since.
    pub note_len: u32,
    /// The snap setting and grid cell the last frame drew on, to tell when either changes.
    grid_len: (Snap, u32),
    drag: Option<Drag>,
    /// A drag deleting the notes it crosses: the delete tool's, or the right button's with any tool.
    sweep: widgets::Sweep,
    /// The notes a resize took hold of, by index, as they were when it began.
    resizing: Vec<(usize, Note)>,
    /// The channel (by id) a resize works in and all its notes in the pattern, as they were when
    /// its press landed: the indexes of [`View::resizing`] name the same notes only while these are so.
    resize_list: (u32, Vec<Note>),
    /// A resize was let go of without a release (Escape, a lost keyboard, notes changed under
    /// it): the rest of that press resizes nothing.
    resize_dropped: bool,
    /// A press on a note's right edge that has not become a resize yet, kept until the press ends.
    edge_press: Option<EdgePress>,
    /// The selection's stretch under way; let go of (Escape, a lost keyboard) until the press ends.
    stretching: Option<Stretch>,
    /// The note sounding while the pointer is held (channel ID, key).
    previewing: Option<(u32, u8)>,
    /// Whether the last press on the grid landed on a note.
    on_note: bool,
    /// Selected note indexes, valid for `selected_in` (channel, pattern).
    pub selected: Vec<usize>,
    selected_in: (usize, usize),
    /// The selection a rubber band adds its notes to: what was selected when it began with
    /// Ctrl+Shift, nothing when it began with Ctrl alone or with the select tool.
    band_base: Option<(HashSet<usize>, Held)>,
    /// The project the selection was made or kept in: see [`Held`].
    pub held: Held,
    pub lane: Lane,
    /// The note whose handle a drag in the lane edits, picked as it began.
    lane_note: Option<usize>,
    /// A drag pressed with Shift in the lane, giving the notes it crosses `lane_level` (a height
    /// in the lane, 0..1, where it was pressed). `lane_shift`: the last press in the lane had Shift.
    lane_sweep: widgets::Sweep,
    lane_level: f32,
    lane_shift: bool,
    /// Rows the tool strip took last frame: it wraps when the window is too narrow for one.
    strip_rows: usize,
    /// The keyboard's cursor on the grid (a tick and a key), and where a selection made with
    /// Shift and the arrows began ([`keyboard`]).
    pub cursor: (u32, u8),
    anchor: Option<(u32, u8)>,
    /// A selection the cursor's next plain move lets go, as it stood when made: the note Insert
    /// wrote, or a Shift range once a grid command has acted on it (a new Shift range then starts
    /// where the cursor is, not where the old one began).
    passing: Option<Vec<usize>>,
    /// What the last grid command run from the keyboard did ("Note added"), told before the
    /// cursor's place until the cursor moves on, and only while the project, the pattern and the
    /// channel are as that command left them: an undo or another pattern lets it go for good
    /// ([`LoopcraftApp::forget_said`]).
    pub said: Option<(String, Said)>,
    /// The pattern and channel the cursor's Shift range (`anchor`) and `passing` belong to.
    keys_in: (usize, usize),
    /// The span the last rotation went round, in the channel and pattern it was in, on the notes
    /// it rotated (`None`: all of them) and the project it left: the next rotation of the same
    /// notes goes round the same span while nothing has changed.
    rotated: Option<(std::sync::Arc<Project>, (usize, usize), Option<Vec<usize>>, u64)>,
}

/// The project revision, pattern and channel a grid command's words were said in.
pub type Said = (u64, usize, usize);

impl LoopcraftApp {
    /// Where the piano roll stands now, to tell whether what was said still holds.
    fn said_of(&self) -> Said {
        (self.session.revision, self.session.pattern, self.session.channel)
    }

    /// Lets go of what the grid's last key said once the project, the pattern or the channel has
    /// changed since, and of the cursor's Shift range and passing selection once the pattern or
    /// the channel has: the next Shift range on the new notes starts where the cursor is. Run every
    /// frame, shown or not: going to another channel and back brings none of it back.
    pub(crate) fn forget_said(&mut self) {
        let now = self.said_of();
        if self.piano.said.as_ref().is_some_and(|(_, then)| *then != now) {
            self.piano.said = None;
        }
        let here = (now.1, now.2);
        if self.piano.keys_in != here {
            (self.piano.anchor, self.piano.passing, self.piano.keys_in) = (None, None, here);
        }
    }
}

impl Default for View {
    fn default() -> Self {
        View {
            px_per_tick: 1.0,
            scroll: 0.0,
            open_at: None,
            open_held: false,
            top_key: 84.0,
            note_len: STEP * 2,
            grid_len: (Snap::Auto, STEP),
            drag: None,
            sweep: widgets::Sweep::default(),
            resizing: Vec::new(),
            resize_list: (0, Vec::new()),
            resize_dropped: false,
            edge_press: None,
            stretching: None,
            previewing: None,
            on_note: false,
            selected: Vec::new(),
            selected_in: (0, 0),
            band_base: None,
            strip_rows: 1,
            held: Held::default(),
            lane: Lane::default(),
            lane_note: None,
            lane_sweep: widgets::Sweep::default(),
            lane_level: 0.0,
            lane_shift: false,
            cursor: (0, loopcraft_project::ROOT_KEY),
            anchor: None,
            passing: None,
            said: None,
            keys_in: (0, 0),
            rotated: None,
        }
    }
}

impl View {
    /// The selection when note `i` is part of it, that note alone otherwise.
    fn group(&self, i: usize) -> Vec<usize> {
        if self.selected.contains(&i) { self.selected.clone() } else { vec![i] }
    }

    /// The selection after a press on note `i`: with Shift it is taken out of the selection or
    /// added to it; without, it alone is selected unless it already is.
    fn pressed(&self, i: usize, shift: bool) -> Vec<usize> {
        let mut selected = self.selected.clone();
        match (shift, selected.iter().position(|s| *s == i)) {
            (true, Some(at)) => drop(selected.remove(at)),
            (true, None) => selected.push(i),
            (false, Some(_)) => {}
            (false, None) => selected = vec![i],
        }
        selected
    }

    /// Selects `notes` of `project`, the project as a command run from outside the roll (a
    /// shortcut, a tool's dialog) left it and reported them in.
    pub(crate) fn select(&mut self, notes: Vec<usize>, project: &std::sync::Arc<Project>) {
        self.selected = notes;
        self.held.keep(project);
    }
}

/// The piano roll grid's commands and the keys that run them there, as
/// [`gridkeys::bindings`] has them (a move's with Ctrl marked `true`: a bar or an octave).
pub(crate) fn grid_keys() -> Vec<(KeyboardShortcut, &'static str, bool)> {
    // (A combination the keyboard's walking needs is never the grid's, even from a hand-edited preferences file.)
    let usable =
        |(keys, id, far): (String, &'static str, bool)| Some((control::parse_shortcut(&keys).filter(|_| gridkeys::reserved(&keys).is_none())?, id, far));
    gridkeys::bindings(prefs::shortcut_of).into_iter().filter_map(usable).collect()
}

/// The keyboard on the grid ([`focus::Focus::canvas_with`]): a cursor a grid step (`step`) wide on
/// one key. The arrows move it (with Ctrl a `bar`, an octave); with Shift they select the notes
/// between where it stood and where it goes. The rest are the grid's commands, run by the keys
/// [`grid_keys`] gives them (`bindings`) on the selection, or else on the notes under the cursor:
/// Insert writes a note there, Enter selects the note under it (or writes one), Alt and the arrows
/// move the notes (the cursor going along), + and − make them a grid step longer or shorter (with
/// none, the notes drawn next), Delete takes them away. What a command did is told with the
/// cursor's place ([`View::said`]).
fn keyboard(
    app: &mut LoopcraftApp,
    keys: &[(Modifiers, Key)],
    bindings: &[(KeyboardShortcut, &'static str, bool)],
    (channel, id, pattern): (usize, u32, usize),
    (step, bar): (u32, u32),
) {
    for &(modifiers, key) in keys {
        let (tick, pitch) = app.piano.cursor;
        if let Some(&(_, command, far)) = bindings.iter().find(|(keys, ..)| keys.logical_key == key && focus::same_held(keys.modifiers, modifiers)) {
            grid_command(app, command, far, (channel, pattern), (step, bar));
            continue;
        }
        // Ctrl+Shift and Left or Right rotate the notes a grid step, as with the pointer over the roll.
        if let Some((_, way)) =
            ROTATE.into_iter().find(|(arrow, _)| *arrow == key).filter(|_| focus::same_held(Modifiers::COMMAND | Modifiers::SHIFT, modifiers))
        {
            settle_range(app);
            app.rotate_notes(way * i64::from(step));
            continue;
        }
        // Only the arrows are left: the cursor's own. (With Alt they belong to a move bound elsewhere.)
        let (across, up) = if modifiers.command { (i64::from(bar), 12) } else { (i64::from(step), 1) };
        let (dtick, dkey) = match key {
            Key::ArrowLeft => (-across, 0),
            Key::ArrowRight => (across, 0),
            Key::ArrowUp => (0, up),
            Key::ArrowDown => (0, -up),
            _ => continue,
        };
        if modifiers.alt {
            continue;
        }
        let to = ((i64::from(tick) + dtick).clamp(0, i64::from(MAX_TICK)) as u32, (i64::from(pitch) + dkey).clamp(0, 127) as u8);
        if modifiers.shift {
            // (As the key before left them.)
            let project = app.session.project.clone();
            let notes = project.patterns.get(pattern).and_then(|pattern| pattern.notes.get(&id)).map_or(&[][..], Vec::as_slice);
            app.piano.passing = None;
            let from = *app.piano.anchor.get_or_insert((tick, pitch));
            let (first, last, keys) = (from.0.min(to.0), from.0.max(to.0).saturating_add(step), from.1.min(to.1)..=from.1.max(to.1));
            let inside = |n: &Note| keys.contains(&n.key) && n.start < last && n.start.saturating_add(n.len) > first;
            app.piano.selected = notes.iter().enumerate().filter(|(_, n)| inside(n)).map(|(i, _)| i).collect();
        } else {
            // (A selection made otherwise since, by the mouse or by Enter, stays.)
            let passing = app.piano.passing.take().is_some_and(|was| was == app.piano.selected);
            if app.piano.anchor.take().is_some() || passing {
                app.piano.selected.clear();
            }
        }
        (app.piano.cursor, app.piano.said) = (to, None);
    }
}

/// A Shift range that a command acts on is done: the next Shift move starts one where the cursor is.
fn settle_range(app: &mut LoopcraftApp) {
    if app.piano.anchor.take().is_some() {
        app.piano.passing = Some(app.piano.selected.clone());
    }
}

/// Runs the grid command `command` at the cursor (on the selection, when there is one), and brings
/// the selection, the cursor and what is told in line with what it did. `far`: a move by a bar or
/// an octave.
fn grid_command(app: &mut LoopcraftApp, command: &str, far: bool, (channel, pattern): (usize, usize), (step, bar): (u32, u32)) {
    let (tick, pitch) = app.piano.cursor;
    settle_range(app);
    let mut params = json!({"channel": channel, "pattern": pattern, "start": tick, "key": pitch});
    let writes = matches!(command, "pianoRoll.addNote" | "pianoRoll.selectNote");
    if !writes && !app.piano.selected.is_empty() {
        params["indexes"] = json!(app.piano.selected);
    }
    match command {
        _ if writes => {
            // A note written is of the kind the draw mode says.
            let draw = &app.session.view.piano;
            (params["len"], params["slide"], params["porta"]) = (json!(app.piano.note_len), json!(draw.slide), json!(draw.porta));
        }
        "pianoRoll.moveUp" | "pianoRoll.moveDown" => params["semitones"] = json!(if far { 12 } else { 1 }),
        "pianoRoll.moveLeft" | "pianoRoll.moveRight" => params["grid"] = json!(if far { bar } else { step }),
        _ => params["grid"] = json!(step),
    }
    let Some(out) = app.exec(command, params) else { return };
    let picked = indexes_of(&out);
    let count = |n: usize| if n == 1 { "1 note".to_string() } else { format!("{n} notes") };
    let lengthen = command == "pianoRoll.lengthen";
    let said = match command {
        _ if writes => {
            // A note just written is the selection, so the keys after it act on it alone, even where it
            // overlaps another; a plain arrow lets it go. (What Enter selects stays.)
            let added = out["added"] == true;
            app.piano.selected = picked.clone();
            app.piano.passing = added.then(|| picked.clone());
            if added { "Note added".to_string() } else { format!("{} selected", count(picked.len())) }
        }
        "pianoRoll.deleteNotes" => {
            app.piano.selected.clear();
            match out["removed"].as_u64().unwrap_or(0) as usize {
                0 => "No note here".to_string(),
                n => format!("{} deleted", count(n)),
            }
        }
        // With no note to stretch, the notes drawn next are.
        "pianoRoll.lengthen" | "pianoRoll.shorten" if picked.is_empty() => {
            let longer = if lengthen { i64::from(step) } else { -i64::from(step) };
            app.piano.note_len = (i64::from(app.piano.note_len) + longer).clamp(i64::from(step), i64::from(MAX_TICK)) as u32;
            format!("New notes {} long", focus::length(app.piano.note_len, bar))
        }
        // Told by what changed: at the shortest, or at the end of the grid, nothing did.
        "pianoRoll.lengthen" | "pianoRoll.shorten" => match (out["changed"].as_u64().unwrap_or(0) as usize, out["lens"].as_array().map(Vec::as_slice)) {
            (0, _) => format!("Cannot {} further", if lengthen { "lengthen" } else { "shorten" }),
            (_, Some([len])) => format!("Note {} long", focus::length(len.as_u64().unwrap_or(0) as u32, bar)),
            (changed, _) => format!("{} {}", count(changed), if lengthen { "lengthened" } else { "shortened" }),
        },
        _ if picked.is_empty() => "No note here".to_string(),
        _ if out["moved"] != true => "Cannot move further".to_string(),
        _ => {
            // The cursor goes along with the notes it moved.
            let (dtick, dkey) = (out["dstart"].as_i64().unwrap_or(0), out["dkey"].as_i64().unwrap_or(0));
            app.piano.cursor = ((i64::from(tick) + dtick).clamp(0, i64::from(MAX_TICK)) as u32, (i64::from(pitch) + dkey).clamp(0, 127) as u8);
            format!("{} moved", count(picked.len()))
        }
    };
    app.piano.said = Some((said, app.said_of()));
}

/// What the grid's cursor is told as (its accessible value): what the last key did, where the
/// cursor stands, the note under it and how many are selected. "Note added. C5, bar 1 beat 1, on a
/// note 2 steps long".
fn cursor_value(app: &LoopcraftApp, (tick, pitch): (u32, u8), beat: u32, bar: u32) -> String {
    let session = &app.session;
    let id = session.project.channels.get(session.channel).map(|ch| ch.id);
    let notes = session.project.patterns.get(session.pattern).zip(id).and_then(|(pattern, id)| pattern.notes.get(&id)).map_or(&[][..], Vec::as_slice);
    let holds = app.piano.said.as_ref().filter(|(_, then)| *then == app.said_of());
    let mut value = holds.map_or(String::new(), |(said, _)| format!("{said}. "));
    value += &format!("{}, {}", key_name(pitch), focus::beat_place(tick, beat, bar));
    // (The note the keys act on there, where notes overlap.)
    if let Some(n) = gridkeys::top(notes, (tick, pitch)).and_then(|i| notes.get(i)) {
        value += &format!(", on a note {} long", focus::length(n.len, bar));
    }
    if !app.piano.selected.is_empty() {
        value += &format!(", {} selected", app.piano.selected.len());
    }
    value
}

fn is_black(key: i32) -> bool {
    matches!(key.rem_euclid(12), 1 | 3 | 6 | 8 | 10)
}

pub fn key_name(key: u8) -> String {
    format!("{}{}", NOTE_NAMES[usize::from(key % 12)], key / 12)
}

/// A command name as a label: `harmonic-minor` → `Harmonic minor`.
pub(crate) fn title(name: &str) -> String {
    let mut chars = name.chars();
    chars.next().map(|first| first.to_uppercase().chain(chars.map(|c| if c == '-' { ' ' } else { c })).collect()).unwrap_or_default()
}

/// The note indexes a command answered with.
pub(crate) fn indexes_of(result: &Value) -> Vec<usize> {
    result["indexes"].as_array().into_iter().flatten().filter_map(Value::as_u64).map(|i| i as usize).collect()
}

/// The notes that start in `from..to`, by index.
fn in_range(notes: &[Note], (from, to): (u32, u32)) -> Vec<usize> {
    notes.iter().enumerate().filter(|(_, n)| (from..to).contains(&n.start)).map(|(i, _)| i).collect()
}

/// How much longer a resize makes the notes `held` (by index) when it makes note `index` end at
/// the tick `end`, and the length each gets: they all change by as much as it does, and none is
/// shorter than `shortest` (a grid cell) or longer than [`MAX_TICK`], as `note.edit` has it.
fn resized(held: &[(usize, Note)], index: usize, end: u32, shortest: u32) -> (i64, Vec<(usize, u32)>) {
    let Some((_, grabbed)) = held.iter().find(|(j, _)| *j == index) else { return (0, Vec::new()) };
    let fit = |len: i64| len.clamp(i64::from(shortest.max(1)), i64::from(MAX_TICK)) as u32;
    let delta = i64::from(fit(i64::from(end) - i64::from(grabbed.start))) - i64::from(grabbed.len);
    (delta, held.iter().map(|(j, n)| (*j, fit(i64::from(n.len) + delta))).collect())
}

/// Commits the resize that makes note `index` of the notes `held` (by index, in `channel`) end
/// at the tick `end`, on a grid `step` ticks wide: one command for them all, `shortest` stopping
/// each note at a grid cell. The length given to it is the one new notes get.
fn commit_resize(app: &mut LoopcraftApp, channel: usize, held: &[(usize, Note)], index: usize, end: u32, step: u32) {
    let (dlen, lengths) = resized(held, index, end, step);
    if let Some((_, len)) = lengths.iter().find(|(j, _)| *j == index) {
        app.piano.note_len = *len;
    }
    if held.iter().zip(&lengths).any(|((_, n), (_, len))| n.len != *len) {
        let indexes: Vec<usize> = held.iter().map(|(j, _)| *j).collect();
        app.exec("note.edit", json!({"channel": channel, "indexes": indexes, "dlen": dlen, "shortest": step}));
    }
}

/// The tick where the phrase the `notes` make ends: the last end among them.
fn phrase_end(notes: &[Note]) -> Option<u32> {
    notes.iter().map(|n| n.start.saturating_add(n.len)).max()
}

/// Stretches the notes `indexes` of `channel` as a phrase to end at the tick `end`, never shorter
/// than `shortest` (a grid cell): one command, one undo step ([`stretched`] says how).
fn commit_stretch(app: &mut LoopcraftApp, channel: usize, indexes: &[usize], end: u32, shortest: u32) {
    app.exec("note.stretch", json!({"channel": channel, "indexes": indexes, "end": end.min(MAX_TICK), "shortest": shortest}));
}

/// A note that is not there yet (a stamp under the pointer, a resize being dragged): see-through.
fn preview(g: &egui::Painter, r: Rect, color: Color32) {
    g.rect_filled(r, 3.0, color.gamma_multiply(0.25));
    g.rect_stroke(r, 3.0, line(color.gamma_multiply(0.8)), egui::StrokeKind::Inside);
}

/// Where a click (forwards) or right-click (back) takes position `at` of `len` choices.
fn cycled(resp: &Response, at: usize, len: usize) -> Option<usize> {
    let step = if resp.clicked() {
        1
    } else if resp.secondary_clicked() {
        len.saturating_sub(1)
    } else {
        return None;
    };
    Some((at + step) % len.max(1))
}

/// A [`caption_key`] that turns something on and off: to a screen reader, a button pressed or not.
fn switch_key(app: &mut LoopcraftApp, ui: &Ui, p: &egui::Painter, id: &str, rect: Rect, caption: &str, on: bool, hint: &str) -> Response {
    let resp = caption_key(app, ui, p, id, rect, caption, on, hint);
    widgets::access(app, ui, resp.id, |node| node.set_toggled(on.into()));
    resp
}

/// A key of the tool strip with a caption, lit while `on`.
fn caption_key(app: &mut LoopcraftApp, ui: &Ui, p: &egui::Painter, id: &str, rect: Rect, caption: &str, on: bool, hint: &str) -> Response {
    let resp = widgets::strip_button(app, ui, p, id, rect, None, on, hint);
    p.text(rect.center(), Align2::CENTER_CENTER, caption, font(11.0), if on { t::TEXT_DARK() } else { t::TEXT() });
    resp
}

fn menu_item(app: &mut LoopcraftApp, ui: &mut Ui, id: &str, label: &str) -> bool {
    widgets::menu_item(app, ui, "piano.menu", id, label, true)
}

fn keyboard_range_menu(app: &mut LoopcraftApp, ui: &mut Ui) {
    let entry = widgets::sub_menu(ui, "Keyboard range", |ui| {
        let mut choice = |id: &str, label: &str, range| {
            let row = widgets::MenuRow::new(label).mark(widgets::Mark::Radio(app.session.view.piano.keyboard_range == range));
            if widgets::menu_entry(app, ui, "piano.view.keyboard", id, label, row, true) {
                app.session.view.piano.keyboard_range = range;
                if let Some((low, high)) = range
                    && !(low..=high).contains(&app.piano.cursor.1)
                {
                    app.piano.cursor.1 = app.piano.cursor.1.clamp(low, high);
                    app.piano.anchor = None;
                    app.piano.said = None;
                }
            }
        };
        choice("free", "Free scrolling", None);
        for (low, high) in [(48, 72), (36, 84), (36, 96), (28, 103), (21, 108)] {
            let count = high - low + 1;
            let label = format!("{count} keys ({}–{})", key_name(low), key_name(high));
            choice(&count.to_string(), &label, Some((low, high)));
        }
    });
    widgets::submenu(app, ui, "piano.view.keyboard", "Keyboard range", &entry);
}

/// Register in drawing order at the scroll area's origin, just like its ordinary menu items.
fn tool_submenu(app: &mut LoopcraftApp, ui: &Ui, id: &str, label: &str, entry: &Response) {
    app.register_in(ui, id, entry.rect);
    app.focus.entry_at(entry, label, focus::Menu::Sub, ui.clip_rect().min);
    widgets::tell_submenu(app, ui, entry);
    if entry.gained_focus() {
        entry.scroll_to_me_animation(None, egui::style::ScrollAnimation::none());
    }
}

/// The menu entry that opens the dialog of the tool `id`; `keys` names its shortcut, if it has one.
fn dialog_item(app: &mut LoopcraftApp, ui: &mut Ui, id: &str, keys: &str) -> Option<Pick> {
    let tool = pianotools::tool(id)?;
    menu_item(app, ui, &format!("dialog.{id}"), &format!("{}…{keys}", tool.label)).then_some(Pick::Dialog(tool.id))
}

/// The note tools: what a right-click on empty space and the strip's Tools key open. The quick
/// ones work on `grid`; `scale` is the highlighted scale, as its root and name.
fn tools_menu(app: &mut LoopcraftApp, ui: &mut Ui, grid: u32, scale: Option<(u8, &str)>) -> Option<Pick> {
    widgets::menu_scroll(ui, "piano.menu", |ui| tool_items(app, ui, grid, scale))
}

fn tool_items(app: &mut LoopcraftApp, ui: &mut Ui, grid: u32, scale: Option<(u8, &str)>) -> Option<Pick> {
    let mut pick = None;
    let can_export = app.picker.is_some();
    let has_range = app.session.view.piano.range.is_some();
    for (id, label, command, params) in [
        ("insertSpace", "Insert space", "pianoRoll.insertSpace", json!({})),
        ("sliceAndInsertSpace", "Slice and insert space", "pianoRoll.insertSpace", json!({"slice": true})),
        ("deleteSpace", "Delete space", "pianoRoll.deleteSpace", json!({})),
    ] {
        if widgets::menu_item(app, ui, "piano.menu", id, label, has_range) {
            pick = Some(Pick::Time(command, params));
        }
    }
    ui.separator();
    if can_export {
        if menu_item(app, ui, "exportMidi", "Export score as MIDI…") {
            pick = Some(Pick::ExportMidi);
        }
        ui.separator();
    }
    let on_grid = json!({"grid": grid});
    for (id, label, command, params) in [
        ("quantize", "Quantize (Ctrl+Q)", "note.quantize", on_grid.clone()),
        ("legato", "Legato (Ctrl+L)", "note.legato", json!({})),
        ("chop", "Chop (Ctrl+U)", "note.chop", on_grid),
        ("glue", "Glue", "note.glue", json!({})),
    ] {
        if menu_item(app, ui, id, label) {
            pick = Some(Pick::Run(command, params));
        }
    }
    let entry = widgets::sub_menu(ui, "Chord", |ui| {
        for (kind, _) in CHORDS {
            if menu_item(app, ui, &format!("chord.{kind}"), &title(kind)) {
                pick = Some(Pick::Run("note.chord", json!({"kind": kind})));
            }
        }
    });
    tool_submenu(app, ui, "piano.menu.chord", "Chord", &entry);
    let entry = widgets::sub_menu(ui, "Flip", |ui| {
        for (axis, label) in [("time", "In time"), ("pitch", "In pitch")] {
            if menu_item(app, ui, &format!("flip.{axis}"), label) {
                pick = Some(Pick::Run("note.flip", json!({"axis": axis})));
            }
        }
    });
    tool_submenu(app, ui, "piano.menu.flip", "Flip", &entry);
    match scale {
        Some((root, kind)) => {
            let label = format!("Limit to {} {}", NOTE_NAMES.get(usize::from(root)).copied().unwrap_or_default(), title(kind).to_lowercase());
            if menu_item(app, ui, "scale", &label) {
                pick = Some(Pick::Run("note.limit", json!({"key": root, "scale": kind})));
            }
        }
        None => drop(ui.add_enabled_ui(false, |ui| widgets::menu_row(ui, widgets::MenuRow::new("Limit to scale (pick a scale above)"), Sense::hover()))),
    }
    ui.separator();
    for (id, keys) in [
        ("quantize", ""),
        ("staccato", ""),
        ("arpeggiate", ""),
        ("strum", ""),
        ("chop", ""),
        ("claw", " (Alt+W)"),
        ("flam", " (Alt+F)"),
        ("thin", ""),
        ("randomize", " (Alt+R)"),
        ("humanize", ""),
        ("scaleLevels", ""),
        ("lfo", ""),
    ] {
        pick = dialog_item(app, ui, id, keys).or(pick);
    }
    ui.separator();
    for (id, label, command) in
        [("mute", "Mute or unmute", "note.mute"), ("slide", "Slide on or off", "note.slide"), ("porta", "Portamento on or off", "note.porta")]
    {
        if menu_item(app, ui, id, label) {
            pick = Some(Pick::Run(command, json!({})));
        }
    }
    let entry = widgets::sub_menu(ui, "Transpose", |ui| {
        for (.., semitones, id, label) in TRANSPOSE {
            if menu_item(app, ui, &format!("transpose.{id}"), label) {
                pick = Some(Pick::Run("note.transpose", json!({"semitones": semitones})));
            }
        }
        pick = dialog_item(app, ui, "transpose", "").or(pick.take());
    });
    tool_submenu(app, ui, "piano.menu.transpose", "Transpose", &entry);
    for id in ["length", "fine"] {
        pick = dialog_item(app, ui, id, "").or(pick);
    }
    if menu_item(app, ui, "props", "Properties… (Alt+click a note)") {
        pick = Some(Pick::Props(None));
    }
    ui.separator();
    for (id, label, picked) in [
        ("selectAll", "Select all (Ctrl+A)", Pick::SelectAll),
        ("selectStacked", "Select stacked duplicates", Pick::Stacked),
        ("invertSelection", "Invert selection (Ctrl+I)", Pick::Invert),
    ] {
        if menu_item(app, ui, id, label) {
            pick = Some(picked);
        }
    }
    pick
}

/// Opens the properties of the selection of `notes`, the notes of the channel (by id) `channel`
/// in `pattern`: one note's own values to set, or the amounts to change several notes (those in
/// the time selection, else every note, when none is selected) by. The dialog keeps to those notes
/// ([`Dialog::on`](loopcraft_engine::pianoroll::Dialog::on)).
fn open_props(app: &mut LoopcraftApp, channel: u32, pattern: usize, notes: &[Note]) {
    let one = match *app.piano.selected {
        [i] => notes.get(i),
        _ => None,
    };
    match one {
        Some(n) => {
            let own = json!({"velocity": n.vel, "pan": n.pan, "fine": n.fine, "cutoff": n.cutoff, "resonance": n.resonance, "release": n.release, "start": n.start, "len": n.len, "muted": n.muted, "slide": n.slide, "porta": n.porta});
            pianotools::open(app, PROPS, &own);
        }
        None => pianotools::open(app, PROPS_MANY, &Value::Null),
    }
    let indexes = match (&*app.piano.selected, app.session.view.piano.range) {
        ([], Some(range)) => in_range(notes, range),
        ([], None) => (0..notes.len()).collect(),
        (chosen, _) => chosen.to_vec(),
    };
    let on = loopcraft_engine::pianoroll::Target {
        channel,
        pattern,
        indexes: indexes.into_iter().filter(|i| *i < notes.len()).collect(),
        row: notes.to_vec(),
        gone: false,
    };
    if let Some(dialog) = &mut app.session.view.piano.dialog {
        dialog.on = Some(on);
    }
}

impl LoopcraftApp {
    /// Sounds `note` (channel, key) at `vel` (the channel's own when left out) until another, or none, is asked for.
    fn preview(&mut self, note: Option<(usize, u8)>, vel: Option<f32>) {
        let channels = &self.session.project.channels;
        let sounding = note.and_then(|(channel, key)| Some((channels.get(channel)?.id, key)));
        if self.piano.previewing == sounding {
            return;
        }
        // Its channel may have moved in the rack since: the note ends where the channel is now.
        if let Some((id, _)) = self.piano.previewing.take()
            && let Some(channel) = self.session.project.channels.iter().position(|ch| ch.id == id)
        {
            self.exec("channel.noteOff", json!({"channel": channel, "hold": PREVIEW_HOLD}));
        }
        if let (Some((channel, key)), Some(_)) = (note, sounding) {
            self.exec("channel.noteOn", json!({"channel": channel, "key": key, "vel": vel, "hold": PREVIEW_HOLD}));
            self.piano.previewing = sounding;
        }
    }

    /// What the note tools act on: the selection, else the notes that start in the time
    /// selection, else (`None`) every note.
    pub(crate) fn note_targets(&self) -> Option<Vec<usize>> {
        if !self.piano.selected.is_empty() {
            return Some(self.piano.selected.clone());
        }
        let (session, range) = (&self.session, self.session.view.piano.range?);
        let id = session.project.channels.get(session.channel)?.id;
        Some(in_range(session.project.patterns.get(session.pattern)?.notes.get(&id)?, range))
    }

    /// Runs a note command on [`Self::note_targets`] and keeps the selection on what it made.
    /// Returns whether the command went through.
    pub(crate) fn note_tool(&mut self, command: &str, mut params: Value) -> bool {
        let chosen = !self.piano.selected.is_empty();
        if let Some(targets) = self.note_targets() {
            params["indexes"] = json!(targets);
        }
        let Some(result) = self.exec(command, params) else { return false };
        // A command that removed notes renumbered the rest: only what it made is still known.
        if result["removed"].as_u64().unwrap_or(0) > 0 {
            self.piano.selected.clear();
        }
        if chosen {
            self.piano.selected.extend(indexes_of(&result));
        }
        // Run from the tools' dialog as well as from the roll: the selection is in line either way.
        self.piano.held.keep(&self.session.project);
        true
    }

    /// Runs a Properties dialog's command on the notes `on` it was opened on, in their channel and
    /// pattern, whatever is selected or shown now. Returns whether the command went through: never
    /// once any of those notes has changed or gone (their places may hold other notes by then).
    pub(crate) fn target_tool(&mut self, on: &loopcraft_engine::pianoroll::Target, command: &str, mut params: serde_json::Map<String, Value>) -> bool {
        let Some(channel) = on.live(&self.session.project) else { return false };
        params.extend([("channel".to_string(), json!(channel)), ("pattern".to_string(), json!(on.pattern)), ("indexes".to_string(), json!(on.indexes()))]);
        let Some(result) = self.exec(command, Value::Object(params)) else { return false };
        // A command that removed notes renumbered the rest: in its channel, the selection is not
        // known any more.
        if result["removed"].as_u64().unwrap_or(0) > 0 && channel == self.session.channel && on.pattern == self.session.pattern {
            self.piano.selected.clear();
        }
        self.piano.held.keep(&self.session.project);
        true
    }

    /// Rotates [`Self::note_targets`] `by` ticks round the pattern (`note.rotate`), so that the other
    /// way brings them back: notes a time selection gave become the selection (once round they may
    /// have left it), and while the same notes go round with nothing else changed the span is the
    /// last rotation's (one that brought a note round from the last bar, or took a long one there,
    /// may have changed an automatic pattern length). Other notes go round the length as it is.
    pub(crate) fn rotate_notes(&mut self, by: i64) {
        let within = (self.session.channel, self.session.pattern);
        let targets = self.note_targets();
        let mut params = json!({"by": by});
        if let Some((project, at, rotated, span)) = &self.piano.rotated
            && (*at, rotated) == (within, &targets)
            && std::sync::Arc::ptr_eq(project, &self.session.project)
        {
            params["span"] = json!(span);
        }
        if let Some(targets) = &targets {
            params["indexes"] = json!(targets);
        }
        let Some(out) = self.exec("note.rotate", params) else { return };
        if let Some(targets) = &targets {
            self.piano.select(targets.clone(), &self.session.project);
        }
        self.piano.rotated = out["span"].as_u64().map(|span| (self.session.project.clone(), within, targets, span));
    }
}

pub fn show(app: &mut LoopcraftApp, ui: &mut Ui) {
    let project = app.session.project.clone();
    let (channel, pattern) = (app.session.channel, app.session.pattern);
    // The title bar is the top of the panel; the rest is the body.
    let whole = ui.max_rect();
    ui.allocate_rect(whole, Sense::hover());
    let rect = whole.with_min_y(app.dock.bar.bottom());
    let p = ui.painter().with_clip_rect(whole);
    p.rect_filled(rect, 0.0, t::WINDOW());
    let Some(ch) = project.channels.get(channel) else {
        p.text(rect.center(), Align2::CENTER_CENTER, "Add a channel to edit its notes", font(12.0), t::TEXT_DIM());
        return;
    };
    let no_notes = Vec::new();
    let pat = project.patterns.get(pattern);
    let notes: &Vec<Note> = pat.and_then(|pat| pat.notes.get(&ch.id)).unwrap_or(&no_notes);
    // The selection names notes by their place: it holds while the notes are as the roll left
    // them, and goes when something else (an undo, a command from elsewhere) has changed them.
    fn channel_notes(project: &Project, pattern: usize, channel: u32) -> Option<&Vec<Note>> {
        project.patterns.get(pattern)?.notes.get(&channel)
    }
    // The selected notes of `channel` in `pattern` as the project has them now: what a click asks about.
    fn asked_about(app: &LoopcraftApp, pattern: usize, channel: u32) -> Asked {
        let live = channel_notes(&app.session.project, pattern, channel).map_or(&[][..], Vec::as_slice);
        let notes = app.piano.selected.iter().filter_map(|&i| Some((i, live.get(i)?.clone()))).collect();
        Asked { channel, pattern, notes }
    }
    let same_notes = |then: &Project, now: &Project| {
        then.channels.get(channel).is_some_and(|c| c.id == ch.id) && channel_notes(then, pattern, ch.id) == channel_notes(now, pattern, ch.id)
    };
    if app.piano.held.stale(&project, same_notes) {
        app.piano.selected.clear();
    }
    let set = app.session.view.piano.clone();
    let free_h = set.key_height.clamp(*KEY_HEIGHTS.start(), *KEY_HEIGHTS.end());

    // The tool strip starts in the title bar and goes on, as far as it needs, in rows under it.
    let (bar, title_min) = (app.dock.bar, app.dock.title_min);
    let strip = Rect::from_min_max(rect.min, pos2(rect.right(), rect.top() + TOOLS_H * app.piano.strip_rows.saturating_sub(1) as f32));
    let ruler = Rect::from_min_max(pos2(rect.left() + KEYS_W, strip.bottom()), pos2(rect.right(), strip.bottom() + RULER_H));
    let lane = Rect::from_min_max(pos2(ruler.left(), rect.bottom() - VEL_H), rect.max);
    let grid = Rect::from_min_max(ruler.left_bottom(), lane.right_top());
    let keys = Rect::from_min_max(pos2(rect.left(), grid.top()), grid.left_bottom());
    // While the stretch handle has the keyboard, the arrows are its alone, and the view follows
    // the phrase end it moves rather than the playhead.
    let stretch_keys = ui.memory(|m| m.has_focus(egui::Id::unique("piano.stretch")));
    if let Some(at) = app.piano.open_at.take() {
        app.piano.scroll = at as f32;
        // The bar a clip opened at stays in view for the rest of this playback run.
        app.piano.open_held = app.transport.playing;
    }
    if !app.piano.open_held
        && app.session.record.auto_scroll
        && !app.session.song_mode
        && app.transport.playing
        && !app.input_batched()
        && !app.piano.sweep.pins_view(ui)
        && !app.piano.lane_sweep.pins_view(ui)
        && !stretch_keys
    {
        crate::follow(
            &mut app.piano.scroll,
            app.transport.tick as f32,
            grid.width() / app.piano.px_per_tick,
            project.bar_ticks(),
            app.session.record.smooth_scroll,
        );
    }
    let (ppt, scroll) = (app.piano.px_per_tick, app.piano.scroll);
    // Fit both the keyboard and the grid again whenever the panel changes size.
    let (low, high, top_key, key_h) = match set.keyboard_range.filter(|&(lo, hi)| lo <= hi && hi <= 127) {
        Some((low, high)) => (low, high, f32::from(high), grid.height().max(1.0) / f32::from(high - low + 1)),
        None => (0, 127, app.piano.top_key, free_h),
    };
    // The piano roll's own snap, or the toolbar's while it follows that; Line follows the zoom.
    let adaptive = Snap::line(ppt, LINE_PX, project.beat_ticks(), project.bar_ticks());
    let mode = set.snap.unwrap_or(app.session.view.snap);
    let grid_step = mode.cell(adaptive, project.beat_ticks(), project.bar_ticks());
    // A new grid (picked, even one as wide as the last, or Line's at a new zoom) is the length new
    // notes get, until one is drawn or resized to another.
    if grid_step > 1 && (mode, grid_step) != app.piano.grid_len {
        app.piano.note_len = grid_step;
    }
    app.piano.grid_len = (mode, grid_step);
    // The grid the note tools work on: the snap grid, or steps when snap is off.
    let tool_grid = match grid_step {
        1 => STEP,
        grid => grid,
    };
    let (ctrl, shift, alt) = ui.input(|i| (i.modifiers.command, i.modifiers.shift, i.modifiers.alt));
    // Alt places freely.
    let snap_with = |alt: bool| if alt { 1 } else { grid_step };
    let snap_to = snap_with(alt);
    let x_of = |tick: f32| grid.left() + (tick - scroll) * ppt;
    let tick_of = |x: f32| scroll + (x - grid.left()) / ppt;
    // The line nearest to `tick` (or to `x`) of a grid `step` ticks wide, and of the snap grid.
    let nearest_tick = |tick: f32, step: u32| snap(tick + step as f32 / 2.0, step);
    let nearest_on = |x: f32, step: u32| nearest_tick(tick_of(x), step);
    let nearest = |x: f32| nearest_on(x, snap_to);
    let y_of = |key: f32| grid.top() + (top_key - key) * key_h;
    // A row starts at y_of(key). Keep the fractional scroll offset until we have the pitch.
    let key_of = |y: f32| ((top_key - (y - grid.top()) / key_h).ceil() as u8).clamp(low, high);
    // The top row the keyboard can be scrolled to in the free view: as low as key 0's row on the grid's bottom.
    let top_row = |top: f32| top.clamp((grid.height() / free_h - 1.0).clamp(0.0, 127.0), 127.0);
    // Leave room for the note itself even when fitting many keys to a short panel.
    let row_gap = (key_h * 0.25).min(1.0);
    let note_rect = |n: &Note| {
        let (top, end) = (y_of(f32::from(n.key)), n.start.saturating_add(n.len));
        Rect::from_min_max(pos2(x_of(n.start as f32), top + row_gap), pos2(x_of(end as f32) - 1.0, top + key_h))
    };

    // Tool strip: the tools, the channel, the scale, the ghost notes, the stamp, the view and the note tools.
    if strip.height() > 0.0 {
        p.line_segment([strip.left_bottom(), strip.right_bottom()], line(t::BORDER()));
    }
    let (mut x, mut row, mut first_end) = (bar.left(), 0, bar.left());
    let mut cell = |w: f32| {
        // A control that would be cut off starts the next row (a gap between groups never does).
        // In the title bar it leaves the title room for its name.
        let (left, right) = if row == 0 { (bar.left(), bar.right() - title_min) } else { (strip.left() + 6.0, strip.right() - 2.0) };
        if w > 8.0 && x + w > right && x > left {
            (x, row) = (strip.left() + 6.0, row + 1);
        }
        let top = if row == 0 { bar.center().y - (TOOLS_H - 6.0) / 2.0 } else { strip.top() + 3.0 + TOOLS_H * (row - 1) as f32 };
        let r = Rect::from_min_size(pos2(x, top), vec2(w, TOOLS_H - 6.0));
        x += w + 2.0;
        if row == 0 {
            first_end = x;
        }
        r
    };
    for (tool, name, hint) in TOOLS {
        let (r, active) = (cell(24.0), set.tool == tool);
        if widgets::strip_button(app, ui, &p, &format!("piano.tool.{name}"), r, Some(widgets::tool_icon(tool)), active, hint).clicked() {
            app.session.view.piano.tool = tool;
        }
    }
    // The kind of note drawn: one of the two, or plain notes with both off.
    let hint = "Slide: the notes drawn and painted glide the notes sounding under them to their pitch, and start no sound";
    if switch_key(app, ui, &p, "piano.slide", cell(36.0), "Slide", set.slide, hint).clicked() {
        let piano = &mut app.session.view.piano;
        (piano.slide, piano.porta) = (!set.slide, false);
    }
    let hint = "Portamento: the notes drawn and painted glide in from the note played before them, over the channel's Porta time";
    if switch_key(app, ui, &p, "piano.porta", cell(36.0), "Porta", set.porta, hint).clicked() {
        let piano = &mut app.session.view.piano;
        (piano.porta, piano.slide) = (!set.porta, false);
    }
    cell(8.0);
    crate::snap_picker(app, ui, "piano.snap", cell(84.0), set.snap);
    cell(8.0);
    let names: Vec<&str> = project.channels.iter().map(|c| c.name.as_str()).collect();
    let hint = "The channel being edited: pick another to edit its notes without leaving the piano roll";
    if let Some(other) = widgets::dropdown(app, ui, "piano.channel", cell(112.0), &ch.name, &names, Some(channel), hint) {
        app.exec("channel.select", json!({"channel": other}));
    }
    cell(8.0);
    let (root, highlighted) = (set.root, set.highlighted());
    let captions = [
        (
            "piano.scale.root",
            30.0,
            NOTE_NAMES.get(usize::from(root)).copied().unwrap_or_default().to_string(),
            "Scale root: click for the next, right-click for the one before",
        ),
        (
            "piano.scale.kind",
            112.0,
            highlighted.map_or("Scale: Off".to_string(), |(name, _)| title(name)),
            "Scale highlight: click for the next scale, right-click for the one before. Its notes light up on the keys and rows",
        ),
    ];
    let scale_keys = captions.map(|(id, w, caption, hint)| {
        let r = cell(w);
        let resp = widgets::strip_button(app, ui, &p, id, r, None, false, hint);
        p.with_clip_rect(r).text(r.center(), Align2::CENTER_CENTER, &caption, font(11.0), if highlighted.is_some() { t::ACCENT() } else { t::TEXT() });
        // The caption is told too, not only painted.
        widgets::access(app, ui, resp.id, |node| node.set_value(caption));
        resp
    });
    if let Some(next) = cycled(&scale_keys[0], usize::from(root), NOTE_NAMES.len()) {
        app.exec("piano.scale", json!({"root": next}));
    }
    // Off comes first, then the scales in their order.
    let at = SCALES.iter().position(|scale| scale.0 == set.scale).map_or(0, |at| at + 1);
    if let Some(next) = cycled(&scale_keys[1], at, SCALES.len() + 1) {
        let name = next.checked_sub(1).and_then(|at| SCALES.get(at)).map_or("off", |scale| scale.0);
        app.exec("piano.scale", json!({"scale": name}));
    }
    let hint = "Scale snap: notes drawn and moved land on the highlighted scale. Right-click to snap notes played on a MIDI or the typing keyboard too";
    let resp = switch_key(app, ui, &p, "piano.scale.snap", cell(38.0), "Snap", set.snap_to_scale, hint);
    if resp.clicked() {
        app.exec("piano.scale", json!({"draw": !set.snap_to_scale}));
    }
    egui::Popup::context_menu(&resp).show(|ui| {
        let on = |snaps: bool| if snaps { "on" } else { "off" };
        if widgets::menu_item(app, ui, "piano.scale.snap", "midi", &format!("MIDI input: {}", on(set.snap_midi)), true) {
            app.exec("piano.scale", json!({"midi": !set.snap_midi}));
        }
        if widgets::menu_item(app, ui, "piano.scale.snap", "typing", &format!("Typing keyboard: {}", on(set.snap_typing)), true) {
            app.exec("piano.scale", json!({"typing": !set.snap_typing}));
        }
    });
    cell(8.0);
    let ghosts_on = set.ghosts;
    if switch_key(app, ui, &p, "piano.ghosts", cell(54.0), "Ghosts", ghosts_on, "Ghost notes: show the pattern's other channels faintly behind the grid")
        .clicked()
    {
        app.session.view.piano.ghosts = !ghosts_on;
    }
    let r = cell(22.0);
    let hint = "Ghost lock: ghost notes cannot be grabbed. Unlocked, a click on one edits its channel";
    let lock = widgets::strip_button(app, ui, &p, "piano.ghosts.lock", r, None, set.ghost_lock, hint);
    widgets::access(app, ui, lock.id, |node| node.set_toggled(set.ghost_lock.into()));
    if lock.clicked() {
        app.session.view.piano.ghost_lock = !set.ghost_lock;
    }
    widgets::padlock(&p, Rect::from_center_size(r.center(), vec2(10.0, 10.0)), if set.ghost_lock { t::TEXT_DARK() } else { t::TEXT() });
    cell(8.0);
    let stamps: Vec<&str> = [""].into_iter().chain(CHORDS.iter().map(|c| c.0)).chain([STAMP_RUN]).collect();
    let stamp_name = |kind: &str| match kind {
        "" => "Off".to_string(),
        STAMP_RUN => "Scale run".to_string(),
        chord => title(chord),
    };
    let labels: Vec<String> = stamps.iter().map(|kind| stamp_name(kind)).collect();
    let labels: Vec<&str> = labels.iter().map(String::as_str).collect();
    let shown = format!("Stamp: {}", stamp_name(&set.stamp));
    let hint = "Stamp: the draw tool lays down this chord, or a run up the highlighted scale, from the key you click";
    let stamp = widgets::dropdown(app, ui, "piano.stamp", cell(124.0), &shown, &labels, stamps.iter().position(|kind| *kind == set.stamp), hint);
    if let Some(kind) = stamp.and_then(|n| stamps.get(n)) {
        app.session.view.piano.stamp = kind.to_string();
    }
    cell(8.0);
    // The view: what the pattern, or the notes the tools act on, take up; the key rows; the shading.
    let resp = caption_key(app, ui, &p, "piano.view", cell(42.0), "View", false, "View: zoom, keyboard range, key height, velocity shading");
    let (mut zoom, mut taller, mut shade, mut whole) = (None, None, false, false);
    egui::Popup::menu(&resp).show(|ui| {
        let mut item = |ui: &mut Ui, id: &str, label: &str| widgets::menu_item(app, ui, "piano.view", id, label, true);
        for (id, label, fit) in [("fit", "Zoom to pattern", true), ("selection", "Zoom to selection", false)] {
            if item(ui, id, label) {
                zoom = Some(fit);
            }
        }
        for (id, label, by) in [("taller", "Taller keys (Ctrl+Alt+scroll)", KEY_ZOOM), ("shorter", "Shorter keys", 1.0 / KEY_ZOOM)] {
            if item(ui, id, label) {
                taller = Some(by);
            }
        }
        shade = item(ui, "shade", if set.velocity_shade { "Velocity shading: on" } else { "Velocity shading: off" });
        whole = set.range.is_some() && item(ui, "clearRange", "Clear the time selection");
        keyboard_range_menu(app, ui);
    });
    if let Some(fit) = zoom {
        // The selection is the notes the tools act on: its span in time, and in keys.
        let picked: Vec<&Note> = app.note_targets().map_or_else(|| notes.iter().collect(), |targets| targets.iter().filter_map(|i| notes.get(*i)).collect());
        let ticks = |of: fn(&Note) -> u32| picked.iter().map(move |n| of(n));
        let (from, to) = match (fit, set.range.filter(|_| app.piano.selected.is_empty())) {
            (true, _) => (0, project.pattern_len(pattern)),
            (false, Some(range)) => range,
            (false, None) => {
                (ticks(|n| n.start).min().unwrap_or(0), ticks(|n| n.start.saturating_add(n.len)).max().unwrap_or_else(|| project.pattern_len(pattern)))
            }
        };
        let view = &mut app.piano;
        view.px_per_tick = ((grid.width() - 24.0) / to.saturating_sub(from).max(STEP) as f32).clamp(0.05, 8.0);
        view.scroll = (from as f32 - 12.0 / view.px_per_tick).max(0.0);
        let pitches = picked.iter().map(|n| f32::from(n.key));
        if let (false, Some(low), Some(high)) = (fit, pitches.clone().reduce(f32::min), pitches.reduce(f32::max)) {
            app.session.view.piano.keyboard_range = None;
            view.top_key = top_row(((low + high + grid.height() / free_h) / 2.0).round());
        }
    }
    let piano = &mut app.session.view.piano;
    if let Some(by) = taller {
        piano.keyboard_range = None;
        piano.key_height = (free_h * by).clamp(*KEY_HEIGHTS.start(), *KEY_HEIGHTS.end());
    }
    piano.velocity_shade ^= shade;
    if whole {
        piano.range = None;
    }
    let resp =
        caption_key(app, ui, &p, "piano.tools", cell(46.0), "Tools", false, "Note tools: they act on the selection, else the time selection, else every note");
    // The editors under the strip make room for its rows from the next frame on.
    if std::mem::replace(&mut app.piano.strip_rows, row + 1) != row + 1 {
        ui.ctx().request_repaint();
    }
    app.dock.tools_end(first_end + 2.0, bar.right());
    let scale = highlighted.map(|(kind, _)| (root, kind));
    let mut pick = None;
    egui::Popup::menu(&resp).show(|ui| pick = tools_menu(app, ui, tool_grid, scale));
    let tool = set.tool;
    // A key drawn or dragged to: on the highlighted scale, when notes snap to it.
    let in_key = |key: u8| match highlighted.filter(|_| set.snap_to_scale) {
        Some((_, tones)) => (low..=high).filter(|&k| in_scale(k, root, tones)).min_by_key(|&k| k.abs_diff(key)).unwrap_or(key),
        None => key,
    };

    // Rows and keyboard.
    let g = p.with_clip_rect(grid);
    let k = p.with_clip_rect(keys);
    g.rect_filled(grid, 0.0, t::GRID());
    let first_key = i32::from(key_of(grid.top()));
    let rows = (grid.height() / key_h).ceil() as i32 + 1;
    for row in 0..rows {
        let key = first_key - row;
        if !(i32::from(low)..=i32::from(high)).contains(&key) {
            continue;
        }
        let y = y_of(key as f32);
        if is_black(key) {
            g.rect_filled(Rect::from_min_max(pos2(grid.left(), y), pos2(grid.right(), y + key_h)), 0.0, t::GRID_BLACK_KEY());
        }
        // The highlighted scale tints its rows, the root's most.
        let in_key = highlighted.is_some_and(|(_, tones)| in_scale(key as u8, root, tones));
        if in_key {
            let strength = if key % 12 == i32::from(root) { 0.24 } else { 0.12 };
            g.rect_filled(Rect::from_min_max(pos2(grid.left(), y), pos2(grid.right(), y + key_h)), 0.0, t::ACCENT().gamma_multiply(strength));
        }
        let key_color = |sounding: bool, plain: Color32| {
            if sounding {
                t::ACCENT()
            } else if in_key {
                widgets::mix(plain, t::ACCENT(), 0.3)
            } else {
                plain
            }
        };
        if key % 12 == 0 {
            g.line_segment([pos2(grid.left(), y + key_h), pos2(grid.right(), y + key_h)], line(t::GRID_BAR()));
        }
        let key_rect = Rect::from_min_size(pos2(keys.left(), y), vec2(KEYS_W, key_h));
        let sounding = app.piano.previewing == Some((ch.id, key as u8)) || app.held.iter().any(|held| held.0 == key as u8 && held.1.id() == Some(ch.id));
        // White rows span the keyboard; black keys are shorter and sit on top, like the real thing.
        let white = key_rect.shrink2(vec2(0.0, row_gap * 0.5));
        k.rect_filled(white, 0.0, key_color(sounding && !is_black(key), WHITE_KEY));
        k.rect_filled(Rect::from_min_max(pos2(white.right() - 3.0, white.top()), white.max), 0.0, egui::Color32::from_black_alpha(40));
        // A key of a kit is a pad, whatever its colour on a piano: it shows the pad's name, whole.
        let pad = crate::pads::key_pad(&ch.plugin, key as u8).filter(|_| key_h >= 10.0);
        if is_black(key) && pad.is_none() {
            let black = Rect::from_min_size(white.min, vec2(KEYS_W * 0.62, white.height()));
            widgets::raised(&k, black, 1.0, key_color(sounding, BLACK_KEY), false);
        } else if is_black(key) {
            k.rect_filled(white, 0.0, key_color(sounding, WHITE_KEY));
        }
        // Every octave is named; with rows tall enough to read, every white key is.
        if pad.is_some() || key % 12 == 0 || (key_h >= 16.0 && !is_black(key)) {
            let name = pad.unwrap_or_else(|| key_name(key as u8));
            k.text(key_rect.right_center() - vec2(4.0, 0.0), Align2::RIGHT_CENTER, name, font((key_h - 4.0).clamp(8.0, 11.0)), t::TEXT_DARK());
        }
    }

    // Time lines and ruler.
    let r = p.with_clip_rect(ruler);
    r.rect_filled(ruler, 0.0, t::RULER());
    let bar = project.bar_ticks();
    // The lines of the snap grid, and every bar line: those on the grid strongest.
    let view = (scroll.max(0.0) as u32, (scroll + grid.width() / ppt).max(0.0) as u32);
    for (tick, mark) in crate::grid_marks(0, view, (bar, project.beat_ticks()), crate::drawn_grid(grid_step, adaptive, ppt)) {
        let x = x_of(tick as f32);
        let color = match mark {
            crate::Mark::Bar => t::GRID_BAR(),
            crate::Mark::Beat => t::GRID_LINE().gamma_multiply(0.8),
            crate::Mark::Sub => t::GRID_LINE(),
        };
        g.line_segment([pos2(x, grid.top()), pos2(x, grid.bottom())], line(color));
        if tick.is_multiple_of(bar) {
            r.text(pos2(x + 3.0, ruler.center().y), Align2::LEFT_CENTER, (tick / bar + 1).to_string(), font(10.0), t::TEXT());
        }
    }
    // The time selection, over the ruler and the rows.
    if let Some((from, to)) = set.range {
        let band = Rect::from_min_max(pos2(x_of(from as f32), ruler.top()), pos2(x_of(to as f32), grid.bottom())).intersect(ruler.union(grid));
        if band.is_positive() {
            p.rect_filled(band, 0.0, t::ACCENT().gamma_multiply(0.1));
            r.rect_filled(band, 0.0, t::ACCENT().gamma_multiply(0.3));
        }
    }
    // Where the pattern ends: its notes, rounded up to whole bars.
    let end = x_of(project.pattern_len(pattern) as f32);
    g.line_segment([pos2(end, grid.top()), pos2(end, grid.bottom())], Stroke::new(1.5, t::TEXT_DIM()));
    r.add(Shape::convex_polygon(
        vec![pos2(end, ruler.top() + 2.0), pos2(end - 8.0, ruler.top() + 6.5), pos2(end, ruler.top() + 11.0)],
        t::TEXT_DIM(),
        Stroke::NONE,
    ));
    r.line_segment([pos2(end, ruler.top() + 2.0), pos2(end, ruler.bottom())], Stroke::new(1.5, t::TEXT_DIM()));

    // Ghost notes (each with the channel it belongs to), then this channel's notes.
    let ghosts: Vec<(usize, &Note)> = pat
        .filter(|_| set.ghosts)
        .into_iter()
        .flat_map(|pat| {
            project
                .channels
                .iter()
                .enumerate()
                .filter(|(i, _)| *i != channel)
                .flat_map(|(i, c)| pat.notes.get(&c.id).into_iter().flatten().map(move |n| (i, n)))
        })
        .collect();
    // Notes scrolled out of the grid (by more than the shadow they cast) are neither painted nor
    // registered; their stems in the lane stay for as long as their starts are in sight.
    let pitch_visible = |n: &Note| (low..=high).contains(&n.key);
    let in_sight = |n: &Note| pitch_visible(n) && note_rect(n).expand(2.0).intersects(grid);
    let in_band = |n: &Note, band: Rect| pitch_visible(n) && note_rect(n).intersects(band);
    for (_, n) in ghosts.iter().filter(|(_, n)| in_sight(n)) {
        g.rect_filled(note_rect(n), 2.0, t::TEXT_DIM().gamma_multiply(0.22));
    }
    if app.piano.selected_in != (channel, pattern) {
        app.piano.selected.clear();
        app.piano.band_base = None;
        app.piano.selected_in = (channel, pattern);
    }
    app.piano.selected.retain(|i| *i < notes.len());
    // Looked up once per note drawn: a set keeps a large selection from making each frame quadratic.
    let chosen: std::collections::HashSet<usize> = app.piano.selected.iter().copied().collect();
    let color = t::rgb_of(ch.color).gamma_multiply(1.35);
    let v = p.with_clip_rect(lane);
    v.rect_filled(lane, 0.0, t::INSET());
    v.line_segment([lane.left_top(), lane.right_top()], line(t::BORDER()));
    // The lane shows one value per note as a stem: from the bottom, or from the centre line.
    let kind = app.piano.lane;
    let lane_y = |frac: f32| lane.bottom() - (lane.height() - 6.0) * frac;
    let rest = lane_y(if kind.bipolar() { 0.5 } else { 0.0 });
    if kind.bipolar() {
        v.line_segment([pos2(lane.left(), rest), pos2(lane.right(), rest)], line(t::GRID_LINE()));
    }
    // Notes under a resize or a stretch drag are only outlined where they are: their preview at
    // the length being dragged to is drawn over them below. They keep their automation ids all the while.
    let resize_group: Vec<usize> = match (app.piano.drag, &app.piano.stretching) {
        (Some(Drag::Resize { .. }), _) => app.piano.resizing.iter().map(|(j, _)| *j).collect(),
        (_, Some(stretch)) if stretch.within == (ch.id, pattern) => stretch.indexes.clone(),
        _ => Vec::new(),
    };
    for (i, n) in notes.iter().enumerate().filter(|(_, n)| in_sight(n)) {
        let nr = note_rect(n);
        app.register(&format!("piano.note{i}"), nr.intersect(grid));
        // A note of a kit goes by its pad's name, to the eye and to a screen reader.
        let name = || crate::pads::key_pad(&ch.plugin, n.key).unwrap_or_else(|| key_name(n.key));
        focus::item(app, ui, egui::Id::unique(("piano.note", i)), nr.intersect(grid), || {
            let porta = if n.porta { ", portamento" } else { "" };
            (format!("{}, {}{porta}", name(), focus::place(n.start, n.len, project.bar_ticks())), chosen.contains(&i))
        });
        if resize_group.contains(&i) {
            g.rect_stroke(nr, 3.0, line(color.gamma_multiply(0.4)), egui::StrokeKind::Inside);
            continue;
        }
        // Shaded, a note is as bright as it is loud.
        let fill = color.gamma_multiply(if set.velocity_shade { 0.4 + 0.6 * n.vel.clamp(0.0, 1.0) } else { 1.0 });
        // A muted note is hollow and dim, in the grid and in the lane.
        let ink = if n.muted { fill } else { t::TEXT_DARK() };
        if n.muted {
            g.rect_filled(nr, 3.0, fill.gamma_multiply(0.12));
            g.rect_stroke(nr, 3.0, line(fill.gamma_multiply(0.7)), egui::StrokeKind::Inside);
        } else {
            widgets::raised(&g, nr, 3.0, fill, false);
        }
        if chosen.contains(&i) {
            g.rect_stroke(nr, 3.0, Stroke::new(1.5, egui::Color32::WHITE), egui::StrokeKind::Inside);
        }
        let inside = g.with_clip_rect(nr.intersect(grid));
        // Named where there is room for the name.
        if nr.width() > 26.0 && key_h >= 10.0 {
            inside.text(nr.left_center() + vec2(3.0, 0.0), Align2::LEFT_CENTER, name(), font((key_h - 4.0).clamp(8.0, 11.0)), ink);
        }
        if n.slide {
            // A ramp at the note's end: this one bends the notes it meets.
            let (right, mid, s) = (nr.right() - 3.0, nr.center().y, 3.5);
            inside.add(Shape::convex_polygon(vec![pos2(right - 2.0 * s, mid + s), pos2(right, mid - s), pos2(right, mid + s)], ink, Stroke::NONE));
        }
        if n.porta {
            // A tab in the note's top corner where it starts: this one glides in from the note before.
            let (left, top, s) = (nr.left() + 1.0, nr.top() + 1.0, (key_h * 0.5).clamp(4.0, 7.0));
            inside.add(Shape::convex_polygon(vec![pos2(left, top), pos2(left + s, top), pos2(left, top + s)], ink, Stroke::NONE));
        }
    }
    let reach = lane.x_range().expand(4.0);
    v.extend(notes.iter().map(|n| (n, x_of(n.start as f32))).filter(|(_, x)| reach.contains(*x)).flat_map(|(n, x)| {
        let (top, stem) = (lane_y(kind.frac(n).clamp(0.0, 1.0)), color.gamma_multiply(if n.muted { 0.4 } else { 1.0 }));
        [Shape::line_segment([pos2(x, rest), pos2(x, top)], Stroke::new(2.0, stem)), Shape::circle_filled(pos2(x, top), 3.0, stem)]
    }));

    // Playhead (pattern mode: the pattern is what plays).
    if !app.session.song_mode && app.transport.playing {
        let x = x_of(app.transport.tick as f32);
        if x >= grid.left() {
            p.line_segment([pos2(x, ruler.top()), pos2(x, lane.bottom())], Stroke::new(1.0, t::PLAYHEAD()));
        }
    }

    // The ruler: a click places the step cursor (where step edit writes the next played note), a
    // drag selects a stretch of time.
    let hint =
        "Ruler: click to place the step-edit cursor, drag to select a stretch of time for the note tools and Select all. The flag marks the pattern's end";
    let ruler_resp = widgets::hit(app, ui, "piano.ruler", ruler, Sense::click_and_drag(), hint);
    let origin = ui.input(|i| i.pointer.press_origin());
    if let Some(pos) = ruler_resp.interact_pointer_pos() {
        if ruler_resp.clicked() {
            app.exec("options.stepEdit", json!({"at": nearest(pos.x)}));
            app.session.view.piano.range = None;
        } else if let Some(from) = origin.filter(|_| ruler_resp.dragged()) {
            let (a, b) = (nearest(from.x), nearest(pos.x));
            app.session.view.piano.range = (a != b).then_some((a.min(b), a.max(b)));
        }
    }
    let step_x = x_of(app.session.live.step as f32);
    if app.session.record.step_edit && step_x >= grid.left() {
        p.line_segment([pos2(step_x, ruler.top()), pos2(step_x, grid.bottom())], Stroke::new(2.0, t::RECORD()));
    }
    // The stretch handle, on the ruler where the selection ends: dragged, it scales the selected
    // notes' places and lengths alike from the earliest start, previewed see-through until it is
    // let go, as one undo step. Escape, a lost keyboard or the notes changing under it lets go.
    // With the keyboard on it, an arrow moves the end a grid step (with Ctrl a bar), a step each.
    let indexes: Vec<usize> = app.piano.selected.iter().copied().filter(|j| *j < notes.len()).collect();
    let selection: Vec<Note> = indexes.iter().filter_map(|&j| notes.get(j).cloned()).collect();
    let handle_end = app.piano.stretching.as_ref().and_then(|s| phrase_end(&s.held)).or_else(|| phrase_end(&selection));
    if let Some(end) = handle_end.filter(|end| app.piano.stretching.is_some() || ruler.x_range().contains(x_of(*end as f32))) {
        let hint = "Stretch handle: drag to stretch or squeeze the selected notes, their places and lengths alike, from the first one's start. Alt ignores \
                    snap; Left and Right move the end a grid step, with Ctrl a bar";
        let at = Rect::from_center_size(pos2(x_of(end as f32), ruler.center().y), vec2(12.0, RULER_H));
        let handle = widgets::hit(app, ui, "piano.stretch", at, Sense::drag(), hint);
        let beat = project.beat_ticks();
        widgets::access(app, ui, handle.id, |node| {
            node.set_role(egui::accesskit::Role::Slider);
            node.set_numeric_value(f64::from(end));
            node.set_numeric_value_step(f64::from(tool_grid));
            node.set_value(format!("Selection ends at {}", focus::beat_place(end, beat, bar)));
            node.add_action(egui::accesskit::Action::Increment);
            node.add_action(egui::accesskit::Action::Decrement);
        });
        if handle.hovered() || handle.dragged() {
            ui.ctx().set_cursor_icon(egui::CursorIcon::ResizeHorizontal);
        }
        if handle.drag_started() && !selection.is_empty() {
            let at = origin.map_or(at.center().x, |o| o.x);
            app.piano.stretching = Some(Stretch { within: (ch.id, pattern), list: notes.clone(), indexes: indexes.clone(), held: selection.clone(), at });
        }
        let live = channel_notes(&app.session.project, pattern, ch.id).map_or(&[][..], Vec::as_slice);
        let focused = ui.input(|i| i.focused);
        let lost = ui.input(|i| i.key_pressed(Key::Escape)) || !focused || !(handle.dragged() || handle.drag_stopped());
        let mut shown_end = end;
        if let Some(stretch) = app.piano.stretching.take().filter(|s| !lost && s.within == (ch.id, pattern) && s.list == live) {
            let pos = handle.interact_pointer_pos().or_else(|| ui.input(|i| i.pointer.interact_pos()));
            let to = pos.map(|pos| nearest(pos.x)).filter(|to| *to != nearest(stretch.at));
            let now = to.map_or_else(|| stretch.held.clone(), |to| stretched(&stretch.held, to, snap_to));
            for n in &now {
                preview(&g, note_rect(n), color);
            }
            shown_end = phrase_end(&now).unwrap_or(end);
            let x = x_of(shown_end as f32);
            g.line_segment([pos2(x, grid.top()), pos2(x, grid.bottom())], Stroke::new(2.0, t::ACCENT()));
            match to.filter(|_| handle.drag_stopped()) {
                Some(to) => commit_stretch(app, channel, &stretch.indexes, to, snap_to),
                None if !handle.drag_stopped() => app.piano.stretching = Some(stretch),
                None => {}
            }
        } else if !handle.dragged() && !handle.drag_stopped() && focused {
            // A press, a move and a release all in one frame is no drag to egui: it is a whole
            // stretch, from where it was pressed to where it was let go, with the Alt it was let go with.
            let whole = ui.input(|i| {
                let (mut press, mut whole) = (None, None);
                for e in &i.raw.events {
                    match e {
                        egui::Event::PointerButton { pos, button: PointerButton::Primary, pressed: true, .. } => press = Some(*pos).filter(|p| at.contains(*p)),
                        egui::Event::PointerButton { pos, button: PointerButton::Primary, pressed: false, modifiers } => {
                            whole = press.take().map(|from| (from, *pos, snap_with(modifiers.alt))).or(whole);
                        }
                        egui::Event::Key { key: Key::Escape, pressed: true, .. } => press = None,
                        _ => {}
                    }
                }
                whole
            });
            let mine = whole.filter(|(from, ..)| ui.ctx().layer_id_at(*from) == Some(ui.layer_id()));
            if let Some((_, to, step)) = mine.filter(|(from, to, step)| nearest_on(to.x, *step) != nearest_on(from.x, *step)) {
                commit_stretch(app, channel, &indexes, nearest_on(to.x, step), step);
            } else if let Some(by) = app.focus.nudge(ui, &handle).and_then(focus::Nudge::pixels) {
                let step = if ctrl { bar } else { tool_grid };
                let to = if by > 0.0 { end.saturating_add(step) } else { end.saturating_sub(step) };
                commit_stretch(app, channel, &indexes, to, tool_grid);
                // The end it went to stays in sight, and with it the handle the next key acts on.
                let tick = phrase_end(&stretched(&selection, to.min(MAX_TICK), tool_grid)).unwrap_or(end) as f32;
                let margin = (tool_grid as f32).min(grid.width() / ppt / 4.0);
                app.piano.scroll = app.piano.scroll.min(tick - margin).max(tick + margin - grid.width() / ppt).max(0.0);
            }
        }
        r.circle(pos2(x_of(shown_end as f32), ruler.center().y), 4.5, t::ACCENT(), Stroke::new(1.0, if handle.hovered() { t::TEXT() } else { t::TEXT_DARK() }));
    }

    // Keyboard: press to audition.
    let key_resp = widgets::hit(app, ui, "piano.keys", keys, Sense::drag(), "Keyboard: press to hear a note");
    let held_key = key_resp.interact_pointer_pos().filter(|_| key_resp.is_pointer_button_down_on()).map(|pos| ((channel, key_of(pos.y)), None));

    // Grid: what the pointer does depends on the tool; Ctrl+drag always selects.
    let hint = TOOLS.iter().find(|(t, ..)| *t == tool).map_or("", |(.., hint)| hint);
    let resp = widgets::hit(
        app,
        ui,
        "piano.grid",
        grid,
        Sense::click_and_drag(),
        &format!(
            "{hint}. Double-click or Alt+click a note for its properties, right-click it to delete it, right-click empty space for the note tools. Ctrl+drag selects, \
             Shift+click adds to the selection, Alt ignores snap. Ctrl+Up/Down moves the selection an octave, Shift+Up/Down a semitone, Shift+Left/Right a grid \
             step, Ctrl+Left/Right a bar"
        ),
    );
    // A MIDI file or a pattern dragged out of the browser lands in the pattern shown, for this
    // channel, its start on the grid line at or before the pointer.
    if app.drag.is_some()
        && ui.rect_contains_pointer(grid)
        && let Some(pos) = ui.ctx().pointer_latest_pos()
    {
        let at = snap(tick_of(pos.x), snap_to);
        if app.offer_drop(|payload| payload.on_piano(&project, channel, pattern, at)) {
            p.rect_stroke(grid.shrink(1.0), 2.0, Stroke::new(1.5, t::ACCENT()), egui::StrokeKind::Inside);
            p.with_clip_rect(grid).line_segment([pos2(x_of(at as f32), grid.top()), pos2(x_of(at as f32), grid.bottom())], Stroke::new(2.0, t::ACCENT()));
        }
    }
    // The grid is a drawing: a screen reader is told what is on it, and of each note in sight as an item of a list.
    widgets::access(app, ui, resp.id, |node| {
        let pattern = pat.map_or("no pattern", |pat| pat.name.as_str());
        node.set_label(format!("Piano roll, {} notes of {} in {pattern}, {} selected", notes.len(), ch.name, app.piano.selected.len()));
    });
    // The keyboard's cursor, while the grid has the keyboard: kept in sight, ringed in the focus
    // colour, and told to a screen reader as where it stands ("C5, bar 2 beat 3"), after what the
    // last key did ("Note added. C5, bar 2 beat 3, on a note 2 steps long").
    let bindings = if resp.has_focus() { grid_keys() } else { Vec::new() };
    let keys = app.focus.canvas_with(ui, &resp, bindings.iter().map(|(keys, ..)| *keys).collect());
    if !keys.is_empty() {
        keyboard(app, &keys, &bindings, (channel, ch.id, pattern), (tool_grid, bar));
        let (tick, pitch, view) = (app.piano.cursor.0 as f32, f32::from(app.piano.cursor.1), &mut app.piano);
        view.scroll = view.scroll.min(tick).max(tick + tool_grid as f32 - grid.width() / ppt).max(0.0);
        if app.session.view.piano.keyboard_range.is_none() || !(low..=high).contains(&view.cursor.1) {
            app.session.view.piano.keyboard_range = None;
            view.top_key = top_row(view.top_key.max(pitch).min(pitch + (grid.height() / free_h).floor() - 1.0));
        }
        ui.ctx().request_repaint();
    }
    if resp.has_focus() {
        let (tick, pitch) = app.piano.cursor;
        let top = y_of(f32::from(pitch));
        let at = Rect::from_min_max(pos2(x_of(tick as f32), top), pos2(x_of(tick.saturating_add(tool_grid) as f32), top + key_h));
        g.rect_stroke(at, 2.0, Stroke::new(2.0, t::FOCUS()), egui::StrokeKind::Inside);
        // (Worked out only when a screen reader or an agent asks.)
        let beat = project.beat_ticks();
        widgets::access(app, ui, resp.id, |node| node.set_value(cursor_value(app, (tick, pitch), beat, bar)));
    }
    let stamping = tool == Tool::Draw && !set.stamp.is_empty();
    let run_scale = highlighted.map_or("major", |(name, _)| name);
    // A drag of the delete tool, or of the right button with any tool, deletes every note the
    // pointer's path crosses until the button is let go: one undo step.
    // Whether a press sweeps goes by the keys held as it went down.
    let deleting = tool == Tool::Delete && !ctrl;
    let buttons: &[PointerButton] = if tool == Tool::Delete { &[PointerButton::Secondary, PointerButton::Primary] } else { &[PointerButton::Secondary] };
    for press in widgets::Sweep::presses_on(ui, &resp, buttons).into_iter().filter(|p| !p.modifiers.command && !resp.context_menu_opened()) {
        // A gesture of its own from the press on, before any drag is seen.
        app.gesture += 1;
        let key = app.drag_key("erase");
        app.piano.sweep.press(ui, press, key);
    }
    // The sweep takes the notes its path crossed this frame where the grid shows them, before any
    // click is acted on: a click its release makes was the sweep, and does nothing more.
    // Where notes overlap, the one on top is the one crossed. Each sweep goes by the notes as the
    // one before it in the frame left them.
    // A sweep's release is no click; another click of the same frame still is, and goes by the
    // notes as they were when it was let go.
    let (all_swept, click_at, right_at) = app.piano.sweep.take(ui, &resp);
    let (mut swept_off, mut took) = (false, false);
    for swept in all_swept {
        swept_off |= swept.done;
        let now = app.session.project.clone();
        let rects: Vec<Rect> =
            now.patterns.get(pattern).and_then(|pat| pat.notes.get(&ch.id)).into_iter().flatten().map(|n| note_rect(n).intersect(grid)).collect();
        let gone = widgets::swept_over(ui.ctx(), resp.layer_id, &swept.path, &rects);
        if !gone.is_empty() {
            took = true;
            app.piano.selected.clear();
            app.exec("note.removeMany", json!({"channel": channel, "indexes": gone, "drag": swept.key}));
        }
    }
    let (clicked, right_clicked) = (click_at.is_some(), right_at.is_some());
    // A click after a sweep in the same frame goes by the notes the sweep left, and the selection
    // it makes holds for them.
    let now = app.session.project.clone();
    if took {
        app.piano.held.keep(&now);
    }
    // Pointer gestures use the notes left by both the grid's keyboard edits and the sweep.
    let notes = channel_notes(&now, pattern, ch.id).unwrap_or(&no_notes);
    let note_at = |pos: Pos2| notes.iter().enumerate().rev().find(|(_, n)| note_rect(n).contains(pos));
    // Whether a slice at `tick` cuts `n` in two (a note that ends or starts there keeps its length).
    let cuts = |tick: u32, n: &Note| n.start < tick && tick < n.start.saturating_add(n.len);
    // Where a slice at `x` cuts: on the grid when that falls inside one of `crossed`, where the pointer is otherwise.
    let cut_at = |x: f32, crossed: &[&Note]| {
        let snapped = nearest(x);
        if crossed.iter().any(|n| cuts(snapped, n)) { snapped } else { tick_of(x) as u32 }
    };
    // A slice drawn from `from` to `to`: where it cuts, and the notes it cuts, those of every pitch between the two.
    let sliced = |from: Pos2, to: Pos2, notes: &[Note]| {
        let (a, b) = (key_of(from.y), key_of(to.y));
        let crossed: Vec<(usize, &Note)> = notes
            .iter()
            .enumerate()
            .filter(|(_, n)| {
                let top = y_of(f32::from(n.key));
                (a.min(b)..=a.max(b)).contains(&n.key) && top < grid.bottom() && top + key_h > grid.top()
            })
            .collect();
        let tick = cut_at(to.x, &crossed.iter().map(|(_, n)| *n).collect::<Vec<_>>());
        (tick, crossed.into_iter().filter(|(_, n)| cuts(tick, n)).map(|(i, _)| i).collect::<Vec<_>>())
    };
    // Pressed here, note `n` is resized rather than moved.
    let on_end = |pos: Pos2, n: &Note| pos.x > note_rect(n).right() - EDGE;
    // A ghost note that can be grabbed: unlocked, and with none of this channel's notes over it.
    let ghost_at = |pos: Pos2| ghosts.iter().rev().find(|(_, n)| !set.ghost_lock && note_at(pos).is_none() && note_rect(n).contains(pos)).map(|(i, _)| *i);
    // The pointer is the tool in hand; the delete tool while a sweep lasts. Over a note's right
    // edge a tool that resizes shows the left-right arrow (not with Ctrl, which selects), and a
    // resize already under way keeps it.
    if let Some(pos) = app.piano.sweep.at() {
        widgets::tool_cursor(ui, pos, Tool::Delete);
    } else if let Some(pos) = resp.hover_pos() {
        let resizing = matches!(app.piano.drag, Some(Drag::Resize { .. }));
        let edge = !ctrl && matches!(tool, Tool::Draw | Tool::Paint | Tool::Select) && note_at(pos).is_some_and(|(_, n)| on_end(pos, n));
        if resizing || edge {
            ui.ctx().set_cursor_icon(egui::CursorIcon::ResizeHorizontal);
        } else if ghost_at(pos).is_some() {
            ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
        } else if tool == Tool::Select {
            ui.ctx().set_cursor_icon(egui::CursorIcon::Crosshair);
        } else {
            widgets::tool_cursor(ui, pos, tool);
        }
        // What the stamp would lay down here, as ghosts under the pointer.
        if stamping && !ctrl && app.piano.drag.is_none() && note_at(pos).is_none() && ghost_at(pos).is_none() {
            let root = Note { start: snap(tick_of(pos.x), snap_to), len: app.piano.note_len, key: in_key(key_of(pos.y)), ..Note::default() };
            for n in stamped(&set.stamp, run_scale, &root).unwrap_or_default() {
                preview(&g, note_rect(&n), color);
            }
        }
    }
    // A click that closes the menu does nothing else.
    let menu_open = resp.context_menu_opened();
    // Held on a note's right edge, a drag across a grid line resizes however short it is: zoomed
    // out, a grid cell is narrower than a drag otherwise has to go. A resize under way is not
    // pressed again (by the drag that starts late, or by its release as a click).
    // The press is taken from the frame's own events, with the notes as they are then
    // ([`View::resize_list`]): a whole short gesture can come in one frame, after which there is no
    // press origin, and the resize must work on the notes that were pressed. Escape, or the notes
    // changing, before the pointer crosses a line lets go of the press, its release included.
    // The button's events are taken in order, each release with its own press: the release of
    // the press held before this frame, the press made in it, and that press's own release.
    let resizing = matches!(app.piano.drag, Some(Drag::Resize { .. }));
    let down = ui.input(|i| i.pointer.primary_down());
    // Escape goes with the press it comes during: the one held from before this frame (until its
    // release), or the one made in it (until its own).
    let (mut before, mut press_event, mut after) = (None, None, None);
    let (mut escaped_held, mut escaped_new) = (false, false);
    ui.input(|i| {
        for e in &i.raw.events {
            match e {
                egui::Event::PointerButton { pos, button: PointerButton::Primary, pressed, modifiers } => match (*pressed, press_event.is_some()) {
                    (true, _) => (press_event, after, escaped_new) = (Some((*pos, *modifiers)), None, false),
                    (false, true) => after = after.or(Some((*pos, *modifiers))),
                    (false, false) => before = before.or(Some((*pos, *modifiers))),
                },
                egui::Event::Key { key: Key::Escape, pressed: true, .. } => match (press_event.is_some(), before.is_some(), after.is_some()) {
                    (true, _, false) => escaped_new = true,
                    (false, false, _) => escaped_held = true,
                    _ => {}
                },
                _ => {}
            }
        }
    });
    let (ctx, layer) = (ui.ctx().clone(), ui.layer_id());
    // Remember the press even if the first move and the release will share a frame.
    let new_slice = press_event
        .filter(|(at, m)| {
            tool == Tool::Slice && !m.command && !menu_open && grid.contains(*at) && ctx.layer_id_at(*at) == Some(layer) && ghost_at(*at).is_none()
        })
        .map(|(origin, _)| Drag::Slice { origin, within: (ch.id, pattern) });
    // A press at `at` on the right edge of one of `list` (the channel's notes as the press finds
    // them), for a tool that resizes, and what it takes hold of with the selection `view` has.
    let edge_press_at = |at: Pos2, modifiers: Modifiers, list: &[Note], view: &View| {
        let mine = !menu_open && matches!(tool, Tool::Draw | Tool::Paint | Tool::Select) && grid.contains(at) && ctx.layer_id_at(at) == Some(layer);
        let (index, _) = list.iter().enumerate().rev().find(|(_, n)| note_rect(n).contains(at)).filter(|(_, n)| mine && on_end(at, n))?;
        let selected = view.pressed(index, modifiers.shift);
        let group = if selected.contains(&index) { selected.clone() } else { vec![index] };
        let (ctrl, shift) = (modifiers.command, modifiers.shift);
        Some(EdgePress { at, tick: tick_of(at.x), index, ctrl, shift, within: (channel, pattern), selected, group, notes: (ch.id, list.to_vec()) })
    };
    // An edge press let go at `to`, with the modifiers `up`, that resizes nothing: a selection box
    // when it was pressed with Ctrl and dragged, a click on its note otherwise, by the modifiers it
    // was let go with. Whether it asks for the note's properties.
    let max_click_dist = ctx.options(|o| o.input_options.max_click_dist);
    let settle = |view: &mut View, press: EdgePress, to: Pos2, up: Modifiers| {
        // It was pressed on a note: a click right after it on the same spot is its double-click.
        view.on_note = true;
        if press.ctrl && press.at.distance(to) > max_click_dist {
            // With Shift as well, the box keeps what was selected, as one held over frames does.
            let band = Rect::from_two_pos(press.at, to);
            let kept: HashSet<usize> = if press.shift { view.selected.iter().copied().collect() } else { HashSet::new() };
            view.selected = press.notes.1.iter().enumerate().filter(|(i, n)| kept.contains(i) || in_band(n, band)).map(|(i, _)| i).collect();
            false
        } else if up.command {
            // With Ctrl, a click on the note changes nothing.
            false
        } else if up.alt && !up.shift {
            // Alt asks about the note, or the selection it is in.
            view.selected = view.group(press.index);
            true
        } else {
            view.selected = view.pressed(press.index, up.shift);
            false
        }
    };
    let focused = ui.input(|i| i.focused);
    let same_press = |press: &EdgePress| press.within == (channel, pattern) && press.notes.0 == ch.id && press.notes.1 == *notes;
    // A press held on an edge and let go in this frame without resizing is done with first when
    // its release finishes a selection box (pressed with Ctrl and dragged, which egui may not have
    // reported as a drag if the first move came with the release), or when another press follows
    // it in the frame: that press is then taken as one of its own. Whether it crossed a line is
    // where it was let go: egui gives up a press's drag at its release, so a drag begun in this
    // frame is a later press's.
    let settled = if let (false, Some((to, up))) = (resizing, before)
        && let Some(press) = app.piano.edge_press.take_if(|press| {
            let step = snap_with(up.alt);
            let crossed = !press.ctrl && nearest_on(to.x, step) != nearest_tick(press.tick, step);
            let boxed = press.ctrl && press.at.distance(to) > max_click_dist;
            !escaped_held && focused && same_press(press) && !crossed && (boxed || press_event.is_some())
        }) {
        if settle(&mut app.piano, press, to, up) {
            pick = Some(Pick::Props(Some(asked_about(app, pattern, ch.id))));
        }
        true
    } else {
        false
    };
    // The frame's click, after that, was the settled press's: a press after it is a click only by
    // its own release, within the click distance of where it was pressed.
    let clicked = if settled { press_event.zip(after).is_some_and(|((at, _), (to, _))| at.distance(to) <= max_click_dist) } else { clicked };
    // A gesture held from before this frame (a resize, or a press waiting on an edge) is finished
    // first, with its own release. A press that follows it in the frame is taken after that,
    // below, on the notes as it left them.
    let deferred = press_event.filter(|_| resizing || app.piano.edge_press.is_some());
    if let Some((at, modifiers)) = press_event.filter(|_| deferred.is_none()) {
        // A new press: what the one before it let go of is done with.
        app.piano.resize_dropped = false;
        app.piano.edge_press = edge_press_at(at, modifiers, notes, &app.piano);
    }
    // The release of the press waiting on an edge, where it was let go and with which modifiers,
    // and whether Escape came during that press.
    let (released, escaped) = if press_event.is_some() && deferred.is_none() { (after, escaped_new) } else { (before, escaped_held) };
    if app.piano.edge_press.is_some() && !resizing {
        let same = app.piano.edge_press.as_ref().is_some_and(same_press);
        if escaped || !same || !focused {
            (app.piano.edge_press, app.piano.resize_dropped) = (None, true);
        }
    }
    // A release snaps by the Alt it was made with; the pointer while held, by the Alt held now.
    let step = released.map_or(snap_to, |(_, modifiers): (Pos2, Modifiers)| snap_with(modifiers.alt));
    let pointer = released.map(|(pos, _)| pos).or_else(|| resp.interact_pointer_pos()).or_else(|| ui.input(|i| i.pointer.interact_pos()));
    // A press let go in this frame goes by where it was let go: a drag begun in this frame is not
    // its own (egui gives up a press's drag at its release).
    let crossed = |press: &EdgePress| {
        let dragged = released.is_none() && resp.drag_started_by(PointerButton::Primary);
        !press.ctrl && (dragged || pointer.is_some_and(|pos| nearest_on(pos.x, step) != nearest_tick(press.tick, step)))
    };
    let edge_drag = !resizing && (down || released.is_some()) && app.piano.edge_press.as_ref().is_some_and(crossed);
    if let Some(press) = if edge_drag { app.piano.edge_press.take() } else { None } {
        app.piano.resizing = press.group.iter().filter_map(|&j| Some((j, press.notes.1.get(j)?.clone()))).collect();
        (app.piano.selected, app.piano.resize_list) = (press.selected, press.notes);
        app.piano.drag = Some(Drag::Resize { index: press.index, press_tick: press.tick, within: press.within });
    }
    // A press whose resize was let go of without a release (Escape) does nothing more, its release included.
    let primary_press = !menu_open && !resizing && !edge_drag && !app.piano.resize_dropped && (resp.drag_started_by(PointerButton::Primary) || clicked);
    // A press on an edge let go without crossing a line is a click on the note it pressed, where
    // it pressed it, however far the pointer went from there.
    let edge_click = app.piano.edge_press.as_ref().filter(|_| released.is_some()).map(|press| (press.at, press.index));
    let pressed_at = edge_click.map(|(at, _)| at).or(origin).or(resp.interact_pointer_pos()).filter(|_| primary_press);
    let key = app.drag_key("note");
    if let Some(origin) = pressed_at {
        // An edge click is on the note it pressed, wherever a scroll has taken it since (the notes
        // are as the press found them, or it was let go), and goes by the modifiers its release was
        // made with: they can change in the same frame.
        let on_note = match edge_click {
            Some((_, i)) => notes.get(i).map(|n| (i, n)),
            None => note_at(origin),
        };
        // A drag from a press waiting on an edge goes by the Ctrl it was pressed with: pressed with
        // Ctrl, it is a selection box even with Ctrl let go since.
        let (ctrl, shift, alt) = match edge_click.and(released) {
            Some((_, m)) => (m.command, m.shift, m.alt),
            None => (app.piano.edge_press.as_ref().map_or(ctrl, |press| press.ctrl), shift, alt),
        };
        // Alt+click, or the second click of a double-click, on a note opens its properties. The first
        // click of a double-click on empty space drew the note the second lands on: that one is not
        // asked about.
        let twice = std::mem::replace(&mut app.piano.on_note, on_note.is_some()) && resp.double_clicked();
        let asked = !ctrl && !shift && (twice || alt && clicked);
        match (tool, on_note) {
            _ if ctrl => {
                if resp.drag_started() {
                    // With Shift too, the band adds to the selection instead of replacing it.
                    app.piano.band_base = shift.then(|| {
                        let mut held = Held::default();
                        held.keep(&now);
                        (app.piano.selected.iter().copied().collect(), held)
                    });
                    app.piano.drag = Some(Drag::Select { origin });
                    // The box is the press's gesture now: its release is no edge click, and a
                    // press after it is taken as a press of its own.
                    app.piano.edge_press = None;
                }
            }
            (Tool::Draw | Tool::Paint | Tool::Select, Some((i, _))) if asked => {
                app.piano.selected = app.piano.group(i);
                pick = Some(Pick::Props(Some(asked_about(app, pattern, ch.id))));
            }
            _ if on_note.is_none() && ghost_at(origin).is_some() => drop(app.exec("channel.select", json!({"channel": ghost_at(origin)}))),
            (Tool::Select, None) => {
                if resp.drag_started() {
                    app.piano.band_base = None;
                    app.piano.drag = Some(Drag::Select { origin });
                } else {
                    app.piano.selected.clear();
                }
            }
            // Delete and slice are handled with the pointer gestures below.
            (Tool::Delete | Tool::Slice, _) | (Tool::Mute, None) => {}
            // A selected note takes the selection with it.
            (Tool::Mute, Some((i, _))) => {
                app.exec("note.mute", json!({"channel": channel, "indexes": app.piano.group(i)}));
            }
            (_, Some((i, n))) => {
                app.piano.selected = app.piano.pressed(i, shift);
                if resp.drag_started() {
                    app.piano.drag = Some(if on_end(origin, n) {
                        app.piano.resizing = app.piano.group(i).into_iter().filter_map(|j| Some((j, notes.get(j)?.clone()))).collect();
                        app.piano.resize_list = (ch.id, notes.clone());
                        Drag::Resize { index: i, press_tick: tick_of(origin.x), within: (channel, pattern) }
                    } else {
                        Drag::Move { index: i, grab: tick_of(origin.x) - n.start as f32 }
                    });
                }
            }
            (_, None) => {
                let (start, pitch) = (snap(tick_of(origin.x), snap_to), in_key(key_of(origin.y)));
                let painting = tool == Tool::Paint && resp.drag_started();
                let mut params = json!({"channel": channel, "start": start, "key": pitch, "len": app.piano.note_len, "slide": set.slide, "porta": set.porta});
                if painting {
                    // The whole run is one undo step.
                    params["drag"] = json!(key);
                }
                // A stamp is one undo step too, and stays selected so a drag moves all of it.
                let added = if stamping {
                    (params["kind"], params["scale"]) = (json!(set.stamp), json!(run_scale));
                    app.piano.selected = app.exec("note.stamp", params).map(|made| indexes_of(&made)).unwrap_or_default();
                    app.piano.selected.first().copied()
                } else {
                    app.piano.selected.clear();
                    app.exec("note.add", params).and_then(|v| v["index"].as_u64()).map(|i| i as usize)
                };
                if resp.drag_started() {
                    app.piano.drag = if painting {
                        Some(Drag::Paint { origin: start, lo: 0, hi: 0 })
                    } else {
                        added.map(|index| Drag::Move { index, grab: tick_of(origin.x) - start as f32 })
                    };
                }
            }
        }
    }
    if let Some((i, _)) = pressed_at.filter(|_| deleting && clicked).and_then(note_at) {
        app.piano.selected.clear();
        app.exec("note.remove", json!({"channel": channel, "index": i}));
    }
    // The note that sounds while the pointer is held, and how hard: a note's own velocity.
    let mut held_note = None;
    if let (Some(drag), Some(pos)) = (app.piano.drag, resp.interact_pointer_pos().filter(|_| resp.dragged())) {
        match drag {
            Drag::Move { index, grab } => {
                let (start, pitch) = (snap(tick_of(pos.x) - grab + snap_to as f32 / 2.0, snap_to), in_key(key_of(pos.y)));
                held_note = Some(((channel, pitch), notes.get(index).map(|n| n.vel)));
                let group = app.piano.selected.clone();
                match notes.get(index) {
                    // A selected note drags the whole selection by the same amount.
                    Some(n) if group.len() > 1 && group.contains(&index) => {
                        let (dstart, dkey) = (i64::from(start) - i64::from(n.start), i64::from(pitch) - i64::from(n.key));
                        if dstart != 0 || dkey != 0 {
                            app.exec("note.edit", json!({"channel": channel, "indexes": group, "dstart": dstart, "dkey": dkey, "drag": key}));
                        }
                    }
                    _ => {
                        app.exec("note.set", json!({"channel": channel, "index": index, "start": start, "key": pitch, "drag": key}));
                    }
                }
            }
            // Previewed (and committed) below, on the frame it is let go too.
            Drag::Resize { .. } => {}
            Drag::Select { origin } => {
                let band = Rect::from_two_pos(origin, pos);
                g.rect_filled(band, 2.0, t::ACCENT().gamma_multiply(0.15));
                g.rect_stroke(band, 2.0, line(t::ACCENT()), egui::StrokeKind::Inside);
                let base = &mut app.piano.band_base;
                if base.as_mut().is_some_and(|(_, held)| held.stale(&now, same_notes)) {
                    *base = None;
                }
                app.piano.selected = notes
                    .iter()
                    .enumerate()
                    .filter(|(i, n)| base.as_ref().is_some_and(|(indexes, _)| indexes.contains(i)) || in_band(n, band))
                    .map(|(i, _)| i)
                    .collect();
            }
            Drag::Paint { origin, mut lo, mut hi } => {
                // One note per note length (or grid step, when that is longer), at the pointer's pitch.
                let (len, pitch) = (app.piano.note_len, in_key(key_of(pos.y)));
                let step = i64::from(len.max(snap_to).max(1));
                let reached = ((tick_of(pos.x) - origin as f32) / step as f32).floor() as i64;
                held_note = Some(((channel, pitch), None));
                for _ in 0..PAINT_BURST {
                    let at = if reached > hi {
                        hi += 1;
                        hi
                    } else if reached < lo {
                        lo -= 1;
                        lo
                    } else {
                        break;
                    };
                    let start = i64::from(origin).saturating_add(at.saturating_mul(step));
                    if start >= 0 {
                        app.exec(
                            "note.add",
                            json!({"channel": channel, "start": start, "key": pitch, "len": len, "slide": set.slide, "porta": set.porta, "drag": key}),
                        );
                    }
                }
                app.piano.drag = Some(Drag::Paint { origin, lo, hi });
            }
            Drag::Slice { origin, .. } => {
                let x = x_of(sliced(origin, pos, notes).0 as f32);
                g.line_segment([pos2(x, origin.y), pos2(x, pos.y)], Stroke::new(2.0, color));
            }
        }
    } else if !ctrl
        && matches!(tool, Tool::Draw | Tool::Paint | Tool::Select)
        && resp.is_pointer_button_down_on()
        && let Some(pos) = resp.interact_pointer_pos()
        && ui.input(|i| i.pointer.primary_down())
    {
        // A note under the pointer sounds as it is; the tools that draw sound the key they are on.
        held_note = match note_at(pos) {
            Some((_, n)) => Some(((channel, n.key), Some(n.vel))),
            None => (tool != Tool::Select).then(|| ((channel, in_key(key_of(pos.y))), None)),
        };
    }
    let on_note = right_at.and_then(note_at).map(|(i, _)| i);
    if let Some(i) = on_note {
        // Right-clicking one of several selected notes deletes them all.
        let group = app.piano.group(i);
        app.piano.selected.clear();
        app.exec("note.removeMany", json!({"channel": channel, "indexes": group}));
    }

    // Note tools: a right-click on empty space opens them too.
    let open = if right_clicked {
        Some(egui::SetOpenCommand::Bool(on_note.is_none()))
    } else if clicked || swept_off {
        Some(egui::SetOpenCommand::Bool(false))
    } else {
        None
    };
    egui::Popup::context_menu(&resp).open_memory(open).show(|ui| pick = tools_menu(app, ui, tool_grid, scale).or(pick.take()));

    if ui.rect_contains_pointer(rect) && !ui.ctx().text_edit_focused() {
        let pressed = |modifiers: Modifiers, key: Key| ui.input_mut(|i| i.consume_key(modifiers, key));
        // (While the grid has the keyboard, deleting is its command's, by whatever key that is bound to.)
        if !resp.has_focus() && (pressed(Modifiers::NONE, Key::Delete) || pressed(Modifiers::NONE, Key::Backspace)) {
            let group = std::mem::take(&mut app.piano.selected);
            if !group.is_empty() && app.exec("note.removeMany", json!({"channel": channel, "indexes": &group})).is_some() {
                // Properties a click asked for in this frame follows its notes by place: the
                // removed ones are gone (an identical note moved into a removed one's place is not
                // it), and those after them move down.
                if let Some(Pick::Props(Some(asked))) = &mut pick
                    && (asked.channel, asked.pattern) == (ch.id, pattern)
                {
                    asked.notes.retain(|(i, _)| !group.contains(i));
                    for (i, _) in &mut asked.notes {
                        *i -= group.iter().filter(|&&g| g < *i).count();
                    }
                }
            }
        }
        let on_grid = || json!({"grid": tool_grid});
        // Ctrl moves by an octave or a bar, Shift by a semitone or a grid step.
        let nudges = [(Modifiers::SHIFT, i64::from(snap_to)), (Modifiers::COMMAND, i64::from(bar))];
        let moves = nudges
            .into_iter()
            .flat_map(|(modifiers, by)| [(modifiers, Key::ArrowLeft, json!({"dstart": -by})), (modifiers, Key::ArrowRight, json!({"dstart": by}))]);
        // Ctrl+Shift rotates a grid step round the pattern, as on the grid with the keyboard. Tried
        // first: plain Ctrl's keys would take it too.
        let keyed = ROTATE
            .into_iter()
            .map(|(key, way)| (Modifiers::COMMAND | Modifiers::SHIFT, key, Pick::Rotate(way * i64::from(tool_grid))))
            .chain(TRANSPOSE.into_iter().map(|(modifiers, key, semitones, ..)| (modifiers, key, Pick::Run("note.transpose", json!({"semitones": semitones})))))
            .chain(moves.map(|(modifiers, key, by)| (modifiers, key, Pick::Run("note.edit", by))))
            .chain([
                (Modifiers::COMMAND, Key::A, Pick::SelectAll),
                (Modifiers::COMMAND, Key::I, Pick::Invert),
                (Modifiers::COMMAND, Key::Q, Pick::Run("note.quantize", on_grid())),
                (Modifiers::COMMAND, Key::L, Pick::Run("note.legato", json!({}))),
                (Modifiers::COMMAND, Key::U, Pick::Run("note.chop", on_grid())),
                (Modifiers::ALT, Key::R, Pick::Dialog("randomize")),
                (Modifiers::ALT, Key::W, Pick::Dialog("claw")),
                (Modifiers::ALT, Key::F, Pick::Dialog("flam")),
            ]);
        let arrow = |key: &Key| matches!(key, Key::ArrowLeft | Key::ArrowRight | Key::ArrowUp | Key::ArrowDown);
        for (modifiers, key, picked) in keyed.filter(|(_, key, _)| !(stretch_keys && arrow(key))) {
            if pressed(modifiers, key) {
                pick = Some(picked);
            }
        }
    }
    // A resize only previews while it is held: the note grabbed, and every other selected note,
    // drawn see-through at the length the grid line under the pointer gives it. Letting go of the
    // button commits those lengths, unless that is the grid line the press was on. It works on
    // the notes it took hold of: should they change under it (a key deleted them, the roll
    // switched channel or pattern) or the window lose the keyboard, it lets go with no change,
    // as it does on Escape (also one that comes with the release). The notes are checked as the
    // project is now, after the keys of this frame (the grid's, and Delete over the roll above),
    // and all of them: a note that took a deleted one's place shifts the indexes even when it is
    // the same.
    if let Some(Drag::Resize { index, press_tick, within }) = app.piano.drag {
        let session = &app.session;
        let (id, list) = &app.piano.resize_list;
        let live =
            session.project.channels.get(session.channel).filter(|c| c.id == *id).and_then(|_| session.project.patterns.get(session.pattern)?.notes.get(id));
        let intact = within == (channel, pattern) && (session.channel, session.pattern) == within && live.map_or(&[][..], Vec::as_slice) == list.as_slice();
        // Where the button was let go and with which Alt, when it was (the release of the press
        // held before this frame, for a resize already under way): the pointer and the keys can
        // move on in the same frame.
        let release = if resizing { before } else { released };
        let step = release.map_or(snap_to, |(_, modifiers): (Pos2, Modifiers)| snap_with(modifiers.alt));
        let at = release.map(|(pos, _)| pos).or_else(|| resp.interact_pointer_pos()).or_else(|| ui.input(|i| i.pointer.interact_pos()));
        match at.filter(|_| intact && !escaped && ui.input(|i| i.focused)) {
            None => {
                app.piano.drag = None;
                app.piano.resize_dropped = true;
            }
            Some(pos) => {
                let moved = nearest_on(pos.x, step) != nearest_tick(press_tick, step);
                let lengths = if moved {
                    resized(&app.piano.resizing, index, nearest_on(pos.x, step), step).1
                } else {
                    app.piano.resizing.iter().map(|(j, n)| (*j, n.len)).collect()
                };
                // Only the notes in sight are drawn: a large selection reaches far off the grid.
                for ((j, n), (_, len)) in app.piano.resizing.iter().zip(&lengths) {
                    let shown = Note { len: *len, ..n.clone() };
                    if !in_sight(&shown) {
                        continue;
                    }
                    preview(&g, note_rect(&shown), color);
                    if *j == index {
                        let (x, top) = (x_of(n.start.saturating_add(*len) as f32), y_of(f32::from(n.key)));
                        g.line_segment([pos2(x, top), pos2(x, top + key_h)], Stroke::new(2.0, color));
                    }
                }
                if moved && release.is_some() {
                    let held = app.piano.resizing.clone();
                    commit_resize(app, channel, &held, index, nearest_on(pos.x, step), step);
                }
                // Let go, it is over, even should a new press have come in the same frame.
                if release.is_some() {
                    app.piano.drag = None;
                }
            }
        }
    }
    // A drag ends when it is let go, and also when the grid stops being dragged without that
    // (the window lost the pointer): none is left half done. A resize lasts as long as the press,
    // since it can begin before the pointer has gone far enough to be dragging.
    let held_slice = app.piano.drag.take_if(|d| matches!(d, Drag::Slice { .. }));
    let held =
        resp.dragged() || matches!(app.piano.drag, Some(Drag::Resize { .. })) && resp.is_pointer_button_down_on() && ui.input(|i| i.pointer.primary_down());
    if resp.drag_stopped() || !held {
        app.piano.band_base = None;
        app.piano.drag = None;
    }
    // Pair each slice with its own primary release. Resolve its indexes after this frame's
    // keyboard edits, which may have removed a note before the chord in storage order.
    for (slice, release, cancelled) in [(held_slice, before, escaped_held), (new_slice, after, escaped_new)] {
        let Some(Drag::Slice { origin, within }) = slice else { continue };
        let session = &app.session;
        if cancelled
            || tool != Tool::Slice
            || !ui.input(|i| i.focused)
            || session.project.channels.get(session.channel).map(|c| (c.id, session.pattern)) != Some(within)
        {
            continue;
        }
        let Some((to, _)) = release else {
            if down {
                app.piano.drag = slice;
            }
            continue;
        };
        let live = channel_notes(&session.project, within.1, within.0).map_or(&[][..], Vec::as_slice);
        let (tick, indexes) = if resp.drag_stopped_by(PointerButton::Primary) || origin.distance(to) > ctx.options(|o| o.input_options.max_click_dist) {
            sliced(origin, to, live)
        } else if resp.clicked()
            && let Some((i, n)) = live.iter().enumerate().rev().find(|(_, n)| note_rect(n).contains(origin))
        {
            (cut_at(origin.x, &[n]), vec![i])
        } else {
            continue;
        };
        if !indexes.is_empty() {
            app.exec("note.slice", json!({"channel": session.channel, "indexes": indexes, "tick": tick}));
        }
    }
    // The press is over once its release has been dealt with.
    if !down {
        (app.piano.edge_press, app.piano.resize_dropped) = (None, false);
    }
    // The press that came after a gesture finished in this frame, on the notes as that left them.
    // Let go in this frame too, it is done with here: a resize when its release crossed a grid
    // line, a click on its note otherwise. Still held, it waits for the frames to come.
    if let Some((at, modifiers)) = deferred {
        let session = &app.session;
        let live = session.project.patterns.get(pattern).and_then(|p| p.notes.get(&ch.id)).filter(|_| (session.channel, session.pattern) == (channel, pattern));
        let press = live.and_then(|list| edge_press_at(at, modifiers, list, &app.piano));
        // Escape during it, or a window without the keyboard, lets go of it as of any resize,
        // and of the rest of it while it is still held.
        let lost = escaped_new || !focused;
        app.piano.resize_dropped = press.is_some() && lost && after.is_none();
        match (press, after) {
            (Some(_), Some(_)) if lost => {}
            (Some(press), Some((to, up))) => {
                let step = snap_with(up.alt);
                let crossed = nearest_on(to.x, step) != nearest_tick(press.tick, step);
                if crossed && !press.ctrl {
                    let held: Vec<(usize, Note)> = press.group.iter().filter_map(|&j| Some((j, press.notes.1.get(j)?.clone()))).collect();
                    app.piano.selected = press.selected;
                    commit_resize(app, channel, &held, press.index, nearest_on(to.x, step), step);
                } else if settle(&mut app.piano, press, to, up) {
                    // A selection box or a click, as one held over frames makes.
                    pick = Some(Pick::Props(Some(asked_about(app, pattern, ch.id))));
                }
            }
            (press, _) => app.piano.edge_press = press.filter(|_| down && !lost),
        }
    }
    if !matches!(app.piano.drag, Some(Drag::Resize { .. })) {
        app.piano.resizing.clear();
        app.piano.resize_list = (0, Vec::new());
    }
    let (note, vel) = held_key.or(held_note).unzip();
    app.preview(note, vel.flatten());

    // Lane: its corner key picks what it edits and opens the level tools; drag near a note's stem to set that.
    let (label, name) = kind.names();
    let corner = Rect::from_min_size(pos2(rect.left() + 4.0, lane.top() + 4.0), vec2(KEYS_W - 8.0, 18.0));
    let resp =
        widgets::strip_button(app, ui, &p, "piano.lane.kind", corner, None, false, "What the lane's stems edit, and the tools that shape it: an LFO, scaling");
    p.text(corner.center(), Align2::CENTER_CENTER, label, font(10.5), t::TEXT());
    let mut shown = None;
    egui::Popup::menu(&resp).show(|ui| {
        for l in Lane::ALL {
            let (label, name) = l.names();
            if menu_item(app, ui, &format!("lane.{name}"), label) {
                shown = Some(l);
            }
        }
        ui.separator();
        for id in ["lfo", "scaleLevels"] {
            pick = dialog_item(app, ui, id, "").or(pick.take());
        }
    });
    app.piano.lane = shown.unwrap_or(kind);
    let resp = widgets::hit(
        app,
        ui,
        "piano.lane",
        lane,
        Sense::click_and_drag(),
        &format!("{label}: drag a note's handle up or down, Shift+drag across notes to give them all one value"),
    );
    // The lane's value at height `y`. Near the centre line, pan and pitch settle on it.
    let frac_at = |y: f32| {
        let frac = ((lane.bottom() - y) / (lane.height() - 6.0)).clamp(0.0, 1.0);
        if kind.bipolar() && (frac - 0.5).abs() < 0.05 { 0.5 } else { frac }
    };
    // Pressed with Shift, a drag sweeps: every note whose handle its path crosses, up to where it
    // is let go, takes the value where the press landed, all in one undo step.
    for press in widgets::Sweep::presses_on(ui, &resp, &[PointerButton::Primary]) {
        app.piano.lane_shift = press.modifiers.shift;
        if press.modifiers.shift {
            app.gesture += 1;
            app.piano.lane_level = frac_at(press.at.y);
            let key = app.drag_key(name);
            app.piano.lane_sweep.press(ui, press, key);
        }
    }
    // A sweep's release is no click: only the click `take` tells of edits a single note.
    let (all_swept, click_at, _) = app.piano.lane_sweep.take(ui, &resp);
    let clicked = click_at.is_some();
    // The stretch of `a`..`b` the pointer spent in the lane's height, as the span of x it covered there.
    let in_lane = |&(a, b): &(Pos2, Pos2)| {
        let dy = b.y - a.y;
        let (from, to) = if dy == 0.0 {
            if !lane.y_range().contains(a.y) {
                return None;
            }
            (0.0, 1.0)
        } else {
            let (top, bottom) = ((lane.top() - a.y) / dy, (lane.bottom() - a.y) / dy);
            (top.min(bottom).max(0.0), top.max(bottom).min(1.0))
        };
        let x = |t: f32| a.x + (b.x - a.x) * t;
        (from <= to).then(|| x(from).min(x(to))..=x(from).max(x(to)))
    };
    for swept in all_swept {
        // Only stems the lane shows, crossed while the pointer was in it: none scrolled behind the
        // keyboard, none passed over in the grid above.
        let spans: Vec<_> = swept.path.iter().filter_map(in_lane).collect();
        let crossed = |n: &Note| {
            let x = x_of(n.start as f32);
            lane.x_range().contains(x) && spans.iter().any(|span| span.contains(&x))
        };
        let indexes: Vec<usize> = notes.iter().enumerate().filter(|(_, n)| crossed(n)).map(|(i, _)| i).collect();
        if !indexes.is_empty() {
            app.exec("note.props", json!({"channel": channel, "indexes": indexes, name: kind.level(app.piano.lane_level), "drag": swept.key}));
        }
    }
    // The note a press edits is picked as it lands and kept for the drag. The notes of a chord
    // share a start: of those, the selected one, else the one whose handle is nearest the pointer.
    // It is picked where the pointer went down, however far it has moved by the time the drag is
    // known; where the pointer is now sets the value. A drag pressed with Shift is a sweep instead.
    let pressed = resp.interact_pointer_pos().filter(|_| clicked || resp.dragged() && !app.piano.lane_shift);
    let origin = ui.input(|i| i.pointer.press_origin());
    if let Some(pos) = pressed.filter(|_| clicked || resp.drag_started() || app.piano.lane_note.is_none()).map(|now| origin.unwrap_or(now)) {
        let near = |n: &Note| (x_of(n.start as f32) - pos.x).abs();
        let closest = notes.iter().map(near).filter(|d| *d < 10.0).min_by(f32::total_cmp);
        let selected = &app.piano.selected;
        app.piano.lane_note = closest.and_then(|closest| {
            let rank = |i: usize, n: &Note| (!selected.contains(&i), (lane_y(kind.frac(n).clamp(0.0, 1.0)) - pos.y).abs());
            notes
                .iter()
                .enumerate()
                .filter(|(_, n)| near(n) <= closest + 0.5)
                .map(|(i, n)| (i, rank(i, n)))
                .min_by(|a, b| a.1.0.cmp(&b.1.0).then(a.1.1.total_cmp(&b.1.1)))
                .map(|(i, _)| i)
        });
    }
    if let Some(pos) = pressed
        && let Some(i) = app.piano.lane_note.filter(|i| *i < notes.len())
    {
        let (command, mut params) = kind.set(i, frac_at(pos.y));
        params["channel"] = json!(channel);
        // One undo step per drag.
        params["drag"] = json!(app.drag_key(name));
        app.exec(command, params);
    }
    if !resp.dragged() {
        app.piano.lane_note = None;
    }

    match pick {
        Some(Pick::Run(command, params)) => drop(app.note_tool(command, params)),
        Some(Pick::Rotate(by)) => app.rotate_notes(by),
        Some(Pick::Time(command, params)) => {
            if app.exec(command, params).and_then(|result| result["removed"].as_u64()).unwrap_or(0) > 0 {
                app.piano.selected.clear();
            }
        }
        // A dialog opens on the grid in use and on the level the lane shows, where its tool has those.
        Some(Pick::Dialog(id)) => pianotools::open(app, id, &json!({"grid": tool_grid, "len": tool_grid, "field": name})),
        Some(Pick::ExportMidi) => crate::export::piano_score(app),
        // The notes as this frame left them: a resize let go in it has changed their lengths.
        Some(Pick::Props(None)) => {
            let live = channel_notes(&app.session.project, pattern, ch.id).cloned().unwrap_or_default();
            open_props(app, ch.id, pattern, &live);
        }
        // A click that asked about notes has them, in its channel, for the dialog to act on,
        // whatever a click after it in the frame did: a Draw click clears the selection, a click on
        // a ghost selects the ghost's channel. Those of them still in their places (a note drawn
        // since is added after them); with none left (Delete took them), nothing is asked about, as
        // the dialog's Apply would act on every note.
        Some(Pick::Props(Some(asked))) => {
            let session = &app.session;
            let place = session.project.channels.iter().position(|c| c.id == asked.channel).filter(|_| session.pattern == asked.pattern);
            let live = channel_notes(&session.project, asked.pattern, asked.channel).cloned().unwrap_or_default();
            let kept: Vec<usize> = asked.notes.into_iter().filter(|(i, n)| live.get(*i) == Some(n)).map(|(i, _)| i).collect();
            if let Some(place) = place.filter(|_| !kept.is_empty()) {
                if app.session.channel != place {
                    app.exec("channel.select", json!({"channel": place}));
                }
                app.piano.select(kept, &app.session.project);
                open_props(app, asked.channel, asked.pattern, &live);
                // A press made after the click in its frame and still held is given up, as Escape
                // gives up a resize: dragged on, it would move the selection Properties acts on.
                if down {
                    (app.piano.edge_press, app.piano.drag, app.piano.band_base, app.piano.resize_dropped) = (None, None, None, true);
                    app.piano.resizing.clear();
                    app.piano.resize_list = (0, Vec::new());
                }
            }
        }
        // With a time selection, all is all of it.
        Some(Pick::SelectAll) => app.piano.selected = set.range.map_or_else(|| (0..notes.len()).collect(), |range| in_range(notes, range)),
        Some(Pick::Stacked) => app.piano.selected = app.exec("note.stacked", json!({})).map(|found| indexes_of(&found)).unwrap_or_default(),
        Some(Pick::Invert) => app.piano.selected = (0..notes.len()).filter(|i| !app.piano.selected.contains(i)).collect(),
        None => {}
    }

    if rect.contains(ui.input(|i| i.pointer.hover_pos()).unwrap_or(Pos2::ZERO)) && ui.rect_contains_pointer(rect) {
        let (delta, zoom) = ui.input(|i| (i.smooth_scroll_delta, i.zoom_delta()));
        // Ctrl+scroll zooms in time; with Alt as well, the height of the key rows.
        if zoom != 1.0 && alt {
            app.session.view.piano.keyboard_range = None;
            app.session.view.piano.key_height = (free_h * zoom).clamp(*KEY_HEIGHTS.start(), *KEY_HEIGHTS.end());
        } else if zoom != 1.0 {
            app.piano.px_per_tick = (app.piano.px_per_tick * zoom).clamp(0.05, 8.0);
        }
        let view = &mut app.piano;
        view.scroll = (view.scroll - delta.x / ppt).max(0.0);
        if delta.y != 0.0 {
            app.session.view.piano.keyboard_range = None;
        }
        if app.session.view.piano.keyboard_range.is_none() {
            view.top_key = top_row(view.top_key + delta.y / free_h);
        }
    }
}

#[cfg(test)]
mod tests {
    use egui_kittest::Harness;
    use egui_kittest::kittest::Queryable;
    use loopcraft_engine::views::Snap;
    use loopcraft_engine::{Session, View};

    use super::*;

    #[test]
    fn a_preview_and_a_snapped_midi_key_release_independently() {
        use loopcraft_engine::pianoroll::InputSource;
        for midi_first in [false, true] {
            let mut app = LoopcraftApp::new(Session::default());
            app.exec("channel.add", json!({"kind": "triple-osc", "at": 0}));
            app.exec("channel.select", json!({"channel": 0}));
            app.exec("piano.scale", json!({"scale": "major", "midi": true}));
            app.exec("transport.record", json!({"on": true}));
            app.recording = true;
            app.transport = crate::Transport { playing: true, tick: 0.0 };
            app.record_pass();
            let midi = InputSource::Midi("Keys".into(), 0);
            app.input_key(midi.clone(), 66, true, Some(0.8));
            app.preview(Some((0, 65)), None);
            assert_eq!(app.session.with_renderer(|r| r.voice_count()), 2);
            for release_midi in [midi_first, !midi_first] {
                app.transport.tick += 48.0;
                if release_midi {
                    app.input_key(midi.clone(), 66, false, None);
                } else {
                    app.preview(None, None);
                }
                let voices = app.session.with_renderer(|r| {
                    let mut buffer = vec![0.0; 9600];
                    for _ in 0..20 {
                        r.render(&mut buffer);
                    }
                    r.voice_count()
                });
                assert_eq!(voices, usize::from(release_midi == midi_first));
            }
            let id = app.session.project.channels[0].id;
            let notes = &app.session.project.patterns[0].notes[&id];
            assert_eq!(notes.len(), 1);
            assert_eq!((notes[0].key, notes[0].len), (65, if midi_first { 48 } else { 96 }));
        }
    }

    #[test]
    fn a_previewed_note_ends_on_its_channel_after_a_rack_move() {
        let mut app = LoopcraftApp::new(Session::default());
        app.exec("channel.add", json!({"kind": "triple-osc", "at": 0}));
        app.exec("transport.play", json!({}));
        app.preview(Some((0, 60)), None);
        assert_eq!(app.session.with_renderer(|r| r.voice_count()), 1);
        app.exec("channel.moveDown", json!({"channel": 0}));
        app.preview(None, None);
        let heard = app.session.with_renderer(|r| {
            for _ in 0..20 {
                r.render(&mut vec![0.0; 9600]);
            }
            (r.playing, r.voice_count())
        });
        assert_eq!(heard, (true, 0));
    }

    /// The piano roll alone on the desk, on the first channel of a new project. Alone, so that all
    /// of it stays on screen when another test makes the interface larger (the preferences are
    /// process-wide).
    fn harness() -> Harness<'static, LoopcraftApp> {
        let mut session = Session::default();
        session.view = View { browser: false, channel_rack: false, mixer: false, playlist: false, piano_roll: true, ..View::default() };
        let mut h = Harness::builder().with_size(vec2(1400.0, 900.0)).build_eframe(|_| LoopcraftApp::new(session));
        h.run_steps(3);
        h
    }

    fn rect_of(h: &Harness<'_, LoopcraftApp>, id: &str) -> Rect {
        h.state().widgets.iter().rev().find(|w| w.0 == id).unwrap_or_else(|| panic!("no control '{id}' on screen")).1
    }

    /// Presses and releases at `at`, whole within one frame (the composer's tests say why).
    fn click_at(h: &mut Harness<'_, LoopcraftApp>, at: Pos2, modifiers: Modifiers) {
        h.event(egui::Event::PointerMoved(at));
        for pressed in [true, false] {
            h.event_modifiers(egui::Event::PointerButton { pos: at, button: PointerButton::Primary, pressed, modifiers }, modifiers);
        }
        h.run_steps(3);
    }

    fn click(h: &mut Harness<'_, LoopcraftApp>, id: &str) {
        click_at(h, rect_of(h, id).center(), Modifiers::NONE);
    }

    fn click_tool(h: &mut Harness<'_, LoopcraftApp>, label: &str) {
        h.get_by_label(label).scroll_to_me();
        h.run_steps(3);
        h.get_by_label(label).click();
        h.run_steps(3);
    }

    /// Where `key` at `tick` is on the grid as the view starts out: a point a tick, key 84 in the top row.
    fn cell(h: &Harness<'_, LoopcraftApp>, tick: f32, key: u8) -> Pos2 {
        let (grid, row) = (rect_of(h, "piano.grid"), h.state().session.view.piano.key_height);
        pos2(grid.left() + tick, grid.top() + (84.5 - f32::from(key)) * row)
    }

    fn click_cell(h: &mut Harness<'_, LoopcraftApp>, tick: f32, key: u8, modifiers: Modifiers) {
        click_at(h, cell(h, tick, key), modifiers);
    }

    /// Presses at the first point of `path` and drags the pointer through the rest, still held.
    fn hold_through(h: &mut Harness<'_, LoopcraftApp>, path: &[Pos2], modifiers: Modifiers) {
        let Some((&from, rest)) = path.split_first() else { return };
        h.event(egui::Event::PointerMoved(from));
        h.event(egui::Event::ModifiersChanged(modifiers));
        h.event(egui::Event::PointerButton { pos: from, button: PointerButton::Primary, pressed: true, modifiers });
        h.run_steps(2);
        for &to in rest {
            h.event(egui::Event::PointerMoved(to));
            h.run_steps(2);
        }
    }

    /// Lets go of the held pointer at `at`.
    fn release(h: &mut Harness<'_, LoopcraftApp>, at: Pos2, modifiers: Modifiers) {
        h.event(egui::Event::PointerButton { pos: at, button: PointerButton::Primary, pressed: false, modifiers });
        h.event(egui::Event::ModifiersChanged(Modifiers::NONE));
        h.run_steps(2);
    }

    /// One whole gesture: [`hold_through`] `path`, and [`release`] at its last point.
    fn drag_through(h: &mut Harness<'_, LoopcraftApp>, path: &[Pos2], modifiers: Modifiers) {
        hold_through(h, path, modifiers);
        if let Some(&to) = path.last() {
            release(h, to, modifiers);
        }
    }

    /// A key pressed with the pointer over the grid: high on it, where the grid is at any interface scale.
    fn press(h: &mut Harness<'_, LoopcraftApp>, modifiers: Modifiers, key: Key) {
        h.event(egui::Event::PointerMoved(cell(h, 600.0, 70)));
        h.key_press_modifiers(modifiers, key);
        h.run_steps(3);
    }

    /// (start, len, key) of the selected channel's notes, in stored order.
    fn notes(h: &Harness<'_, LoopcraftApp>) -> Vec<(u32, u32, u8)> {
        let session = &h.state().session;
        let id = session.project.channels[session.channel].id;
        session.project.patterns[0].notes.get(&id).into_iter().flatten().map(|n| (n.start, n.len, n.key)).collect()
    }

    /// Presses at `from`, moves to `to` over a few frames and lets go there.
    fn drag(h: &mut Harness<'_, LoopcraftApp>, from: Pos2, to: Pos2) {
        drag_in(h, from, to, 4);
    }

    /// [`drag`] in `steps` moves: in one, the drag is first seen where it already ends.
    fn drag_in(h: &mut Harness<'_, LoopcraftApp>, from: Pos2, to: Pos2, steps: usize) {
        h.event(egui::Event::PointerMoved(from));
        h.event(egui::Event::PointerButton { pos: from, button: PointerButton::Primary, pressed: true, modifiers: Modifiers::NONE });
        h.run_steps(2);
        for step in 1..=steps {
            h.event(egui::Event::PointerMoved(from + (to - from) * (step as f32 / steps as f32)));
            h.run_steps(1);
        }
        h.event(egui::Event::PointerButton { pos: to, button: PointerButton::Primary, pressed: false, modifiers: Modifiers::NONE });
        h.run_steps(3);
    }

    #[test]
    fn the_lane_edits_the_chord_note_whose_handle_is_dragged_or_the_selected_one() {
        let mut h = harness();
        for (key, vel) in [(60, 0.9), (64, 0.3)] {
            h.state_mut().exec("note.add", json!({"start": 96, "key": key, "len": 48, "vel": vel}));
        }
        h.run_steps(2);
        let vels = |h: &Harness<'_, LoopcraftApp>| {
            let session = &h.state().session;
            let id = session.project.channels[session.channel].id;
            session.project.patterns[0].notes.get(&id).into_iter().flatten().map(|n| n.vel).collect::<Vec<f32>>()
        };
        assert_eq!(vels(&h), [0.9, 0.3]);
        let (grid, lane) = (rect_of(&h, "piano.grid"), rect_of(&h, "piano.lane"));
        let at = |frac: f32| pos2(grid.left() + 96.0, lane.bottom() - (lane.height() - 6.0) * frac);
        // The low handle, dragged up through the high one: the soft note alone moves, all the way.
        h.state_mut().piano.selected.clear();
        drag(&mut h, at(0.3), at(0.95));
        let after = vels(&h);
        assert!(after[0] == 0.9 && after[1] > 0.9, "{after:?}");
        // With a note of the chord selected, the lane edits that one wherever on the stem it is pressed.
        h.state_mut().piano.selected = vec![0];
        drag(&mut h, at(after[1]), at(0.2));
        let last = vels(&h);
        assert!(last[0] < 0.3 && last[1] == after[1], "{last:?}");
        // Handles close together, the first move straight past the other one: the note pressed
        // on is the one that moves.
        for (i, vel) in [(0, 0.5), (1, 0.56)] {
            h.state_mut().exec("note.props", json!({"indexes": [i], "velocity": vel}));
        }
        h.state_mut().piano.selected.clear();
        h.run_steps(2);
        drag_in(&mut h, at(0.5), at(0.9), 1);
        let close = vels(&h);
        assert!(close[0] > 0.8 && close[1] == 0.56, "{close:?}");
    }

    #[test]
    fn a_shift_sweep_across_the_lane_gives_the_notes_it_crosses_one_value_in_one_step() {
        let mut h = harness();
        for (start, vel) in [(96, 0.9), (192, 0.2), (288, 0.7), (384, 0.4)] {
            h.state_mut().exec("note.add", json!({"start": start, "key": 60, "len": 48, "vel": vel}));
        }
        h.run_steps(2);
        let vels = |h: &Harness<'_, LoopcraftApp>| {
            let session = &h.state().session;
            let id = session.project.channels[session.channel].id;
            session.project.patterns[0].notes.get(&id).into_iter().flatten().map(|n| n.vel).collect::<Vec<f32>>()
        };
        let history = h.state().session.history().0.len();
        let (grid, lane) = (rect_of(&h, "piano.grid"), rect_of(&h, "piano.lane"));
        let at = |tick: f32, frac: f32| pos2(grid.left() + tick, lane.bottom() - (lane.height() - 6.0) * frac);
        let shift = Modifiers::SHIFT;
        // Pressed at 50% between the first and second handles, with Shift held throughout.
        h.input_mut().events.extend([egui::Event::ModifiersChanged(shift), egui::Event::PointerMoved(at(144.0, 0.5)), button(at(144.0, 0.5), true, shift)]);
        h.run_steps(2);
        // Across the second handle, then drifting up before the third.
        for to in [at(200.0, 0.5), at(250.0, 0.8)] {
            h.event(egui::Event::PointerMoved(to));
            h.run_steps(2);
        }
        // Down across the third handle and let go between the third and fourth, in one frame.
        let end = at(336.0, 0.3);
        h.input_mut().events.extend([egui::Event::PointerMoved(end), button(end, false, shift), egui::Event::ModifiersChanged(Modifiers::NONE)]);
        h.run_steps(3);
        let swept = vels(&h);
        assert_eq!([swept[0], swept[3]], [0.9, 0.4], "the outer notes keep theirs");
        assert!(swept[1] == swept[2] && (swept[1] - 0.5).abs() < 0.01, "the crossed notes take the value where the sweep was pressed: {swept:?}");
        assert_eq!(h.state().session.history().0.len(), history + 1, "one undo step");
        h.state_mut().exec("edit.undo", json!({}));
        assert_eq!(vels(&h), [0.9, 0.2, 0.7, 0.4]);
        // The pointer's only news after the press is the release, higher up across the second
        // handle: a sweep at 50%, not a click setting the release height as well.
        let history = h.state().session.history().0.len();
        h.input_mut().events.extend([egui::Event::ModifiersChanged(shift), egui::Event::PointerMoved(at(150.0, 0.5)), button(at(150.0, 0.5), true, shift)]);
        h.run_steps(2);
        h.input_mut().events.extend([button(at(200.0, 0.9), false, shift), egui::Event::ModifiersChanged(Modifiers::NONE)]);
        h.run_steps(3);
        let swept = vels(&h);
        assert!((swept[1] - 0.5).abs() < 0.01 && swept[0] == 0.9 && swept[2] == 0.7, "{swept:?}");
        assert_eq!(h.state().session.history().0.len(), history + 1, "one undo step");
        h.state_mut().exec("edit.undo", json!({}));
        assert_eq!(vels(&h), [0.9, 0.2, 0.7, 0.4]);
        // Pressed in a gap, straight up into the grid and sideways there over two stems: the
        // stems it passed above the lane keep their values.
        let up = |tick: f32| pos2(grid.left() + tick, grid.center().y);
        h.input_mut().events.extend([egui::Event::ModifiersChanged(shift), egui::Event::PointerMoved(at(150.0, 0.5)), button(at(150.0, 0.5), true, shift)]);
        h.run_steps(2);
        for to in [up(150.0), up(250.0)] {
            h.event(egui::Event::PointerMoved(to));
            h.run_steps(2);
        }
        h.input_mut().events.extend([egui::Event::PointerMoved(up(330.0)), button(up(330.0), false, shift), egui::Event::ModifiersChanged(Modifiers::NONE)]);
        h.run_steps(3);
        assert_eq!(vels(&h), [0.9, 0.2, 0.7, 0.4], "nothing crossed in the lane");
        // Scrolled so the first stem is behind the keyboard: a sweep let go over the keys changes
        // only the stem the lane shows.
        h.state_mut().piano.scroll = 144.0;
        h.run_steps(2);
        let (from, to) = (at(100.0, 0.5), at(-100.0, 0.5));
        h.input_mut().events.extend([egui::Event::ModifiersChanged(shift), egui::Event::PointerMoved(from), button(from, true, shift)]);
        h.run_steps(2);
        h.input_mut().events.extend([egui::Event::PointerMoved(to), button(to, false, shift), egui::Event::ModifiersChanged(Modifiers::NONE)]);
        h.run_steps(3);
        let swept = vels(&h);
        assert!(swept[0] == 0.9 && (swept[1] - 0.5).abs() < 0.01, "{swept:?}");
    }

    #[test]
    fn a_slice_dragged_across_a_chord_cuts_every_note_of_the_pitches_it_spans_in_one_step() {
        let mut h = harness();
        // A chord, a note in its range that ends on the cut, and one above it.
        let chord = [(0, 192, 60), (0, 192, 64), (0, 192, 67), (0, 96, 62), (0, 192, 72)];
        for (start, len, key) in chord {
            h.state_mut().exec("note.add", json!({"start": start, "key": key, "len": len}));
        }
        h.state_mut().session.view.piano.tool = Tool::Slice;
        h.run_steps(2);
        // Down from above the chord to below it, let go halfway along it (on the grid line nearest).
        let path = [cell(&h, 100.0, 68), cell(&h, 98.0, 63), cell(&h, 97.0, 59)];
        drag_through(&mut h, &path, Modifiers::NONE);
        let cut = [(0, 96, 60), (0, 96, 64), (0, 96, 67), (0, 96, 62), (0, 192, 72), (96, 96, 60), (96, 96, 64), (96, 96, 67)];
        assert_eq!(notes(&h), cut);
        assert_eq!(h.state().session.history().0.last(), Some(&"Slice notes"));
        h.state_mut().exec("edit.undo", json!({}));
        assert_eq!(notes(&h), chord, "one undo puts the chord back");
        // The first move and the release can arrive in the same frame.
        hold_through(&mut h, &path[..1], Modifiers::NONE);
        h.input_mut().events.extend([egui::Event::PointerMoved(path[2]), button(path[2], false, Modifiers::NONE)]);
        h.run_steps(2);
        assert_eq!(notes(&h), cut);
        h.state_mut().exec("edit.undo", json!({}));
        assert_eq!(notes(&h), chord);
        let history = h.state().session.history();
        hold_through(&mut h, &path, Modifiers::NONE);
        key(&mut h, Key::Escape);
        release(&mut h, path[2], Modifiers::NONE);
        assert_eq!(notes(&h), chord);
        assert_eq!(h.state().session.history(), history);
        // A click still cuts the one note it lands on.
        click_cell(&mut h, 48.0, 72, Modifiers::NONE);
        assert_eq!(notes(&h)[4..], [(0, 48, 72), (48, 144, 72)]);
    }

    #[test]
    fn a_slice_released_in_the_lane_cuts_only_visible_pitch_rows() {
        let mut h = harness();
        h.state_mut().session.view.piano.tool = Tool::Slice;
        let grid = rect_of(&h, "piano.grid");
        let row = h.state().session.view.piano.key_height;
        let low = (h.state().piano.top_key - grid.height() / row).floor() as u8 + 1;
        let (mid, high, hidden) = (low + 1, low + 2, low - 1);
        for key in [high, mid, low, hidden] {
            h.state_mut().exec("note.add", json!({"start": 0, "key": key, "len": 192}));
        }
        h.run_steps(2);
        let original = notes(&h);
        let from = cell(&h, 96.0, high + 1);
        let to = pos2(from.x, rect_of(&h, "piano.lane").center().y);
        drag_through(&mut h, &[from, to], Modifiers::NONE);
        assert_eq!(notes(&h), [(0, 96, high), (0, 96, mid), (0, 96, low), (0, 192, hidden), (96, 96, high), (96, 96, mid), (96, 96, low)]);
        h.state_mut().exec("edit.undo", json!({}));
        assert_eq!(notes(&h), original);
    }

    #[test]
    fn key_0_can_be_scrolled_into_sight_and_edited() {
        let mut h = harness();
        h.state_mut().exec("note.add", json!({"start": 0, "key": 0, "len": 96}));
        let grid = rect_of(&h, "piano.grid");
        let in_sight = |h: &Harness<'_, LoopcraftApp>| {
            let (note, grid) = (rect_of(h, "piano.note0"), rect_of(h, "piano.grid"));
            note.top() >= grid.top() && note.bottom() <= grid.bottom() + 0.5 && note.height() > 0.0
        };
        // The wheel as far down as it goes puts key 0's row on the grid's bottom.
        let (phase, source) = (egui::TouchPhase::Move, egui::MouseWheelSource::Unknown);
        h.event(egui::Event::PointerMoved(grid.center()));
        h.event(egui::Event::MouseWheel { unit: egui::MouseWheelUnit::Point, delta: vec2(0.0, -100_000.0), phase, modifiers: Modifiers::NONE, source });
        h.run_steps(20);
        assert!(in_sight(&h), "the note on key 0 shows at the bottom");
        click_at(&mut h, pos2(grid.left() + 200.0, grid.bottom() - 2.0), Modifiers::NONE);
        assert_eq!(notes(&h)[1].2, 0, "the bottom row is key 0");
        h.state_mut().exec("edit.undo", json!({}));
        // Zoom to selection brings it back from higher up.
        h.state_mut().piano.top_key = 84.0;
        h.state_mut().piano.selected = vec![0];
        click(&mut h, "piano.view");
        click(&mut h, "piano.view.selection");
        assert!(in_sight(&h), "zoom to selection shows key 0");
        // So does the keyboard cursor going down to it.
        h.state_mut().piano.top_key = 84.0;
        h.state_mut().piano.selected.clear();
        h.ctx.memory_mut(|m| m.request_focus(egui::Id::unique("piano.grid")));
        h.run_steps(1);
        h.state_mut().piano.cursor = (0, 1);
        press(&mut h, Modifiers::NONE, Key::ArrowDown);
        assert_eq!(h.state().piano.cursor.1, 0);
        assert!(in_sight(&h), "the cursor on key 0 keeps it in sight");
    }

    #[test]
    fn a_slice_released_with_delete_cuts_the_surviving_chord_at_its_live_indexes() {
        let mut h = harness();
        for key in [55, 60, 64, 67, 72] {
            h.state_mut().exec("note.add", json!({"start": 0, "key": key, "len": 192}));
        }
        h.state_mut().session.view.piano.tool = Tool::Slice;
        h.run_steps(2);
        h.state_mut().piano.selected = vec![0];
        let path = [cell(&h, 96.0, 68), cell(&h, 96.0, 59)];
        hold_through(&mut h, &path, Modifiers::NONE);
        key_and_release(&mut h, Key::Delete, path[1]);
        assert_eq!(notes(&h), [(0, 96, 60), (0, 96, 64), (0, 96, 67), (0, 192, 72), (96, 96, 60), (96, 96, 64), (96, 96, 67)]);
    }

    #[test]
    fn input_scale_menu_snaps_midi_but_keeps_the_typing_pitch() {
        let mut h = harness();
        let midi = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
        h.state_mut().settings.attach_midi(Box::new(crate::tests::Queued(midi.clone())));
        h.state_mut().session.execute("channel.add", &json!({"kind": "triple-osc"})).unwrap();
        h.run_steps(2);
        click(&mut h, "piano.scale.kind");
        let at = rect_of(&h, "piano.scale.snap").center();
        h.event(egui::Event::PointerMoved(at));
        for pressed in [true, false] {
            h.event(egui::Event::PointerButton { pos: at, button: PointerButton::Secondary, pressed, modifiers: Modifiers::NONE });
        }
        h.run_steps(3);
        click(&mut h, "piano.scale.snap.midi");
        h.state_mut().exec("options.typingKeyboard", json!({"on": true}));
        h.state_mut().exec("transport.record", json!({"on": true}));
        h.state_mut().exec("transport.play", json!({}));
        h.run_steps(2);
        for pressed in [true, false] {
            midi.borrow_mut().push(vec![if pressed { 0x90 } else { 0x80 }, 66, 100]);
            h.event(egui::Event::Key { key: Key::G, physical_key: Some(Key::G), pressed, repeat: false, modifiers: Modifiers::NONE });
            h.run_steps(2);
            let mut pitches: Vec<_> = h
                .state()
                .session
                .log()
                .iter()
                .filter(|entry| entry.command == "record.key")
                .map(|entry| serde_json::from_str::<Value>(&entry.params).unwrap())
                .filter(|p| p["on"] == pressed)
                .map(|p| p["key"].as_u64().unwrap())
                .collect();
            pitches.sort_unstable();
            assert_eq!(pitches, [65, 66], "audition events, pressed={pressed}");
            if pressed {
                h.state().session.with_renderer(|r| {
                    assert_eq!(r.voice_count(), 2);
                    r.render(&mut vec![0.0; 24000]);
                });
                click(&mut h, "piano.scale.root");
                click(&mut h, "piano.scale.root");
                assert_eq!(h.state().session.view.piano.root, 2);
            }
        }
        let mut recorded: Vec<_> = notes(&h).into_iter().map(|(_, _, pitch)| pitch).collect();
        recorded.sort_unstable();
        assert_eq!(recorded, [65, 66]);
        h.state().session.with_renderer(|r| {
            r.render(&mut vec![0.0; 48000]);
            assert_eq!(r.voice_count(), 0);
        });
    }

    #[test]
    fn the_scale_boxes_tell_the_root_and_scale_they_show() {
        let mut h = harness();
        let told = |h: &Harness<'_, LoopcraftApp>| ["Scale root", "Scale highlight"].map(|name| h.get_by_label(name).value());
        assert_eq!(told(&h), [Some("C".to_string()), Some("Scale: Off".to_string())]);
        click(&mut h, "piano.scale.root");
        click(&mut h, "piano.scale.kind");
        assert_eq!(told(&h), [Some("C#".to_string()), Some("Major".to_string())]);
    }

    #[test]
    fn the_stamp_draws_a_chord_as_one_step_and_drawn_notes_snap_to_the_scale() {
        let mut h = harness();
        click(&mut h, "piano.stamp");
        click(&mut h, "piano.stamp.8");
        assert_eq!(h.state().session.view.piano.stamp, "min7");
        click_cell(&mut h, 100.0, 60, Modifiers::NONE);
        assert_eq!(notes(&h), [(96, 48, 60), (96, 48, 63), (96, 48, 67), (96, 48, 70)]);
        assert_eq!((h.state().session.history().0, h.state().piano.selected.clone()), (vec!["Stamp notes"], vec![0, 1, 2, 3]));

        // The run goes up the highlighted scale; with Snap on, from the nearest key of it.
        click(&mut h, "piano.stamp");
        click(&mut h, "piano.stamp.12");
        click(&mut h, "piano.scale.kind");
        click(&mut h, "piano.scale.snap");
        assert!(h.state().session.view.piano.snap_to_scale && h.state().session.view.piano.scale == "major");
        click_cell(&mut h, 400.0, 49, Modifiers::NONE);
        let run: Vec<(u32, u8)> = notes(&h)[4..].iter().map(|n| (n.0, n.2)).collect();
        assert_eq!(run, [(384, 48), (432, 50), (480, 52), (528, 53), (576, 55), (624, 57), (672, 59), (720, 60)]);
        click(&mut h, "piano.stamp");
        click(&mut h, "piano.stamp.0");
        click_cell(&mut h, 800.0, 66, Modifiers::NONE);
        assert_eq!(notes(&h).last(), Some(&(792, 48, 65)), "F# is not in C major: the note lands on F");
    }

    #[test]
    fn the_piano_roll_snaps_to_its_own_grid_or_follows_the_toolbar() {
        let mut h = harness();
        h.state_mut().session.view.snap = Snap::Bar;
        h.run_steps(2);
        click_cell(&mut h, 411.0, 60, Modifiers::NONE);
        assert_eq!(notes(&h).last().map(|n| n.0), Some(384), "following the toolbar: on the bar");
        // Its own grid: a step after the bar line, while the toolbar stays on bars.
        click(&mut h, "piano.snap");
        click(&mut h, "piano.snap.2");
        assert_eq!((h.state().session.view.piano.snap, h.state().session.view.snap), (Some(Snap::Step), Snap::Bar));
        click_cell(&mut h, 411.0, 64, Modifiers::NONE);
        assert_eq!(notes(&h).last().map(|n| n.0), Some(408));
        // Back on Main, the toolbar's later changes reach it.
        click(&mut h, "piano.snap");
        click(&mut h, "piano.snap.0");
        h.state_mut().session.view.snap = Snap::Beat;
        h.run_steps(2);
        assert_eq!(h.state().session.view.piano.snap, None);
        click_cell(&mut h, 900.0, 67, Modifiers::NONE);
        assert_eq!(notes(&h).last().map(|n| n.0), Some(864));
    }

    #[test]
    fn fine_snap_subdivisions_work_through_the_piano_picker() {
        let mut h = harness();
        // In 4/4 (step=24, beat=96): 1/2 step is 12 ticks, 1/3 beat is 32 ticks.
        click(&mut h, "piano.snap");
        click(&mut h, "piano.snap.10");
        assert_eq!(h.state().session.view.piano.snap, Some(Snap::HalfStep));
        click_cell(&mut h, 400.0, 60, Modifiers::NONE);
        assert_eq!(notes(&h).last().map(|n| n.0), Some(396));
        click(&mut h, "piano.snap");
        click(&mut h, "piano.snap.13");
        assert_eq!(h.state().session.view.piano.snap, Some(Snap::ThirdBeat));
        click_cell(&mut h, 804.0, 64, Modifiers::NONE);
        assert_eq!(notes(&h).last().map(|n| n.0), Some(800));
        // In 6/8 (beat=48): 1/3 beat is 16 ticks, so 1172 floors to 1168 (vs 1152 for 1/3 of 96).
        let proj = std::sync::Arc::make_mut(&mut h.state_mut().session.project);
        (proj.beats_per_bar, proj.beat_unit) = (6, 8);
        h.run_steps(2);
        click_cell(&mut h, 1172.0, 67, Modifiers::NONE);
        assert_eq!(notes(&h).last().map(|n| n.0), Some(1168));
    }

    #[test]
    fn line_follows_the_zoom_and_a_new_grid_sets_the_length_of_new_notes() {
        let mut h = harness();
        // Drawn at `tick` with `ppt` points a tick: the new note's start and length.
        let draw = |h: &mut Harness<'_, LoopcraftApp>, ppt: f32, tick: f32, key: u8| {
            h.state_mut().piano.px_per_tick = ppt;
            h.run_steps(2);
            let at = cell(h, 0.0, key) + vec2(tick * ppt + 1.0, 0.0);
            click_at(h, at, Modifiers::NONE);
            notes(h).last().map(|n| (n.0, n.1))
        };
        // As the piano roll starts out: steps, and the length new notes start with.
        assert_eq!(draw(&mut h, 1.0, 100.0, 60), Some((96, 48)));
        // Zoomed in, half steps; zoomed out, beats.
        assert_eq!(draw(&mut h, 2.0, 200.0, 62), Some((192, 12)));
        assert_eq!(draw(&mut h, 0.25, 1000.0, 64), Some((960, 96)));
        // A grid picked is the length too, until a note is drawn or resized to another.
        h.state_mut().session.view.snap = Snap::Bar;
        assert_eq!(draw(&mut h, 0.25, 1600.0, 65), Some((1536, 384)));
        h.state_mut().piano.note_len = 200;
        assert_eq!(draw(&mut h, 0.25, 2000.0, 67), Some((1920, 200)));
        // Snap off places freely and keeps the length.
        h.state_mut().session.view.snap = Snap::None;
        assert_eq!(draw(&mut h, 1.0, 50.0, 69), Some((51, 200)));
    }

    #[test]
    fn picking_a_grid_as_wide_as_the_last_still_sets_the_length_of_new_notes() {
        let mut h = harness();
        let draw = |h: &mut Harness<'_, LoopcraftApp>, snap: Snap, tick: f32, key: u8| {
            h.state_mut().session.view.snap = snap;
            h.run_steps(2);
            click_cell(h, tick, key, Modifiers::NONE);
            notes(h).last().map(|n| (n.0, n.1))
        };
        // Line and Step are both 24 ticks at this zoom: picking Step is still picking a grid.
        assert_eq!(draw(&mut h, Snap::Step, 100.0, 60), Some((96, 24)));
        // A length set by hand holds while the grid stays, and a quarter beat (as wide as a step) is a new one.
        h.state_mut().piano.note_len = 200;
        assert_eq!(draw(&mut h, Snap::Step, 300.0, 62), Some((288, 200)));
        assert_eq!(draw(&mut h, Snap::QuarterBeat, 700.0, 64), Some((696, 24)));
    }

    #[test]
    fn zoomed_out_to_two_bar_cells_every_other_bar_line_is_a_guide() {
        let mut h = harness();
        let grid = rect_of(&h, "piano.grid");
        // The ticks up to four bars of the lines drawn across the grid in `color` at a zoom.
        let lines = |h: &mut Harness<'_, LoopcraftApp>, ppt: f32, color: Color32| {
            h.state_mut().piano.px_per_tick = ppt;
            h.run_steps(2);
            let at = crate::painted_grid(h.output(), grid).into_iter().filter(|(_, c)| *c == color);
            let mut ticks: Vec<u32> = at.map(|(x, _)| ((x - grid.left()) / ppt).round() as u32).filter(|t| *t <= 1536).collect();
            ticks.sort_unstable();
            ticks
        };
        let (bar, guide) = (t::GRID_BAR(), t::GRID_LINE().gamma_multiply(0.8));
        assert_eq!((lines(&mut h, 0.06, bar), lines(&mut h, 0.06, guide)), (vec![0, 384, 768, 1152, 1536], vec![]));
        assert_eq!((lines(&mut h, 0.05, bar), lines(&mut h, 0.05, guide)), (vec![0, 768, 1536], vec![384, 1152]));
    }

    #[test]
    fn ctrl_shift_arrows_rotate_the_notes_a_snap_step_round_the_bar() {
        let both = Modifiers::COMMAND | Modifiers::SHIFT;
        let add = |h: &mut Harness<'_, LoopcraftApp>, starts: &[u32]| {
            h.state_mut().exec("note.removeMany", json!({}));
            for (i, start) in starts.iter().enumerate() {
                h.state_mut().exec("note.add", json!({"start": start, "key": 60 + 4 * i, "len": 48}));
            }
            h.state_mut().piano.selected.clear();
            h.run_steps(2);
        };
        let mut h = harness();
        // A half beat of its own in 4/4: 48 ticks, last in the picker so the others keep their ids.
        for (item, snap) in [("piano.snap.3", Snap::Beat), ("piano.snap.6", Snap::HalfBeat)] {
            click(&mut h, "piano.snap");
            click(&mut h, item);
            assert_eq!(h.state().session.view.piano.snap, Some(snap));
        }
        add(&mut h, &[0, 336]);
        press(&mut h, both, Key::ArrowRight);
        assert_eq!(notes(&h), [(48, 48, 60), (0, 48, 64)], "the last half beat comes round to the first");
        press(&mut h, both, Key::ArrowLeft);
        assert_eq!(notes(&h), [(0, 48, 60), (336, 48, 64)]);
        assert_eq!(h.state().session.history().0.last(), Some(&"Rotate notes"));
        // An automatic two-bar length that the first rotation shortens: the second goes round two bars still.
        add(&mut h, &[0, 720]);
        press(&mut h, both, Key::ArrowRight);
        assert_eq!(notes(&h), [(48, 48, 60), (0, 48, 64)]);
        press(&mut h, both, Key::ArrowLeft);
        assert_eq!(notes(&h), [(0, 48, 60), (720, 48, 64)]);
        // Other notes go round the length as it is now: a long note taken to the last half beat
        // makes the pattern two bars, and the next note selected goes on into the second.
        add(&mut h, &[336]);
        h.state_mut().exec("note.add", json!({"start": 0, "key": 72, "len": 96}));
        h.run_steps(2);
        h.state_mut().piano.selected = vec![1];
        press(&mut h, both, Key::ArrowLeft);
        assert_eq!((notes(&h), h.state().session.project.pattern_len(0)), (vec![(336, 48, 60), (336, 96, 72)], 768));
        h.state_mut().piano.selected = vec![0];
        press(&mut h, both, Key::ArrowRight);
        assert_eq!(notes(&h), [(384, 48, 60), (336, 96, 72)]);
        press(&mut h, both, Key::ArrowLeft);
        assert_eq!(notes(&h), [(336, 48, 60), (336, 96, 72)], "the same notes back the same way");
        // A note the time selection gave stays the target once it has come round out of it.
        add(&mut h, &[0, 336]);
        h.state_mut().session.view.piano.range = Some((336, 384));
        press(&mut h, both, Key::ArrowRight);
        assert_eq!((notes(&h), h.state().piano.selected.clone()), (vec![(0, 48, 60), (0, 48, 64)], vec![1]));
        press(&mut h, both, Key::ArrowLeft);
        assert_eq!(notes(&h), [(0, 48, 60), (336, 48, 64)], "the note outside the range is untouched");
        h.state_mut().session.view.piano.range = None;
        // With the keyboard on the grid the same keys rotate, once; plain Ctrl still moves the cursor a bar.
        add(&mut h, &[0, 336]);
        h.ctx.memory_mut(|m| m.request_focus(egui::Id::unique("piano.grid")));
        h.run_steps(1);
        press(&mut h, both, Key::ArrowRight);
        assert_eq!(notes(&h), [(48, 48, 60), (0, 48, 64)]);
        press(&mut h, both, Key::ArrowLeft);
        assert_eq!(notes(&h), [(0, 48, 60), (336, 48, 64)]);
        let cursor = h.state().piano.cursor.0;
        press(&mut h, Modifiers::COMMAND, Key::ArrowRight);
        assert_eq!((h.state().piano.cursor.0, notes(&h)), (cursor + 384, vec![(0, 48, 60), (336, 48, 64)]));
    }

    #[test]
    fn a_note_opens_its_properties_and_the_tools_keep_to_the_time_selection() {
        let mut h = harness();
        for start in [0, 96, 192, 288] {
            h.state_mut().exec("note.add", json!({"start": start, "key": 60, "len": 48}));
        }
        h.run_steps(2);
        // Alt+click: the note's own values, to set.
        click_cell(&mut h, 100.0, 60, Modifiers::ALT);
        let dialog = h.state().session.view.piano.dialog.clone().expect("the properties are open");
        assert_eq!((dialog.tool.as_str(), &dialog.params["start"], &dialog.params["muted"]), (PROPS, &json!(96), &json!(false)));
        click(&mut h, "piano.dialog.velocity.less");
        click(&mut h, "piano.dialog.len.more");
        click(&mut h, "piano.dialog.slide.1");
        click(&mut h, "piano.dialog.porta.1");
        click(&mut h, "piano.dialog.go");
        let session = &h.state().session;
        let note = &session.project.patterns[0].notes[&session.project.channels[0].id][1];
        assert_eq!((note.vel, note.len, note.slide, note.porta), (0.73, 54, true, true));
        assert_eq!((session.view.piano.dialog.is_none(), session.history().0.last()), (true, Some(&"Note properties")));

        // With a stretch of time selected (and no notes), the tools and Select all keep to it.
        h.state_mut().piano.selected.clear();
        h.state_mut().session.view.piano.range = Some((90, 200));
        assert_eq!(h.state().note_targets(), Some(vec![1, 2]));
        press(&mut h, Modifiers::SHIFT, Key::ArrowRight);
        assert_eq!(notes(&h).iter().map(|n| n.0).collect::<Vec<_>>(), [0, 120, 216, 288], "a grid step to the right");
        press(&mut h, Modifiers::COMMAND, Key::A);
        assert_eq!(h.state().piano.selected, [1], "216 has left the selected time");
        // Several notes: amounts to change them by, from the menu.
        h.state_mut().piano.selected = vec![0, 3];
        click(&mut h, "piano.tools");
        click_tool(&mut h, "Properties… (Alt+click a note)");
        let opened = h.state().session.view.piano.dialog.as_ref().map(|d| (d.tool.clone(), d.params["relative"].clone()));
        assert_eq!(opened, Some((PROPS_MANY.to_string(), json!(true))));
        click(&mut h, "piano.dialog.start.more");
        click(&mut h, "piano.dialog.muted.1");
        press(&mut h, Modifiers::NONE, Key::Enter);
        let session = &h.state().session;
        let stored = &session.project.patterns[0].notes[&session.project.channels[0].id];
        assert_eq!(stored.iter().map(|n| (n.start, n.muted)).collect::<Vec<_>>(), [(6, true), (120, false), (216, false), (294, true)]);
        // The quick tools and a tool's dialog, by key and from the menu.
        press(&mut h, Modifiers::COMMAND, Key::U);
        assert_eq!(notes(&h).len(), 6, "the two selected notes are chopped in two");
        press(&mut h, Modifiers::ALT, Key::R);
        assert_eq!(h.state().session.view.piano.dialog.as_ref().map(|d| d.tool.as_str()), Some("randomize"));
        press(&mut h, Modifiers::NONE, Key::Escape);
        h.state_mut().piano.selected.clear();
        h.state_mut().session.view.piano.range = None;
        click(&mut h, "piano.tools");
        click_tool(&mut h, "Thin out…");
        click(&mut h, "piano.dialog.go");
        assert_eq!((notes(&h).len(), h.state().session.view.piano.dialog.is_none()), (3, true));

        // The selection names notes by their place. When the notes change behind the roll (here
        // one goes and another comes, which leaves as many as before) it lets go of them.
        h.state_mut().piano.selected = vec![0, 1];
        h.run_steps(1);
        assert_eq!(h.state().piano.selected, [0, 1]);
        h.state_mut().exec("note.remove", json!({"index": 0}));
        h.state_mut().exec("note.add", json!({"start": 960, "key": 72}));
        h.run_steps(1);
        assert!(notes(&h).len() == 3 && h.state().piano.selected.is_empty());
    }

    /// Feeds `events` one a frame, as slow hands make them, or as one batch of input, which
    /// [`LoopcraftApp::pace_input`] hands over a click a frame; then lets the frames after run.
    fn feed(h: &mut Harness<'_, LoopcraftApp>, events: Vec<egui::Event>, batched: bool) {
        if batched {
            batch_with(h, events, |_| {});
            return;
        }
        for event in events {
            h.event(event);
            h.run_steps(1);
        }
        h.run_steps(2);
    }

    /// An Alt+click at `at`: pressed and let go with Alt held.
    fn alt_click(at: Pos2) -> Vec<egui::Event> {
        let alt = Modifiers::ALT;
        vec![
            egui::Event::PointerMoved(at),
            egui::Event::ModifiersChanged(alt),
            button(at, true, alt),
            button(at, false, alt),
            egui::Event::ModifiersChanged(Modifiers::NONE),
        ]
    }

    /// A press at the first point of `path`, moved through the rest and let go at its end.
    fn drag_events(path: &[Pos2]) -> Vec<egui::Event> {
        let (Some(&from), Some(&to)) = (path.first(), path.last()) else { return Vec::new() };
        let moves = path.iter().skip(1).map(|&at| egui::Event::PointerMoved(at));
        [egui::Event::PointerMoved(from), button(from, true, Modifiers::NONE)].into_iter().chain(moves).chain([button(to, false, Modifiers::NONE)]).collect()
    }

    #[test]
    fn properties_writes_nothing_onto_another_note_resized_while_it_is_open() {
        for batched in [false, true] {
            let mut h = harness();
            h.state_mut().exec("note.add", json!({"start": 0, "key": 60, "len": 96}));
            h.state_mut().exec("note.add", json!({"start": 192, "key": 64, "len": 96}));
            h.run_steps(2);
            // Alt+click the first note for its properties, then drag the second note's end across
            // grid lines, which selects that note.
            let mut events = alt_click(cell(&h, 40.0, 60));
            events.extend(drag_events(&[cell(&h, 285.0, 64), cell(&h, 360.0, 64), cell(&h, 430.0, 64)]));
            feed(&mut h, events, batched);
            let resized = notes(&h);
            assert_eq!((resized[0], resized[1].0), ((0, 96, 60), 192), "the second note is resized (batched: {batched}): {resized:?}");
            assert!(resized[1].1 > 96 && h.state().piano.selected == [1], "and selected (batched: {batched}): {resized:?}");
            let vels = vels_of(&h, 0);
            // Where it stayed open, its Apply wrote the first note's values onto the second.
            if props_dialog(&h).is_some() {
                apply_velocity(&mut h, 0.25);
            }
            assert_eq!((notes(&h), vels_of(&h, 0)), (resized, vels), "no note changes (batched: {batched})");
            assert_eq!(props_dialog(&h), None, "Properties closes: its row changed (batched: {batched})");
            assert!(h.state().status.contains("closed"), "and says why (batched: {batched}): {}", h.state().status);
        }
    }

    #[test]
    fn properties_closes_once_a_rack_fill_replaces_its_note() {
        // Properties on the first note, then Fill each 4 steps: over the first four rack steps,
        // the four notes go and four come, the first just like it; over a row filled each 4 steps
        // already, they go and come back just as they were, which leaves the project as it was.
        for filled in [false, true] {
            let mut h = harness();
            if filled {
                h.state_mut().exec("channel.fillSteps", json!({"every": 4}));
            } else {
                for step in 0..4 {
                    h.state_mut().exec("channel.step", json!({"step": step, "on": true}));
                }
            }
            h.run_steps(2);
            let events = alt_click(cell(&h, 10.0, 60));
            feed(&mut h, events, false);
            assert_eq!(props_dialog(&h).map(|d| d.0), Some(PROPS.to_string()), "the first note's properties (filled: {filled})");
            h.state_mut().exec("channel.fillSteps", json!({"every": 4}));
            h.run_steps(2);
            let refilled = notes(&h);
            assert_eq!(refilled.iter().map(|n| n.0).collect::<Vec<_>>(), [0, 96, 192, 288], "filled each 4 steps (filled: {filled})");
            let vels = vels_of(&h, 0);
            if props_dialog(&h).is_some() {
                apply_velocity(&mut h, 0.25);
            }
            assert_eq!((notes(&h), vels_of(&h, 0)), (refilled, vels), "the new notes keep their values (filled: {filled})");
            assert_eq!(props_dialog(&h), None, "Properties closes (filled: {filled})");
            assert!(h.state().status.contains("closed"), "and says why (filled: {filled}): {}", h.state().status);
        }
    }

    #[test]
    fn properties_applies_to_its_note_on_its_channel_after_another_channel_is_selected() {
        // Another channel selected from the rack (as its command), or by a click on one of its
        // ghost notes: by hand, or in the batch of input the Alt+click came in.
        for (ghost, batched) in [(false, false), (true, false), (true, true)] {
            let mut h = harness();
            h.state_mut().exec("note.add", json!({"start": 0, "key": 60, "len": 96}));
            for (start, key) in [(192, 64), (384, 67)] {
                h.state_mut().exec("note.add", json!({"channel": 2, "start": start, "key": key, "len": 48}));
            }
            h.run_steps(2);
            let mut events = alt_click(cell(&h, 40.0, 60));
            if ghost {
                click(&mut h, "piano.ghosts.lock");
                let at = cell(&h, 210.0, 64);
                events.extend([egui::Event::PointerMoved(at), button(at, true, Modifiers::NONE), button(at, false, Modifiers::NONE)]);
            }
            feed(&mut h, events, batched);
            if !ghost {
                h.state_mut().exec("channel.select", json!({"channel": 2}));
                h.run_steps(2);
            }
            let case = format!("ghost: {ghost}, batched: {batched}");
            assert_eq!(h.state().session.channel, 2, "the other channel is selected ({case})");
            assert_eq!(props_dialog(&h), Some((PROPS.to_string(), Some(96))), "the first note's properties stay open ({case})");
            let theirs = notes(&h);
            apply_velocity(&mut h, 0.25);
            assert_eq!(notes(&h), theirs, "the other channel's notes keep their places ({case})");
            assert!(vels_of(&h, 2).iter().all(|&v| v != 0.25), "and their velocities ({case})");
            assert_eq!(vels_of(&h, 0), [0.25], "Apply edits the Alt-clicked note, on its channel ({case})");
        }
    }

    #[test]
    fn properties_closes_once_its_note_is_resized_or_deleted() {
        let key = |pressed| egui::Event::Key { key: Key::Delete, physical_key: None, pressed, repeat: false, modifiers: Modifiers::NONE };
        for (delete, batched) in [(false, false), (false, true), (true, false), (true, true)] {
            let mut h = harness();
            h.state_mut().exec("note.add", json!({"start": 0, "key": 60, "len": 96}));
            h.state_mut().exec("note.add", json!({"start": 192, "key": 64, "len": 96}));
            h.run_steps(2);
            // Alt+click the first note, then drag its own end across grid lines, or press Delete
            // (which takes the selection the Alt+click made) with the pointer on the grid.
            let mut events = alt_click(cell(&h, 40.0, 60));
            if delete {
                events.extend([egui::Event::PointerMoved(cell(&h, 20.0, 82)), key(true), key(false)]);
            } else {
                events.extend(drag_events(&[cell(&h, 93.0, 60), cell(&h, 120.0, 60), cell(&h, 141.0, 60)]));
            }
            feed(&mut h, events, batched);
            let case = format!("delete: {delete}, batched: {batched}");
            let left = notes(&h);
            if delete {
                assert_eq!(left, [(192, 96, 64)], "the Alt-clicked note is deleted ({case})");
            } else {
                assert!(left[0].1 > 96 && left[1] == (192, 96, 64), "the Alt-clicked note is resized ({case}): {left:?}");
            }
            assert_eq!(props_dialog(&h), None, "Properties closes: its Apply would write the old values onto other notes ({case})");
            assert!(h.state().status.contains("closed"), "and says why ({case}): {}", h.state().status);
            assert_eq!(notes(&h), left, "nothing else changes ({case})");
        }
    }

    #[test]
    fn properties_closes_once_a_note_alike_may_have_taken_its_place() {
        let key = |key, pressed, modifiers| egui::Event::Key { key, physical_key: None, pressed, repeat: false, modifiers };
        // Two notes alike, stacked. Properties opens on the first (selected, from the tools menu),
        // which is then deleted with Delete, and the other slides into its place. Or the first is
        // deleted before Properties opens on the other, and Ctrl+Z brings the first back into its
        // place. Either way the note in its place is not the one it was opened on.
        for (undo, batched) in [(false, false), (false, true), (true, false), (true, true)] {
            let mut h = harness();
            for _ in 0..2 {
                h.state_mut().exec("note.add", json!({"start": 0, "key": 60, "len": 96}));
            }
            if undo {
                h.state_mut().exec("note.remove", json!({"index": 0}));
            }
            h.run_steps(2);
            h.state_mut().piano.selected = vec![0];
            h.run_steps(1);
            click(&mut h, "piano.tools");
            click_tool(&mut h, "Properties… (Alt+click a note)");
            let case = format!("undo: {undo}, batched: {batched}");
            assert_eq!(props_dialog(&h), Some((PROPS.to_string(), Some(96))), "its properties ({case})");
            let events = if undo {
                let ctrl = Modifiers::COMMAND;
                vec![egui::Event::ModifiersChanged(ctrl), key(Key::Z, true, ctrl), key(Key::Z, false, ctrl), egui::Event::ModifiersChanged(Modifiers::NONE)]
            } else {
                vec![egui::Event::PointerMoved(cell(&h, 20.0, 82)), key(Key::Delete, true, Modifiers::NONE), key(Key::Delete, false, Modifiers::NONE)]
            };
            feed(&mut h, events, batched);
            let left = notes(&h);
            assert_eq!(left, if undo { vec![(0, 96, 60); 2] } else { vec![(0, 96, 60)] }, "the note is deleted or back ({case})");
            let vels = vels_of(&h, 0);
            // Where it stayed open, its Apply wrote onto the note in its place.
            if props_dialog(&h).is_some() {
                apply_velocity(&mut h, 0.25);
            }
            assert_eq!(vels_of(&h, 0), vels, "every note keeps its values ({case})");
            assert_eq!(props_dialog(&h), None, "Properties closes ({case})");
            assert!(h.state().status.contains("closed"), "and says why ({case}): {}", h.state().status);
        }
    }

    #[test]
    fn properties_closes_once_its_pattern_is_deleted_and_a_clone_takes_its_place() {
        let mut h = harness();
        h.state_mut().exec("note.add", json!({"start": 0, "key": 60, "len": 96}));
        h.run_steps(2);
        let events = alt_click(cell(&h, 40.0, 60));
        feed(&mut h, events, false);
        assert_eq!(props_dialog(&h), Some((PROPS.to_string(), Some(96))), "its properties");
        // The pattern cloned (the clone after it, and in hand), then the pattern deleted, from the
        // Patterns menu: the clone, and its note alike, take its place.
        h.state_mut().exec("pattern.clone", json!({}));
        h.run_steps(1);
        let said = h.state().status.clone();
        h.state_mut().exec("pattern.remove", json!({"pattern": 0}));
        h.run_steps(2);
        assert_eq!((h.state().session.project.patterns.len(), notes(&h)), (1, vec![(0, 96, 60)]), "the clone is the pattern now");
        let vels = vels_of(&h, 0);
        if props_dialog(&h).is_some() {
            apply_velocity(&mut h, 0.25);
        }
        assert_eq!(vels_of(&h, 0), vels, "the clone's note keeps its values");
        assert_eq!(props_dialog(&h), None, "Properties closes");
        assert!(said.contains("closed"), "and says why, once the clone is made: {said}");
    }

    #[test]
    fn properties_of_several_notes_applies_to_those_after_the_selection_changes() {
        let mut h = harness();
        for start in [0, 96, 192] {
            h.state_mut().exec("note.add", json!({"start": start, "key": 60, "len": 48}));
        }
        h.run_steps(2);
        h.state_mut().piano.selected = vec![0, 1];
        h.run_steps(1);
        click(&mut h, "piano.tools");
        click_tool(&mut h, "Properties… (Alt+click a note)");
        assert_eq!(props_dialog(&h).map(|d| d.0).as_deref(), Some(PROPS_MANY), "the selection's properties");
        assert_eq!(h.state().piano.selected, [0, 1], "opened on the two notes");
        // Another note selected while the dialog is open; then a change by a step, applied.
        h.state_mut().piano.selected = vec![2];
        h.run_steps(1);
        click(&mut h, "piano.dialog.start.more");
        click(&mut h, "piano.dialog.go");
        assert_eq!(h.state().session.view.piano.dialog, None, "applied: {}", h.state().status);
        assert_eq!(notes(&h).iter().map(|n| n.0).collect::<Vec<_>>(), [6, 102, 192], "the notes it was opened on move, the one selected since stays");
    }

    /// A drag with `button` from `from` to `to` in `steps` movements, a frame for each.
    fn drag_with(h: &mut Harness<'_, LoopcraftApp>, from: Pos2, to: Pos2, button: PointerButton, steps: u32) {
        let button = |pos: Pos2, pressed: bool| egui::Event::PointerButton { pos, button, pressed, modifiers: Modifiers::NONE };
        h.event(egui::Event::PointerMoved(from));
        h.event(button(from, true));
        h.run_steps(1);
        for i in 1..=steps {
            h.event(egui::Event::PointerMoved(from + (to - from) * (i as f32 / steps as f32)));
            h.run_steps(1);
        }
        h.event(button(to, false));
        h.run_steps(3);
    }

    /// A batch of input as a window hands it over, each click and drag in it taken in turn; before
    /// each frame after the first, `between`.
    fn batch_with(h: &mut Harness<'_, LoopcraftApp>, events: Vec<egui::Event>, mut between: impl FnMut(&mut Harness<'_, LoopcraftApp>)) {
        let mut events = h.state_mut().pace_input(events);
        loop {
            h.input_mut().events.extend(events);
            h.step();
            if !h.state().input_waits() {
                break;
            }
            between(h);
            events = h.state_mut().pace_input(Vec::new());
        }
        // The frames after it take no input, as a window's would.
        h.state_mut().pace_input(Vec::new());
        h.run_steps(2);
    }

    #[test]
    fn a_batch_of_input_keeps_the_page_it_came_on_and_the_keys_each_press_was_made_with() {
        let mut h = harness();
        for start in [96, 480] {
            h.state_mut().exec("note.add", json!({"start": start, "key": 60, "len": 48}));
        }
        // A bar a page, the playhead near the end of the first, playing.
        let grid = rect_of(&h, "piano.grid");
        h.state_mut().piano.px_per_tick = grid.width() / 384.0;
        h.state_mut().session.record.auto_scroll = true;
        h.state_mut().session.song_mode = false;
        h.state_mut().exec("transport.seek", json!({"tick": 370}));
        h.state_mut().exec("transport.play", json!({}));
        h.run_steps(2);
        assert_eq!(h.state().piano.scroll, 0.0);
        let at = |tick: f32| pos2(grid.left() + tick * grid.width() / 384.0, cell(&h, 0.0, 60).y);
        let (empty, from, to) = (at(300.0), at(60.0), at(180.0));
        let (moved, right) = (egui::Event::PointerMoved, |pos: Pos2, pressed: bool| egui::Event::PointerButton {
            pos,
            button: PointerButton::Secondary,
            pressed,
            modifiers: Modifiers::NONE,
        });
        let left = |pos: Pos2, pressed: bool| egui::Event::PointerButton { pos, button: PointerButton::Primary, pressed, modifiers: Modifiers::NONE };
        // A click on the grid, then a whole sweep, in one batch; the playhead turns the page
        // between the frames that take them. The sweep takes the note it crossed on the page it was
        // made on, not the one in that place on the next page.
        h.state_mut().session.view.piano.tool = Tool::Select;
        let next_page = |h: &mut Harness<'_, LoopcraftApp>| {
            h.state_mut().session.with_renderer(|r| {
                for _ in 0..1000 {
                    if r.pos_ticks() >= 400.0 {
                        break;
                    }
                    r.render(&mut vec![0.0; 1024]);
                }
            });
        };
        let sweep = vec![moved(from), right(from, true), moved(to), right(to, false)];
        batch_with(&mut h, [vec![moved(empty), left(empty, true), left(empty, false)], sweep.clone()].concat(), next_page);
        assert_eq!(notes(&h), [(480, 48, 60)]);
        assert!(h.state().piano.scroll >= 384.0, "the page turned once the batch was taken");
        // The same with the sweep alone, the playhead past the page before the frame that takes
        // it; and with the page due to turn while the sweep is held.
        let replay = |h: &mut Harness<'_, LoopcraftApp>| {
            h.state_mut().exec("edit.undo", json!({}));
            h.state_mut().exec("transport.seek", json!({"tick": 370}));
            h.state_mut().piano.scroll = 0.0;
            h.run_steps(2);
            assert_eq!(h.state().piano.scroll, 0.0);
        };
        replay(&mut h);
        next_page(&mut h);
        batch_with(&mut h, sweep.clone(), |_| {});
        assert_eq!(notes(&h), [(480, 48, 60)]);
        assert!(h.state().piano.scroll >= 384.0, "the page turned once the sweep was taken");
        replay(&mut h);
        batch_with(&mut h, sweep[..2].to_vec(), |_| {});
        next_page(&mut h);
        h.run_steps(2);
        assert_eq!(h.state().piano.scroll, 0.0, "the page holds while the sweep does");
        batch_with(&mut h, sweep[2..].to_vec(), |_| {});
        assert_eq!(notes(&h), [(480, 48, 60)]);
        assert!(h.state().piano.scroll >= 384.0, "the page turned once the sweep was let go");
        h.state_mut().exec("transport.stop", json!({}));
        h.state_mut().exec("edit.undo", json!({}));
        h.state_mut().piano.scroll = 0.0;
        h.run_steps(2);

        // Pressed with Ctrl held, let go of before the button: no sweep, whatever the keys are by
        // the end of the batch. Without, the same sweep takes the note.
        let before = h.state().session.history().0.len();
        let ctrl = egui::Event::PointerButton { pos: from, button: PointerButton::Secondary, pressed: true, modifiers: Modifiers::COMMAND };
        batch_with(&mut h, vec![moved(from), ctrl, moved(to), right(to, false)], |_| {});
        assert_eq!((notes(&h), h.state().session.history().0.len()), (vec![(96, 48, 60), (480, 48, 60)], before));
        batch_with(&mut h, vec![moved(from), right(from, true), moved(to), right(to, false)], |_| {});
        assert_eq!((notes(&h), h.state().session.history().0.len()), (vec![(480, 48, 60)], before + 1));
    }

    #[test]
    fn clicked_bar_holds_against_playback_follow_until_the_next_run() {
        let mut h = harness();
        let app = h.state_mut();
        app.session.record.auto_scroll = true;
        app.session.song_mode = false;
        app.exec("transport.play", json!({}));
        let fifth = app.session.project.bar_ticks() * 4;
        app.piano.open_at = Some(fifth);
        for _ in 0..10 {
            h.state_mut().session.with_renderer(|r| (0..4).for_each(|_| r.render(&mut vec![0.0; 1024])));
            h.run_steps(1);
            assert_eq!(h.state().piano.scroll, fifth as f32);
        }
        // Played again, the view follows the playhead once more.
        h.state_mut().exec("transport.stop", json!({}));
        h.run_steps(1);
        h.state_mut().exec("transport.play", json!({}));
        h.run_steps(1);
        assert!(h.state().piano.scroll < fifth as f32);
    }

    #[test]
    fn smooth_scrolling_holds_the_playhead_mid_window_where_page_scrolling_turns_pages() {
        let mut h = harness();
        // An eight-bar pattern, zoomed in to two bars a page.
        h.state_mut().exec("note.add", json!({"start": 384 * 7, "key": 60, "len": 384}));
        let grid = rect_of(&h, "piano.grid");
        let page = 768.0;
        h.state_mut().session.song_mode = false;
        // The transport moves on by the same stretch between frames; each frame, where the playhead
        // stands on the grid, in pixels, and where the view is.
        let take = |h: &mut Harness<'_, LoopcraftApp>, smooth: bool| {
            let app = h.state_mut();
            (app.piano.px_per_tick, app.piano.scroll) = (grid.width() / page, 0.0);
            (app.session.record.auto_scroll, app.session.record.smooth_scroll) = (true, smooth);
            app.exec("transport.seek", json!({"tick": 0}));
            app.exec("transport.play", json!({}));
            let mut frames = Vec::new();
            for _ in 0..120 {
                h.state_mut().session.with_renderer(|r| (0..4).for_each(|_| r.render(&mut vec![0.0; 1024])));
                h.run_steps(1);
                let app = h.state();
                frames.push(((app.transport.tick as f32 - app.piano.scroll) * app.piano.px_per_tick, app.piano.scroll));
            }
            h.state_mut().exec("transport.stop", json!({}));
            frames
        };
        let smooth = take(&mut h, true);
        let held: Vec<_> = smooth.iter().filter(|(_, scroll)| *scroll > 0.0).collect();
        assert!(held.len() > 10, "the view moved on {} frames", held.len());
        for pair in held.windows(2) {
            assert!(pair[1].1 > pair[0].1, "every frame moves the view: {pair:?}");
            assert!((pair[1].0 - grid.width() / 2.0).abs() < 0.5, "the playhead stays mid-window: {pair:?}");
        }
        assert!(smooth.iter().all(|(x, _)| *x <= grid.width() / 2.0 + 0.5), "it gets to the middle before the view moves");

        // Page scrolling moves the view only when the playhead reaches the edge, by a whole page.
        let turns_pages = |paged: Vec<(f32, f32)>| {
            let mut scrolls: Vec<f32> = paged.iter().map(|(_, scroll)| *scroll).collect();
            scrolls.dedup();
            assert!(scrolls.len() > 1 && scrolls.windows(2).all(|w| w[1] - w[0] == page), "{scrolls:?}");
            assert!(paged.iter().all(|(x, _)| (0.0..grid.width()).contains(x)));
        };
        turns_pages(take(&mut h, false));

        // Reduce motion turns pages even with smooth scrolling on.
        h.state_mut().exec("options.set", json!({"reduce_motion": true}));
        h.run_steps(1);
        let reduced = take(&mut h, true);
        h.state_mut().exec("options.set", json!({"reduce_motion": null}));
        h.run_steps(1);
        turns_pages(reduced);
    }

    #[test]
    fn a_right_button_drag_deletes_every_note_it_crosses_in_one_undo_step() {
        let mut h = harness();
        for (start, key, len) in [(0, 60, 48), (96, 60, 48), (192, 60, 48), (384, 62, 48), (600, 64, 6)] {
            h.state_mut().exec("note.add", json!({"start": start, "key": key, "len": len}));
        }
        h.run_steps(2);
        let before = h.state().session.history().0.len();
        // Over nothing, it neither deletes nor draws, whatever the tool in hand.
        let (from, to) = (cell(&h, 10.0, 70), cell(&h, 300.0, 70));
        drag_with(&mut h, from, to, PointerButton::Secondary, 12);
        assert_eq!((notes(&h).len(), h.state().session.history().0.len()), (5, before));
        // Along C5: the three notes there go, the others stay.
        let (from, to) = (cell(&h, 10.0, 60), cell(&h, 300.0, 60));
        drag_with(&mut h, from, to, PointerButton::Secondary, 12);
        assert_eq!(notes(&h), [(384, 48, 62), (600, 6, 64)]);
        assert_eq!(h.state().session.history().0.len(), before + 1, "the whole drag is one undo step");
        h.state_mut().exec("edit.undo", json!({}));
        assert_eq!(notes(&h).len(), 5);

        // One quick movement that starts and ends beside a short note still takes it.
        let (from, to) = (cell(&h, 560.0, 64), cell(&h, 660.0, 64));
        drag_with(&mut h, from, to, PointerButton::Secondary, 1);
        assert_eq!(notes(&h).len(), 4);
        assert!(!notes(&h).contains(&(600, 6, 64)));
        h.state_mut().exec("edit.undo", json!({}));

        // Scrolled so that a note lies behind the keyboard, a drag onto the keys leaves it be.
        let (grid, y) = (rect_of(&h, "piano.grid"), cell(&h, 0.0, 62).y);
        h.state_mut().piano.scroll = 452.0;
        h.run_steps(2);
        assert_eq!(h.state().piano.scroll, 452.0, "the note's place, 20 points left of the grid");
        drag_with(&mut h, pos2(grid.left() + 20.0, y), pos2(grid.left() - 40.0, y), PointerButton::Secondary, 12);
        assert_eq!(notes(&h).len(), 5);
        h.state_mut().piano.scroll = 0.0;
        h.run_steps(2);

        // The delete tool's own drag, with the left button, still takes what it crosses.
        h.state_mut().session.view.piano.tool = Tool::Delete;
        h.run_steps(1);
        let (from, to) = (cell(&h, 10.0, 60), cell(&h, 300.0, 60));
        drag_with(&mut h, from, to, PointerButton::Primary, 12);
        assert_eq!(notes(&h), [(384, 48, 62), (600, 6, 64)]);
    }

    #[test]
    fn a_sweep_follows_every_pointer_sample_from_the_press_to_the_release_unless_escape_calls_it_off() {
        let mut h = harness();
        for (start, key, len) in [(200, 60, 48), (115, 62, 20), (350, 60, 10)] {
            h.state_mut().exec("note.add", json!({"start": start, "key": key, "len": len}));
        }
        h.run_steps(2);
        let before = h.state().session.history().0.len();
        // The events of a frame go in together.
        let frame = |h: &mut Harness<'_, LoopcraftApp>, events: Vec<egui::Event>| {
            h.input_mut().events.extend(events);
            h.step();
        };
        let right = |pos: Pos2, pressed: bool| egui::Event::PointerButton { pos, button: PointerButton::Secondary, pressed, modifiers: Modifiers::NONE };
        let (c5, row) = (cell(&h, 0.0, 60), h.state().session.view.piano.key_height);
        let at = |tick: f32, key: u8| egui::Event::PointerMoved(c5 + vec2(tick, (60.0 - f32::from(key)) * row));
        let (start, end) = (cell(&h, 100.0, 60), cell(&h, 420.0, 60));
        let press = |h: &mut Harness<'_, LoopcraftApp>| frame(h, vec![egui::Event::PointerMoved(start), right(start, true)]);
        press(&mut h);
        // In the first frame after the press, before any drag can have been seen: up over the
        // short note on D, along E and down again, around the note on C, which the straight line
        // from the press to the frame's last point would cross.
        frame(&mut h, vec![at(110.0, 60), at(150.0, 64), at(300.0, 64), at(300.0, 60)]);
        // On along C to the release, in one frame with the last move.
        frame(&mut h, vec![egui::Event::PointerMoved(end), right(end, false)]);
        h.run_steps(2);
        assert_eq!(notes(&h), [(200, 48, 60)]);
        assert_eq!(h.state().session.history().0.len(), before + 1, "the whole drag is one undo step");
        h.state_mut().exec("edit.undo", json!({}));
        assert_eq!(notes(&h).len(), 3);

        // The press, then its only move and the release in one frame: still a sweep, along C.
        press(&mut h);
        frame(&mut h, vec![egui::Event::PointerMoved(end), right(end, false)]);
        h.run_steps(2);
        assert_eq!(notes(&h), [(115, 20, 62)]);
        h.state_mut().exec("edit.undo", json!({}));
        assert_eq!(notes(&h).len(), 3);

        // Pressed, moved and let go all in one frame: a sweep all the same.
        frame(&mut h, vec![egui::Event::PointerMoved(start), right(start, true), at(260.0, 60), egui::Event::PointerMoved(end), right(end, false)]);
        h.run_steps(2);
        assert_eq!(notes(&h), [(115, 20, 62)]);
        h.state_mut().exec("edit.undo", json!({}));

        // Let go on a note, further than a click may go and with no move before: that is the
        // sweep's, not a right-click on the note as well (which would take a note that moved into
        // the deleted ones' places).
        for (start, key) in [(600, 66), (700, 66)] {
            h.state_mut().exec("note.add", json!({"start": start, "key": key, "len": 48}));
        }
        h.run_steps(2);
        let on_short = cell(&h, 355.0, 60);
        press(&mut h);
        frame(&mut h, vec![right(on_short, false)]);
        h.run_steps(2);
        let mut left = notes(&h);
        left.sort_unstable();
        assert_eq!(left, [(115, 20, 62), (600, 48, 66), (700, 48, 66)]);
        for _ in 0..3 {
            h.state_mut().exec("edit.undo", json!({}));
        }
        assert_eq!(notes(&h).len(), 3);

        // The press decides, where it was: pressed on the keyboard and moved onto the grid in the
        // same frame, nothing is swept; pressed on the grid and moved onto the keyboard in the
        // same frame, the sweep goes on from there.
        let keys = pos2(rect_of(&h, "piano.grid").left() - 30.0, start.y);
        let (back, on_c) = (cell(&h, 150.0, 60), cell(&h, 260.0, 60));
        let before = h.state().session.history().0.len();
        frame(&mut h, vec![egui::Event::PointerMoved(keys), right(keys, true), egui::Event::PointerMoved(end)]);
        frame(&mut h, vec![right(end, false)]);
        h.run_steps(2);
        assert_eq!((notes(&h).len(), h.state().session.history().0.len()), (3, before));
        frame(&mut h, vec![egui::Event::PointerMoved(back), right(back, true), egui::Event::PointerMoved(keys)]);
        frame(&mut h, vec![egui::Event::PointerMoved(on_c)]);
        frame(&mut h, vec![right(on_c, false)]);
        h.run_steps(2);
        let mut left = notes(&h);
        left.sort_unstable();
        assert_eq!(left, [(115, 20, 62), (350, 10, 60)]);
        h.state_mut().exec("edit.undo", json!({}));
        assert_eq!(notes(&h).len(), 3);

        // Escape calls the sweep off: what the pointer crosses after it, with the button still held, stays.
        let before = h.state().session.history().0.len();
        press(&mut h);
        frame(&mut h, vec![at(160.0, 60)]);
        let escape = egui::Event::Key { key: Key::Escape, physical_key: None, pressed: true, repeat: false, modifiers: Modifiers::NONE };
        frame(&mut h, vec![escape]);
        frame(&mut h, vec![egui::Event::PointerMoved(end)]);
        assert!(h.state().widgets.iter().any(|w| w.0 == "piano.grid"), "the piano roll is still open");
        frame(&mut h, vec![right(end, false)]);
        h.run_steps(2);
        assert_eq!((notes(&h).len(), h.state().session.history().0.len()), (3, before));
    }

    #[test]
    fn a_sweep_takes_the_note_on_top_and_only_the_path_its_own_press_and_the_pointer_saw() {
        let mut h = harness();
        // The second note on C lies over the end of the first.
        let all = [(0, 192, 60), (96, 192, 60), (300, 48, 62), (500, 48, 60), (700, 48, 60)];
        for (start, len, key) in all {
            h.state_mut().exec("note.add", json!({"start": start, "key": key, "len": len}));
        }
        h.run_steps(2);
        assert_eq!(notes(&h), all);
        let frame = |h: &mut Harness<'_, LoopcraftApp>, events: Vec<egui::Event>| {
            h.input_mut().events.extend(events);
            h.step();
        };
        let right = |pos: Pos2, pressed: bool| egui::Event::PointerButton { pos, button: PointerButton::Secondary, pressed, modifiers: Modifiers::NONE };
        let moved = egui::Event::PointerMoved;

        // A movement within the overlap: the note on top goes, the one under it, out of sight
        // there, stays. (Once the one on top is gone, the one under it shows, and a further
        // movement over it would take it.)
        let (from, to) = (cell(&h, 100.0, 60), cell(&h, 188.0, 60));
        drag_with(&mut h, from, to, PointerButton::Secondary, 1);
        assert_eq!(notes(&h), [(0, 192, 60), (300, 48, 62), (500, 48, 60), (700, 48, 60)]);
        h.state_mut().exec("edit.undo", json!({}));

        // Pressed on a selected note and called off by Escape before it is a drag: letting go
        // where it was pressed is no right-click, which would have taken the selection.
        h.state_mut().piano.selected = vec![2, 3];
        h.run_steps(1);
        let on = cell(&h, 310.0, 62);
        let escape = egui::Event::Key { key: Key::Escape, physical_key: None, pressed: true, repeat: false, modifiers: Modifiers::NONE };
        frame(&mut h, vec![moved(on), right(on, true)]);
        frame(&mut h, vec![escape.clone()]);
        frame(&mut h, vec![right(on, false)]);
        h.run_steps(2);
        assert_eq!(notes(&h), all);
        h.state_mut().piano.selected.clear();

        // Pressed beside the note on D and drifted onto it, not as far as a drag, then called off:
        // going on to a drag after that takes nothing, not even what it drifted over before.
        let before = h.state().session.history().0.len();
        let (beside, onto, far) = (cell(&h, 297.0, 62), cell(&h, 301.0, 62), cell(&h, 380.0, 62));
        frame(&mut h, vec![moved(beside), right(beside, true)]);
        frame(&mut h, vec![moved(onto)]);
        frame(&mut h, vec![escape]);
        frame(&mut h, vec![moved(far)]);
        frame(&mut h, vec![right(far, false)]);
        h.run_steps(2);
        assert_eq!((notes(&h), h.state().session.history().0.len()), (all.to_vec(), before));

        // One sweep let go and the next pressed and moved in the same frame: the first takes what
        // its last stretch crosses (the note on D), the second the note it crosses, not the one
        // that note's place passes to; each is an undo step of its own.
        let (start, end) = (cell(&h, 280.0, 62), cell(&h, 360.0, 62));
        let (next, last) = (cell(&h, 480.0, 60), cell(&h, 560.0, 60));
        frame(&mut h, vec![moved(start), right(start, true)]);
        frame(&mut h, vec![moved(end), right(end, false), moved(next), right(next, true), moved(last)]);
        frame(&mut h, vec![right(last, false)]);
        h.run_steps(2);
        assert_eq!(notes(&h), [(0, 192, 60), (96, 192, 60), (700, 48, 60)]);
        assert_eq!(h.state().session.history().0.len(), before + 2);
        h.state_mut().exec("edit.undo", json!({}));
        assert_eq!(notes(&h), [(0, 192, 60), (96, 192, 60), (500, 48, 60), (700, 48, 60)]);
        h.state_mut().exec("edit.undo", json!({}));
        assert_eq!(notes(&h), all);

        // Both sweeps whole in one frame, press to release: the same, an undo step each.
        frame(&mut h, vec![moved(start), right(start, true), moved(end), right(end, false), moved(next), right(next, true), moved(last), right(last, false)]);
        h.run_steps(2);
        assert_eq!(notes(&h), [(0, 192, 60), (96, 192, 60), (700, 48, 60)]);
        assert_eq!(h.state().session.history().0.len(), before + 2);
        h.state_mut().exec("edit.undo", json!({}));
        assert_eq!(notes(&h), [(0, 192, 60), (96, 192, 60), (500, 48, 60), (700, 48, 60)]);
        h.state_mut().exec("edit.undo", json!({}));
        assert_eq!(notes(&h), all);

        // A sweep let go and a right-click on another note in the same frame, the pointer then
        // moving on over a third: the sweep takes the note on D, the right-click the note it was
        // let go on, and the third stays.
        let (on_last, over_third) = (cell(&h, 720.0, 60), cell(&h, 520.0, 60));
        frame(&mut h, vec![moved(start), right(start, true)]);
        frame(&mut h, vec![moved(end), right(end, false), moved(on_last), right(on_last, true), right(on_last, false), moved(over_third)]);
        h.run_steps(2);
        assert_eq!(notes(&h), [(0, 192, 60), (96, 192, 60), (500, 48, 60)]);
        h.state_mut().exec("edit.undo", json!({}));
        h.state_mut().exec("edit.undo", json!({}));
        assert_eq!(notes(&h), all);

        // The same, then a right-button drag from the keyboard let go over the third: that release
        // is no click, and the third stays.
        let keys = pos2(rect_of(&h, "piano.grid").left() - 30.0, over_third.y);
        frame(&mut h, vec![moved(start), right(start, true)]);
        frame(
            &mut h,
            vec![
                moved(end),
                right(end, false),
                moved(on_last),
                right(on_last, true),
                right(on_last, false),
                moved(keys),
                right(keys, true),
                moved(over_third),
                right(over_third, false),
            ],
        );
        h.run_steps(2);
        assert_eq!(notes(&h), [(0, 192, 60), (96, 192, 60), (500, 48, 60)]);
        h.state_mut().exec("edit.undo", json!({}));
        h.state_mut().exec("edit.undo", json!({}));
        assert_eq!(notes(&h), all);

        // A right-click between two sweeps that both end in one frame: all three take their notes.
        frame(&mut h, vec![moved(start), right(start, true)]);
        frame(
            &mut h,
            vec![
                moved(end),
                right(end, false),
                moved(on_last),
                right(on_last, true),
                right(on_last, false),
                moved(next),
                right(next, true),
                moved(last),
                right(last, false),
            ],
        );
        h.run_steps(2);
        assert_eq!(notes(&h), [(0, 192, 60), (96, 192, 60)]);
        for _ in 0..3 {
            h.state_mut().exec("edit.undo", json!({}));
        }
        assert_eq!(notes(&h), all);

        // A sweep let go while the piano roll is hidden is over: back open, a move across a note
        // with the button up takes nothing.
        let before = h.state().session.history().0.len();
        frame(&mut h, vec![moved(next), right(next, true)]);
        h.state_mut().exec("view.pianoRoll", json!({"open": false}));
        frame(&mut h, vec![right(next, false)]);
        h.state_mut().exec("view.pianoRoll", json!({"open": true}));
        frame(&mut h, vec![moved(last)]);
        h.run_steps(2);
        assert_eq!((notes(&h), h.state().session.history().0.len()), (all.to_vec(), before));

        // Out of the window with the button held and back elsewhere: what lies between where the
        // pointer left and where it came back stays, and the delete cursor is gone while it is out.
        let before = h.state().session.history().0.len();
        let (start, left_at, back, end) = (cell(&h, 620.0, 60), cell(&h, 600.0, 60), cell(&h, 450.0, 60), cell(&h, 440.0, 60));
        frame(&mut h, vec![moved(start), right(start, true)]);
        frame(&mut h, vec![moved(left_at)]);
        assert_eq!(h.state().piano.sweep.at(), Some(left_at));
        frame(&mut h, vec![egui::Event::PointerGone]);
        assert_eq!(h.state().piano.sweep.at(), None);
        frame(&mut h, vec![moved(back)]);
        assert_eq!(h.state().piano.sweep.at(), Some(back));
        frame(&mut h, vec![moved(end), right(end, false)]);
        h.run_steps(2);
        assert_eq!((notes(&h), h.state().session.history().0.len()), (all.to_vec(), before));

        let batch = |h: &mut Harness<'_, LoopcraftApp>, events| batch_with(h, events, |_| {});
        let history = |h: &Harness<'_, LoopcraftApp>| h.state().session.history().0.len();
        // A right-click on the overlap, then a sweep across only the end of the note on top, in
        // one batch: the click took that note, so the one under it stays.
        let (overlap, from, to) = (cell(&h, 150.0, 60), cell(&h, 240.0, 60), cell(&h, 330.0, 60));
        let sweep = [moved(from), right(from, true), moved(to), right(to, false)];
        let right_click = [moved(overlap), right(overlap, true), right(overlap, false)];
        batch(&mut h, [right_click.to_vec(), sweep.to_vec()].concat());
        assert_eq!((notes(&h), history(&h)), (vec![(0, 192, 60), (300, 48, 62), (500, 48, 60), (700, 48, 60)], before + 1));
        h.state_mut().exec("edit.undo", json!({}));
        assert_eq!(notes(&h), all);

        // A click elsewhere, the same sweep and then the right-click on the overlap, in one batch:
        // the sweep takes the note on top, then the right-click the one it uncovered, an undo step each.
        h.state_mut().session.view.piano.tool = Tool::Select;
        let elsewhere = cell(&h, 720.0, 60);
        let left = |pos: Pos2, pressed: bool| egui::Event::PointerButton { pos, button: PointerButton::Primary, pressed, modifiers: Modifiers::NONE };
        batch(&mut h, [vec![moved(elsewhere), left(elsewhere, true), left(elsewhere, false)], sweep.to_vec(), right_click.to_vec()].concat());
        assert_eq!((notes(&h), history(&h)), (vec![(300, 48, 62), (500, 48, 60), (700, 48, 60)], before + 2));
        h.state_mut().exec("edit.undo", json!({}));
        assert_eq!(notes(&h), [(0, 192, 60), (300, 48, 62), (500, 48, 60), (700, 48, 60)]);
        h.state_mut().exec("edit.undo", json!({}));
        assert_eq!(notes(&h), all);

        // A sweep and a scroll after its release, in one batch: the sweep takes what it crossed
        // where the notes were, before the scroll moves them.
        let (on_d, past_d, view_top) = (cell(&h, 290.0, 62), cell(&h, 360.0, 62), h.state().piano.top_key);
        let wheel = egui::Event::MouseWheel {
            unit: egui::MouseWheelUnit::Point,
            delta: vec2(0.0, -200.0),
            phase: egui::TouchPhase::Move,
            modifiers: Modifiers::NONE,
            source: egui::MouseWheelSource::Unknown,
        };
        batch(&mut h, vec![moved(on_d), right(on_d, true), moved(past_d), right(past_d, false), wheel]);
        assert_eq!((notes(&h), history(&h)), (vec![(0, 192, 60), (96, 192, 60), (500, 48, 60), (700, 48, 60)], before + 1));
        assert_ne!(h.state().piano.top_key, view_top, "the scroll came after");
        h.state_mut().exec("edit.undo", json!({}));
        // (Once the smooth scroll has played out.)
        h.run_steps(30);
        h.state_mut().piano.top_key = view_top;
        h.run_steps(2);

        // The window losing focus ends a sweep (its release goes elsewhere): back in focus, a move
        // across a note takes nothing.
        let focus = egui::Event::WindowFocused;
        frame(&mut h, vec![moved(next), right(next, true)]);
        frame(&mut h, vec![focus(false)]);
        frame(&mut h, vec![focus(true)]);
        frame(&mut h, vec![moved(last)]);
        h.run_steps(2);
        assert_eq!(h.state().piano.sweep.at(), None);
        frame(&mut h, vec![right(last, false)]);
        h.run_steps(2);
        assert_eq!((notes(&h), history(&h)), (all.to_vec(), before));

        // Nor is the release of a press cut off so a click: pressed on a note, out of focus and
        // back, and let go where it was pressed, the note stays. A fresh right-click takes it.
        let on = cell(&h, 720.0, 60);
        for events in [vec![moved(on), right(on, true)], vec![focus(false)], vec![focus(true)], vec![right(on, false)]] {
            frame(&mut h, events);
        }
        h.run_steps(2);
        assert_eq!((notes(&h), history(&h)), (all.to_vec(), before));
        frame(&mut h, vec![right(on, true), right(on, false)]);
        h.run_steps(2);
        assert_eq!((notes(&h), history(&h)), (vec![(0, 192, 60), (96, 192, 60), (300, 48, 62), (500, 48, 60)], before + 1));
    }

    #[test]
    fn tools_insert_and_remove_the_beat_selected_on_the_ruler() {
        let mut h = harness();
        for (start, len, key) in [(0, 192, 60), (192, 24, 64)] {
            h.state_mut().exec("note.add", json!({"start": start, "len": len, "key": key}));
        }
        let before = notes(&h);
        let ruler = rect_of(&h, "piano.ruler");
        let at = |tick| pos2(ruler.left() + tick, ruler.center().y);
        drag(&mut h, at(96.0), at(192.0));
        assert_eq!(h.state().session.view.piano.range, Some((96, 192)));
        click(&mut h, "piano.tools");
        click(&mut h, "piano.menu.sliceAndInsertSpace");
        let inserted = notes(&h);
        assert_eq!(inserted, [(0, 96, 60), (288, 24, 64), (192, 96, 60)]);
        click(&mut h, "piano.tools");
        click(&mut h, "piano.menu.deleteSpace");
        assert_eq!(notes(&h), [(0, 96, 60), (192, 24, 64), (96, 96, 60)]);
        h.state_mut().exec("edit.undo", json!({}));
        assert_eq!(notes(&h), inserted);
        h.state_mut().exec("edit.undo", json!({}));
        assert_eq!(notes(&h), before);
        drag(&mut h, at(96.0), at(192.0));
        click(&mut h, "piano.tools");
        click(&mut h, "piano.menu.insertSpace");
        assert_eq!(notes(&h), [(0, 192, 60), (288, 24, 64)]);
    }

    #[test]
    fn duplicate_repeats_the_notes_at_the_width_of_the_ruler_selection() {
        let mut h = harness();
        for start in [480, 528] {
            h.state_mut().exec("note.add", json!({"start": start, "len": 24, "key": 60}));
        }
        // With nothing selected, both notes repeat even though the ruler range is empty of notes.
        h.state_mut().session.view.piano.range = Some((0, 384));
        h.state_mut().invoke("note.duplicate");
        assert_eq!(notes(&h)[2..], [(864, 24, 60), (912, 24, 60)]);
        assert_eq!(h.state().piano.selected, [2, 3]);
        // Repeat again with just the new copies selected.
        h.state_mut().invoke("note.duplicate");
        assert_eq!(notes(&h)[4..], [(1248, 24, 60), (1296, 24, 60)]);
        assert_eq!(h.state().piano.selected, [4, 5]);
        // No time selection: the notes' own span, on the step grid.
        h.state_mut().session.view.piano.range = None;
        h.state_mut().piano.selected = vec![0, 1];
        h.state_mut().invoke("note.duplicate");
        assert_eq!(notes(&h)[6..], [(552, 24, 60), (600, 24, 60)]);
        // Behind the playlist tab, Ctrl+D ignores the hidden ruler and keeps the phrase span.
        h.state_mut().session.view.piano.range = Some((0, 384));
        h.state_mut().show_window(crate::Panel::Playlist);
        h.run_steps(3);
        h.state_mut().piano.selected = vec![0, 1];
        h.key_press_modifiers(Modifiers::COMMAND, Key::D);
        h.run_steps(3);
        assert_eq!(notes(&h)[8..], [(552, 24, 60), (600, 24, 60)]);
        // Back in sight, Ctrl+D repeats at the ruler's width again.
        h.state_mut().show_window(crate::Panel::PianoRoll);
        h.run_steps(3);
        h.state_mut().piano.selected = vec![0, 1];
        h.key_press_modifiers(Modifiers::COMMAND, Key::D);
        h.run_steps(3);
        assert_eq!(notes(&h)[10..], [(864, 24, 60), (912, 24, 60)]);
    }

    #[test]
    fn deleting_space_clears_selection_when_a_note_takes_a_removed_index() {
        let mut h = harness();
        for start in [96, 192] {
            h.state_mut().exec("note.add", json!({"start": start, "len": 24, "key": 72}));
        }
        h.run_steps(2);
        click_cell(&mut h, 100.0, 72, Modifiers::NONE);
        let ruler = rect_of(&h, "piano.ruler");
        let at = |tick| pos2(ruler.left() + tick, ruler.center().y);
        drag(&mut h, at(96.0), at(192.0));
        assert_eq!(h.state().piano.selected, [0]);
        click(&mut h, "piano.tools");
        click(&mut h, "piano.menu.deleteSpace");
        assert!(h.state().piano.selected.is_empty());
        press(&mut h, Modifiers::NONE, Key::Delete);
        assert_eq!(notes(&h), [(96, 24, 72)]);
    }

    #[test]
    fn stacked_duplicates_select_all_but_one_of_each_exact_stack() {
        let mut h = harness();
        for (len, key) in [(96, 60), (96, 60), (48, 60), (96, 64), (96, 60)] {
            h.state_mut().exec("note.add", json!({"start": 96, "len": len, "key": key}));
        }
        let before = notes(&h);
        h.run_steps(2);
        click(&mut h, "piano.tools");
        click_tool(&mut h, "Select stacked duplicates");
        assert_eq!(h.state().piano.selected, [1, 4]);
        press(&mut h, Modifiers::NONE, Key::Delete);
        assert_eq!(notes(&h), [(96, 96, 60), (96, 48, 60), (96, 96, 64)]);
        h.state_mut().exec("edit.undo", json!({}));
        assert_eq!(notes(&h), before);
    }

    #[test]
    fn a_large_stack_selected_still_draws_and_deletes() {
        let mut h = harness();
        h.state_mut().exec("note.add", json!({"start": 96, "len": 96, "key": 60}));
        // Doubled in place eleven times: one stack of 2048 notes in sight.
        for _ in 0..11 {
            h.state_mut().exec("note.duplicate", json!({"offset": 0}));
        }
        h.run_steps(2);
        click(&mut h, "piano.tools");
        click_tool(&mut h, "Select stacked duplicates");
        assert_eq!(h.state().piano.selected, (1..2048).collect::<Vec<_>>());
        press(&mut h, Modifiers::NONE, Key::Delete);
        assert_eq!(notes(&h), [(96, 96, 60)]);
    }

    #[test]
    fn tools_keyboard_navigation_follows_the_visible_order_at_both_window_heights() {
        for height in [900.0, 600.0] {
            let mut h = harness();
            h.set_size(vec2(1024.0, height));
            h.run_steps(3);
            h.ctx.memory_mut(|m| m.request_focus(egui::Id::unique("piano.tools")));
            h.key_press(Key::Enter);
            h.run_steps(4);
            for (key, item) in [(Key::G, "glue"), (Key::ArrowDown, "chord"), (Key::ArrowDown, "flip"), (Key::End, "invertSelection"), (Key::F, "flip")] {
                h.key_press(key);
                h.run_steps(3);
                let focused = h.ctx.memory(|m| m.focused()).and_then(|id| h.ctx.read_response(id)).expect("a menu entry has focus");
                let rect = rect_of(&h, &format!("piano.menu.{item}"));
                assert_eq!(focused.rect, rect, "{key:?} should focus {item} at height {height}");
                assert!(h.ctx.content_rect().contains(rect.center()), "{item} should be in view");
            }
        }
    }

    #[test]
    fn short_windows_can_scroll_from_the_first_tool_to_the_last() {
        for (height, context_menu) in [(800.0, false), (600.0, true)] {
            let mut h = harness();
            h.set_size(vec2(1024.0, height));
            h.state_mut().picker = Some(Box::new(|_| None));
            h.state_mut().exec("note.add", json!({"start": 96, "len": 24, "key": 72}));
            h.state_mut().session.view.piano.range = Some((0, 96));
            h.run_steps(3);
            if context_menu {
                let pos = rect_of(&h, "piano.grid").center();
                h.event(egui::Event::PointerMoved(pos));
                for pressed in [true, false] {
                    h.event(egui::Event::PointerButton { pos, button: PointerButton::Secondary, pressed, modifiers: Modifiers::NONE });
                }
                h.run_steps(3);
            } else {
                click(&mut h, "piano.tools");
            }
            let first = rect_of(&h, "piano.menu.insertSpace").center();
            let screen = h.ctx.content_rect();
            assert!(screen.contains(first));
            h.event(egui::Event::PointerMoved(first));
            h.event(egui::Event::MouseWheel {
                unit: egui::MouseWheelUnit::Point,
                delta: vec2(0.0, -1000.0),
                phase: egui::TouchPhase::Move,
                modifiers: Modifiers::NONE,
                source: egui::MouseWheelSource::Unknown,
            });
            h.run_steps(12);
            assert!(screen.contains(rect_of(&h, "piano.menu.invertSelection").center()));
            click(&mut h, "piano.menu.invertSelection");
            assert_eq!(h.state().piano.selected, [0]);
        }
    }

    #[test]
    fn score_export_is_hidden_without_a_file_picker() {
        let mut h = harness();
        click(&mut h, "piano.tools");
        let visible = |id: &str| h.state().widgets.iter().any(|w| w.0 == id);
        assert!(visible("piano.menu.quantize"));
        assert!(!visible("piano.menu.exportMidi"));
    }

    #[test]
    fn the_tools_menu_exports_the_displayed_score_with_its_leading_rest() {
        let mut h = harness();
        let app = h.state_mut();
        app.exec("pattern.add", json!({})).unwrap();
        let pattern = app.session.pattern;
        app.session.execute("channel.add", &json!({"kind": "triple-osc", "name": "Melody"})).unwrap();
        let melody = app.session.channel;
        for (start, len, key, vel) in [(120, 96, 72, 90_u8), (144, 24, 72, 80), (240, 24, 76, 64)] {
            app.exec("note.add", json!({"start": start, "len": len, "key": key, "vel": f32::from(vel) / 127.0})).unwrap();
        }
        app.session.execute("channel.add", &json!({"kind": "pluck", "name": "Bass"})).unwrap();
        app.exec("note.add", json!({"start": 0, "key": 36})).unwrap();
        let source = app.session.project.patterns[pattern].clone();
        let path = std::env::temp_dir().join(format!("loopcraft-piano-score-{}", std::process::id()));
        let name = path.to_str().unwrap().to_string();
        app.picker = Some(Box::new(move |dialog| {
            assert_eq!(dialog, crate::FileDialog::ExportMidi);
            Some(name.clone())
        }));
        h.run_steps(2);
        click(&mut h, "piano.channel");
        click(&mut h, &format!("piano.channel.{melody}"));
        h.state_mut().piano.selected = vec![1];
        click(&mut h, "piano.tools");
        click(&mut h, "piano.menu.exportMidi");

        let path = path.with_extension("mid");
        let app = h.state_mut();
        app.exec("pattern.add", json!({})).unwrap();
        app.exec("file.importMidi", json!({"path": path, "mode": "intoPattern", "channel": melody})).unwrap();
        let imported = &app.session.project.patterns[app.session.pattern].notes;
        let id = app.session.project.channels[melody].id;
        assert_eq!(imported.len(), 1);
        assert_eq!(imported[&id], source.notes[&id]);
        assert_eq!(app.session.project.patterns[pattern], source);
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn score_export_reports_omissions_and_preserves_the_file_when_no_notes_can_be_written() {
        let mut h = harness();
        let path = std::env::temp_dir().join(format!("loopcraft-score-omissions-{}.mid", std::process::id()));
        let name = path.to_str().unwrap().to_string();
        h.state_mut().picker = Some(Box::new(move |_| Some(name.clone())));
        let app = h.state_mut();
        app.exec("note.add", json!({"start": 0, "key": 60})).unwrap();
        app.exec("note.add", json!({"start": 48, "key": 62})).unwrap();
        app.exec("note.mute", json!({"indexes": [1]})).unwrap();
        app.exec("note.add", json!({"start": 96, "key": 64, "slide": true})).unwrap();

        click(&mut h, "piano.tools");
        click(&mut h, "piano.menu.exportMidi");
        let hint = &h.state().status;
        assert!(hint.contains("muted notes (1)") && hint.contains("slide notes (1)"), "{hint}");
        assert_eq!(h.state_mut().exec("file.midiInfo", json!({"path": path})).unwrap()["notes"], 1);
        let saved = std::fs::read(&path).unwrap();

        h.state_mut().exec("note.mute", json!({"indexes": [0]})).unwrap();
        click(&mut h, "piano.tools");
        click(&mut h, "piano.menu.exportMidi");
        let hint = &h.state().status;
        assert!(hint.contains("No exportable notes") && hint.contains("muted notes (2)") && hint.contains("slide notes (1)"), "{hint}");
        assert_eq!(std::fs::read(&path).unwrap(), saved);
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn the_slide_and_porta_switches_draw_their_notes_and_the_tools_menu_flips_them() {
        let mut h = harness();
        let kinds = |h: &Harness<'_, LoopcraftApp>| {
            let session = &h.state().session;
            session.project.patterns[0].notes[&session.project.channels[0].id].iter().map(|n| (n.slide, n.porta)).collect::<Vec<_>>()
        };
        let porta = |h: &Harness<'_, LoopcraftApp>| kinds(h).iter().map(|k| k.1).collect::<Vec<_>>();
        click(&mut h, "piano.porta");
        assert!(h.state().session.view.piano.porta);
        click_cell(&mut h, 100.0, 60, Modifiers::NONE);
        // Painted notes too, every one of the run.
        click(&mut h, "piano.tool.paint");
        let (from, to) = (cell(&h, 200.0, 62), cell(&h, 300.0, 62));
        drag(&mut h, from, to);
        let painted = porta(&h);
        assert!(painted.len() > 2 && painted.iter().all(|on| *on), "{painted:?}");
        click(&mut h, "piano.tool.draw");
        click(&mut h, "piano.porta");
        click_cell(&mut h, 500.0, 64, Modifiers::NONE);
        assert_eq!(porta(&h).last(), Some(&false), "switched off, plain notes again");
        // The note tools flip the selection.
        h.state_mut().piano.selected = vec![0];
        click(&mut h, "piano.tools");
        click_tool(&mut h, "Portamento on or off");
        assert_eq!(porta(&h).first(), Some(&false));
        assert_eq!(h.state().session.history().0.last(), Some(&"Portamento notes"));
        // Slide, next to Porta, draws slide notes; the two take over from each other.
        h.state_mut().piano.selected.clear();
        click(&mut h, "piano.porta");
        click(&mut h, "piano.slide");
        let set = &h.state().session.view.piano;
        assert!(set.slide && !set.porta, "one kind of note at a time");
        click_cell(&mut h, 700.0, 66, Modifiers::NONE);
        assert_eq!(kinds(&h).last(), Some(&(true, false)));
        click(&mut h, "piano.porta");
        let set = &h.state().session.view.piano;
        assert!(!set.slide && set.porta);
    }

    #[test]
    fn fitting_a_keyboard_keeps_the_end_keys_aligned_with_their_notes() {
        use egui::accesskit::{Role, Toggled};
        use egui_kittest::kittest::NodeT;
        let mut h = harness();
        for (start, key) in [(0, 82), (96, 108), (192, 21)] {
            h.state_mut().exec("note.add", json!({"start": start, "key": key, "len": 48}));
        }
        h.run_steps(3);
        h.state_mut().piano.selected = vec![0];
        let original = notes(&h);
        let before = (h.state().piano.top_key, h.state().session.view.piano.key_height);
        let open = |h: &mut Harness<'_, LoopcraftApp>| {
            click(h, "piano.view");
            click(h, "piano.view.keyboard");
            let rows = h.query_all_by_role(Role::MenuItemRadio);
            assert_eq!(rows.filter(|n| n.accesskit_node().toggled() == Some(Toggled::True)).count(), 1);
        };
        open(&mut h);
        assert_eq!(h.get_by_label("Free scrolling").accesskit_node().toggled(), Some(Toggled::True));
        let label = format!("61 keys ({}–{})", key_name(36), key_name(96));
        h.get_by_role_and_label(Role::MenuItemRadio, &label).focus();
        h.run_steps(3);
        h.key_press_modifiers(Modifiers::NONE, Key::Enter);
        h.run_steps(4);
        assert_eq!(h.state().session.inspect()["view"]["piano"]["keyboard_range"], json!([36, 96]));
        open(&mut h);
        assert_eq!(h.get_by_label(&label).accesskit_node().toggled(), Some(Toggled::True));
        click(&mut h, "piano.view.keyboard.88");
        h.set_size(vec2(1024.0, 600.0));
        h.run_steps(3);
        let grid = rect_of(&h, "piano.grid");
        let half_row = grid.height() / 88.0 / 2.0;
        for (id, pitch, y) in [("piano.note1", 108, grid.top() + half_row), ("piano.note2", 21, grid.bottom() - half_row)] {
            assert!(rect_of(&h, id).y_range().contains(y));
            let at = pos2(rect_of(&h, "piano.keys").center().x, y);
            hold_through(&mut h, &[at], Modifiers::NONE);
            assert_eq!(h.state().piano.previewing.map(|(_, key)| key), Some(pitch));
            release(&mut h, at, Modifiers::NONE);
        }
        open(&mut h);
        click(&mut h, "piano.view.keyboard.free");
        assert!(h.state().session.inspect()["view"]["piano"]["keyboard_range"].is_null());
        assert!(rect_of(&h, "piano.note0").contains(cell(&h, 24.0, 82)));
        assert_eq!((h.state().piano.top_key, h.state().session.view.piano.key_height), before);
        assert_eq!(notes(&h), original);
        assert_eq!(h.state().piano.selected, [0]);

        // A box dragged into the lane must not pick up the next, hidden key.
        h.state_mut().exec("note.add", json!({"start": 192, "key": 20, "len": 48}));
        open(&mut h);
        click(&mut h, "piano.view.keyboard.88");
        let last = rect_of(&h, "piano.note2");
        let path = [last.left_top() - vec2(6.0, 5.0), last.right_bottom() + vec2(6.0, 14.0)];
        drag_through(&mut h, &path, Modifiers::COMMAND);
        assert_eq!(h.state().piano.selected, [2]);
        press(&mut h, Modifiers::NONE, Key::Delete);
        assert_eq!(notes(&h), [(0, 48, 82), (96, 48, 108), (192, 48, 20)]);

        // D major: the B below the lowest C is hidden, so snap up to C sharp.
        open(&mut h);
        click(&mut h, "piano.view.keyboard.25");
        h.state_mut().exec("piano.scale", json!({"root": 2, "scale": "major", "draw": true}));
        let grid = rect_of(&h, "piano.grid");
        click_at(&mut h, pos2(grid.left() + 300.0, grid.bottom() - grid.height() / 50.0), Modifiers::NONE);
        assert_eq!(notes(&h).last().map(|n| n.2), Some(49));
    }

    #[test]
    fn the_strips_on_off_keys_tell_a_screen_reader_their_state_both_ways() {
        use egui::accesskit::Toggled;
        use egui_kittest::kittest::NodeT;
        let mut h = harness();
        let keys = [("Scale snap", "piano.scale.snap"), ("Ghost notes", "piano.ghosts"), ("Ghost lock", "piano.ghosts.lock"), ("Slide", "piano.slide")];
        let states = |h: &Harness<'_, LoopcraftApp>| keys.map(|(label, _)| h.get_by_label(label).accesskit_node().toggled());
        let before = states(&h);
        assert!(before.iter().all(Option::is_some), "{before:?}");
        for (_, id) in keys {
            click(&mut h, id);
        }
        let flipped = |state: Option<Toggled>| state.map(|on| if on == Toggled::True { Toggled::False } else { Toggled::True });
        assert_eq!(states(&h), before.map(flipped));
    }

    #[test]
    fn ghost_notes_are_grabbed_only_when_unlocked_and_the_strip_switches_channel() {
        let mut h = harness();
        h.state_mut().exec("note.add", json!({"channel": 2, "start": 96, "key": 64, "len": 96}));
        h.run_steps(2);
        // Locked, a click on a ghost draws through it.
        click_cell(&mut h, 120.0, 64, Modifiers::NONE);
        assert_eq!((h.state().session.channel, notes(&h)), (0, vec![(120, 48, 64)]));
        click(&mut h, "piano.ghosts.lock");
        assert!(!h.state().session.view.piano.ghost_lock);
        click_cell(&mut h, 180.0, 64, Modifiers::NONE);
        assert_eq!((h.state().session.channel, notes(&h)), (2, vec![(96, 96, 64)]), "unlocked, it edits the ghost's channel");
        click(&mut h, "piano.channel");
        click(&mut h, "piano.channel.1");
        assert_eq!(h.state().session.channel, 1);
        // The view: key rows grow within their limits, and the pattern is zoomed to fit.
        for _ in 0..8 {
            click(&mut h, "piano.view");
            click(&mut h, "piano.view.taller");
        }
        assert_eq!(h.state().session.view.piano.key_height, *KEY_HEIGHTS.end());
        click(&mut h, "piano.view");
        click(&mut h, "piano.view.fit");
        assert!(h.state().piano.px_per_tick > 2.0, "the one bar fills the grid");
    }

    #[test]
    fn the_lowest_key_scrolls_into_sight_at_every_key_height() {
        for row in [*KEY_HEIGHTS.start(), 13.0, *KEY_HEIGHTS.end()] {
            let mut h = harness();
            h.state_mut().exec("note.add", json!({"start": 0, "key": 0, "len": 96}));
            h.state_mut().session.view.piano.key_height = row;
            // Scrolled as far down as the keyboard goes, the pointer over the grid.
            h.state_mut().piano.top_key = 0.0;
            let grid = rect_of(&h, "piano.grid");
            h.event(egui::Event::PointerMoved(grid.center()));
            h.run_steps(3);
            let note = rect_of(&h, "piano.note0");
            assert!(note.height() >= row - 1.0 && grid.contains_rect(note), "key 0 at rows {row} high: {note:?} in {grid:?}");
            click_at(&mut h, pos2(grid.left() + 200.0, grid.bottom() - 2.0), Modifiers::NONE);
            assert_eq!(notes(&h).iter().map(|n| n.2).collect::<Vec<_>>(), [0, 0], "the bottom row is key 0 at rows {row} high");
        }
    }

    #[test]
    fn a_ctrl_shift_band_adds_to_the_selection_and_a_ctrl_band_replaces_it() {
        let mut h = harness();
        // A chord, a note between, and a later chord.
        for (start, key) in [(0, 72), (0, 76), (96, 74), (192, 72), (192, 76)] {
            h.state_mut().exec("note.add", json!({"start": start, "key": key, "len": 48}));
        }
        h.run_steps(2);
        // A band from empty space around each chord in turn, held with `modifiers` throughout.
        let band = |h: &mut Harness<'_, LoopcraftApp>, from: f32, modifiers: Modifiers| {
            let path = [cell(h, from, 79), cell(h, from + 70.0, 70)];
            drag_through(h, &path, modifiers);
        };
        band(&mut h, 2.0, Modifiers::COMMAND);
        assert_eq!(h.state().piano.selected, [0, 1]);
        band(&mut h, 180.0, Modifiers::COMMAND | Modifiers::SHIFT);
        assert_eq!(h.state().piano.selected, [0, 1, 3, 4], "the second band adds its chord");
        // Both chords go up a semitone; the note between stays where it was.
        assert!(h.state_mut().note_tool("note.transpose", json!({"semitones": 1})));
        h.run_steps(2);
        assert_eq!(notes(&h), [(0, 48, 73), (0, 48, 77), (96, 48, 74), (192, 48, 73), (192, 48, 77)]);
        // Without Shift a band selects just what it covers.
        band(&mut h, 180.0, Modifiers::COMMAND);
        assert_eq!(h.state().piano.selected, [3, 4]);
        h.state_mut().session.view.piano.tool = Tool::Select;
        band(&mut h, 2.0, Modifiers::NONE);
        assert_eq!(h.state().piano.selected, [0, 1]);
    }

    #[test]
    fn an_additive_band_discards_indexes_after_a_note_is_removed() {
        let mut h = harness();
        for start in [0, 96, 192] {
            h.state_mut().exec("note.add", json!({"start": start, "key": 72, "len": 48}));
        }
        h.run_steps(2);
        h.state_mut().piano.selected = vec![0];
        let path = [cell(&h, 180.0, 79), cell(&h, 250.0, 70)];
        let modifiers = Modifiers::COMMAND | Modifiers::SHIFT;
        hold_through(&mut h, &path, modifiers);
        assert_eq!(h.state().piano.selected, [0, 2]);
        h.state_mut().exec("note.remove", json!({"index": 0}));
        h.run_steps(2);
        release(&mut h, path[1], modifiers);
        assert!(h.state_mut().note_tool("note.transpose", json!({"semitones": 1})));
        assert_eq!(notes(&h), [(96, 48, 72), (192, 48, 73)]);
    }

    #[test]
    fn a_band_released_after_keyboard_deletion_leaves_surviving_notes_unselected() {
        let mut h = harness();
        for start in [0, 96, 192, 288, 384] {
            h.state_mut().exec("note.add", json!({"start": start, "key": 72, "len": 48}));
        }
        h.run_steps(2);
        h.state_mut().piano.selected = vec![0];
        let path = [cell(&h, 180.0, 79), cell(&h, 250.0, 70)];
        hold_through(&mut h, &path, Modifiers::COMMAND | Modifiers::SHIFT);
        h.ctx.memory_mut(|m| m.request_focus(egui::Id::unique("piano.grid")));
        h.run_steps(1);
        assert_eq!(h.state().piano.selected, [0, 2]);

        h.event(egui::Event::ModifiersChanged(Modifiers::NONE));
        h.key_down(Key::Delete);
        h.run_steps(1);
        release(&mut h, path[1], Modifiers::NONE);
        assert_eq!(notes(&h), [(96, 48, 72), (288, 48, 72), (384, 48, 72)]);
        assert!(h.state().piano.selected.is_empty());
    }

    #[test]
    fn the_right_edge_resizes_a_note_and_the_whole_selection_together() {
        let mut h = harness();
        h.state_mut().exec("note.add", json!({"start": 0, "key": 60, "len": 96}));
        h.state_mut().exec("note.add", json!({"start": 192, "key": 64, "len": 96}));
        h.run_steps(2);
        h.state_mut().piano.selected = vec![0, 1];
        h.run_steps(1);
        // Grab the first note's right edge (it ends at tick 96) and drag it out to tick 192.
        let before = h.state().session.history().0.len();
        let path = [cell(&h, 93.0, 60), cell(&h, 192.0, 60)];
        hold_through(&mut h, &path, Modifiers::NONE);
        // Held, it only previews: nothing has changed, and the notes can still be found by id.
        assert_eq!(notes(&h), [(0, 96, 60), (192, 96, 64)]);
        assert!(["piano.note0", "piano.note1"].iter().all(|id| h.state().widgets.iter().any(|w| w.0 == *id)), "the notes keep their ids");
        release(&mut h, path[1], Modifiers::NONE);
        // The grabbed note is now 192 long; the other grew by the same 96 ticks.
        assert_eq!(notes(&h), [(0, 192, 60), (192, 192, 64)]);
        // The whole gesture is one undo step.
        assert_eq!(h.state().session.history().0.len() - before, 1);
        assert!(h.state().piano.drag.is_none());
    }

    #[test]
    fn a_resize_stops_at_one_grid_cell_and_a_release_near_the_start_changes_nothing() {
        let mut h = harness();
        h.state_mut().exec("note.add", json!({"start": 0, "key": 60, "len": 96}));
        h.run_steps(2);
        // Drag the right edge far left, past the note's start: it stops at one grid cell, not gone.
        let path = [cell(&h, 93.0, 60), cell(&h, 10.0, 60)];
        drag_through(&mut h, &path, Modifiers::NONE);
        assert_eq!(notes(&h), [(0, 24, 60)], "the shortest note is one grid cell");
        // Drag it out again to a clear length.
        let path = [cell(&h, 21.0, 60), cell(&h, 150.0, 60)];
        drag_through(&mut h, &path, Modifiers::NONE);
        assert_eq!(notes(&h), [(0, 144, 60)]);
        // Let go back where the drag began: nothing changes.
        let path = [cell(&h, 141.0, 60), cell(&h, 220.0, 60), cell(&h, 142.0, 60)];
        drag_through(&mut h, &path, Modifiers::NONE);
        assert_eq!(notes(&h), [(0, 144, 60)], "a release near the start is a no-op");
    }

    #[test]
    fn a_resize_dragged_only_up_or_down_leaves_an_off_grid_length_alone() {
        let mut h = harness();
        h.state_mut().exec("note.add", json!({"start": 0, "key": 60, "len": 90}));
        h.run_steps(2);
        let path = [cell(&h, 88.0, 60), cell(&h, 88.0, 56)];
        drag_through(&mut h, &path, Modifiers::NONE);
        assert_eq!(notes(&h), [(0, 90, 60)]);
    }

    #[test]
    fn resized_lengths_keep_between_a_grid_cell_and_the_longest_there_is() {
        let note = |start, len| Note { start, len, ..Note::default() };
        let held = [(0, note(0, 96)), (1, note(96, 48)), (2, note(10, 200))];
        // The grabbed note ends at 48: it and the other held note both lose 48, the other down to a cell.
        assert_eq!(resized(&held[..2], 0, 48, 24), (-48, vec![(0, 48), (1, 24)]));
        // An end before the note's start is a cell long, never nothing.
        assert_eq!(resized(&held[..1], 0, 0, 24).1, [(0, 24)]);
        // Growing stops at the longest note there is.
        assert_eq!(resized(&[held[0].clone(), held[2].clone()], 0, u32::MAX, 24).1, [(0, MAX_TICK), (2, MAX_TICK)]);
        assert!(resized(&held, 7, 96, 24).1.is_empty(), "a note that is not held has no length");
    }

    const PHRASE: [(u32, u32, u8); 3] = [(24, 12, 60), (72, 24, 64), (192, 24, 67)];
    /// [`PHRASE`] stretched from 96 to 168: spacing and lengths doubled, the note left out as it was.
    const STRETCHED: [(u32, u32, u8); 3] = [(24, 24, 60), (120, 48, 64), (192, 24, 67)];

    /// The notes of [`PHRASE`], the first two selected: the stretch handle sits where they end (tick 96).
    fn phrase(h: &mut Harness<'_, LoopcraftApp>) -> Pos2 {
        for (start, len, key) in PHRASE {
            h.state_mut().exec("note.add", json!({"start": start, "key": key, "len": len}));
        }
        h.run_steps(2);
        h.state_mut().piano.selected = vec![0, 1];
        h.run_steps(2);
        let from = rect_of(h, "piano.stretch").center();
        assert_eq!(from.x, cell(h, 96.0, 60).x, "the handle sits where the selection ends");
        from
    }

    /// [`phrase`], with the stretch handle held and dragged to the tick `to`.
    fn stretching_phrase(h: &mut Harness<'_, LoopcraftApp>, to: f32) {
        let from = phrase(h);
        hold_through(h, &[from, from + vec2(10.0, 0.0), pos2(cell(h, to, 60).x, from.y)], Modifiers::NONE);
    }

    #[test]
    fn a_whole_stretch_in_one_frame_lands_as_one_step() {
        let mut h = harness();
        let from = phrase(&mut h);
        let (steps, revision) = (h.state().session.history().0.len(), h.state().session.revision);
        let to = pos2(cell(&h, 168.0, 60).x, from.y);
        h.event(egui::Event::PointerMoved(from));
        h.event(egui::Event::PointerButton { pos: from, button: PointerButton::Primary, pressed: true, modifiers: Modifiers::NONE });
        h.event(egui::Event::PointerMoved(to));
        h.event(egui::Event::PointerButton { pos: to, button: PointerButton::Primary, pressed: false, modifiers: Modifiers::NONE });
        h.run_steps(3);
        assert_eq!(notes(&h), STRETCHED);
        let session = &h.state().session;
        assert_eq!((session.history().0.len() - steps, session.revision - revision), (1, 1), "one undo step, one update");
    }

    #[test]
    fn the_keyboard_moves_the_phrase_end_a_grid_step_or_a_bar() {
        let mut h = harness();
        phrase(&mut h);
        h.ctx.memory_mut(|m| m.request_focus(egui::Id::unique("piano.stretch")));
        h.run_steps(2);
        let steps = h.state().session.history().0.len();
        // Three grid steps (a step is 24 ticks) take the end from 96 to 168.
        for _ in 0..3 {
            h.key_press(Key::ArrowRight);
            h.run_steps(2);
        }
        assert_eq!(notes(&h), STRETCHED);
        assert_eq!(h.state().session.history().0.len() - steps, 3, "a step each");
        // With Ctrl a bar: from 168 back to the shortest the phrase may be, a grid cell. The
        // roll's own Ctrl+Left (a move by a bar) leaves the notes alone meanwhile.
        h.event(egui::Event::PointerMoved(cell(&h, 600.0, 70)));
        h.key_press_modifiers(Modifiers::COMMAND, Key::ArrowLeft);
        h.run_steps(2);
        assert_eq!(notes(&h), [(24, 4, 60), (40, 8, 64), (192, 24, 67)]);
        h.state_mut().exec("edit.undo", json!({}));
        assert_eq!(notes(&h), STRETCHED, "one undo takes back one press");
    }

    fn focus_handle(h: &mut Harness<'_, LoopcraftApp>) {
        h.ctx.memory_mut(|m| m.request_focus(egui::Id::unique("piano.stretch")));
        h.run_steps(2);
    }

    /// Where the selected notes' phrase ends.
    fn phrase_end_of(h: &Harness<'_, LoopcraftApp>) -> u32 {
        notes(h)[..2].iter().map(|(start, len, _)| start + len).max().unwrap_or(0)
    }

    #[test]
    fn with_bar_snap_in_the_longest_time_signature_a_stretch_lands_by_drag_and_by_key() {
        let mut h = harness();
        h.state_mut().exec("pattern.timeSignature", json!({"name": "32/1"}));
        h.state_mut().exec("piano.snap", json!({"snap": "bar"}));
        let bar = h.state().session.project.bar_ticks();
        assert_eq!(bar, 12_288);
        h.state_mut().piano.px_per_tick = 0.05;
        for (start, len, key) in PHRASE {
            h.state_mut().exec("note.add", json!({"start": start, "key": key, "len": len}));
        }
        h.run_steps(2);
        h.state_mut().piano.selected = vec![0, 1];
        h.run_steps(2);
        // Dragged out to the first bar line, the phrase (24..96) is a bar long from 24.
        let (from, left) = (rect_of(&h, "piano.stretch").center(), rect_of(&h, "piano.grid").left());
        let steps = h.state().session.history().0.len();
        drag_through(&mut h, &[from, from + vec2(10.0, 0.0), pos2(left + bar as f32 * 0.05, from.y)], Modifiers::NONE);
        assert_eq!(notes(&h)[..2], [(24, 2048, 60), (8216, 4096, 64)]);
        assert_eq!(h.state().session.history().0.len() - steps, 1);
        // A key takes the end a bar further: the phrase is twice as long.
        focus_handle(&mut h);
        h.key_press(Key::ArrowRight);
        h.run_steps(2);
        assert_eq!(notes(&h)[..2], [(24, 4096, 60), (16408, 8192, 64)]);
        assert_eq!(h.state().session.history().0.len() - steps, 2);
    }

    #[test]
    fn the_keyboard_takes_the_phrase_end_out_of_sight_and_back_with_the_handle_in_view() {
        let mut h = harness();
        phrase(&mut h);
        // Playing with Auto scrolling on, the playhead stays on the first page meanwhile.
        h.state_mut().session.record.auto_scroll = true;
        h.state_mut().session.song_mode = false;
        h.state_mut().exec("transport.play", json!({}));
        focus_handle(&mut h);
        assert!(h.state().transport.playing);
        let steps = h.state().session.history().0.len();
        for end in [480, 864, 1248, 1632, 2016] {
            h.key_press_modifiers(Modifiers::COMMAND, Key::ArrowRight);
            h.run_steps(2);
            assert_eq!(phrase_end_of(&h), end);
            assert!(rect_of(&h, "piano.stretch").intersects(rect_of(&h, "piano.ruler")), "the handle stays in sight");
        }
        assert!(h.state().piano.scroll > 0.0, "the roll followed the end");
        for end in [1632, 1248, 864, 480, 96] {
            h.key_press_modifiers(Modifiers::COMMAND, Key::ArrowLeft);
            h.run_steps(2);
            assert_eq!(phrase_end_of(&h), end);
        }
        assert_eq!(h.state().session.history().0.len() - steps, 10, "a step each");
    }

    #[test]
    fn the_stretch_handle_scales_the_selected_phrase_in_one_undo_step() {
        let mut h = harness();
        stretching_phrase(&mut h, 168.0);
        let before = h.state().session.history().0.len();
        assert_eq!(notes(&h), [(24, 12, 60), (72, 24, 64), (192, 24, 67)], "held, it only previews");
        let at = pos2(cell(&h, 168.0, 60).x, rect_of(&h, "piano.stretch").center().y);
        release(&mut h, at, Modifiers::NONE);
        assert_eq!(notes(&h), [(24, 24, 60), (120, 48, 64), (192, 24, 67)], "spacing and lengths doubled; the note left out stays");
        assert_eq!(h.state().session.history().0.len() - before, 1, "one undo step");
        assert_eq!(h.state().piano.selected, [0, 1], "the phrase stays selected");
        h.state_mut().exec("edit.undo", json!({}));
        assert_eq!(notes(&h), [(24, 12, 60), (72, 24, 64), (192, 24, 67)]);
    }

    #[test]
    fn escape_or_a_release_where_it_began_lets_go_of_a_stretch() {
        let mut h = harness();
        stretching_phrase(&mut h, 168.0);
        key(&mut h, Key::Escape);
        let at = pos2(cell(&h, 168.0, 60).x, rect_of(&h, "piano.stretch").center().y);
        release(&mut h, at, Modifiers::NONE);
        assert_eq!(notes(&h), [(24, 12, 60), (72, 24, 64), (192, 24, 67)]);
        assert!(h.state().piano.stretching.is_none());
        h.state_mut().exec("note.clear", json!({}));
        stretching_phrase(&mut h, 96.0);
        let at = rect_of(&h, "piano.stretch").center();
        release(&mut h, at, Modifiers::NONE);
        assert_eq!(notes(&h), [(24, 12, 60), (72, 24, 64), (192, 24, 67)], "let go where it began");
    }

    /// Two notes a bar apart, both selected (and the notes `also` after them, not), and the pointer
    /// held on the first one's right edge and dragged out by half a bar: the resize is under way.
    fn resizing_two(h: &mut Harness<'_, LoopcraftApp>, also: &[Value]) {
        h.state_mut().exec("note.add", json!({"start": 0, "key": 60, "len": 96}));
        h.state_mut().exec("note.add", json!({"start": 192, "key": 64, "len": 96}));
        for note in also {
            h.state_mut().exec("note.add", note.clone());
        }
        h.run_steps(2);
        h.state_mut().piano.selected = vec![0, 1];
        h.run_steps(1);
        let path = [cell(h, 93.0, 60), cell(h, 144.0, 60)];
        hold_through(h, &path, Modifiers::NONE);
        assert!(matches!(h.state().piano.drag, Some(Drag::Resize { .. })), "the resize is under way");
    }

    fn key(h: &mut Harness<'_, LoopcraftApp>, key: Key) {
        for pressed in [true, false] {
            h.event(egui::Event::Key { key, physical_key: None, pressed, repeat: false, modifiers: Modifiers::NONE });
        }
        h.run_steps(2);
    }

    #[test]
    fn escape_lets_go_of_a_resize_without_a_change() {
        let mut h = harness();
        resizing_two(&mut h, &[]);
        key(&mut h, Key::Escape);
        let at = cell(&h, 144.0, 60);
        release(&mut h, at, Modifiers::NONE);
        assert_eq!(notes(&h), [(0, 96, 60), (192, 96, 64)]);
    }

    #[test]
    fn a_resize_whose_notes_were_deleted_under_it_changes_no_other_note() {
        let mut h = harness();
        resizing_two(&mut h, &[json!({"start": 384, "key": 67, "len": 48})]);
        // Delete takes the two selected notes away: the third moves down to the index the drag grabbed.
        key(&mut h, Key::Delete);
        assert_eq!(notes(&h), [(384, 48, 67)]);
        let at = cell(&h, 144.0, 60);
        release(&mut h, at, Modifiers::NONE);
        assert_eq!(notes(&h), [(384, 48, 67)], "the note left alone keeps its length");
    }

    #[test]
    fn a_resize_lets_go_when_the_window_loses_the_keyboard() {
        let mut h = harness();
        resizing_two(&mut h, &[]);
        h.input_mut().focused = false;
        h.run_steps(2);
        h.input_mut().focused = true;
        let at = cell(&h, 144.0, 60);
        release(&mut h, at, Modifiers::NONE);
        assert_eq!(notes(&h), [(0, 96, 60), (192, 96, 64)]);
    }

    #[test]
    fn zoomed_out_a_resize_by_one_grid_cell_still_lands() {
        let mut h = harness();
        zoomed_out_note(&mut h);
        // At this zoom a grid cell (24 ticks) is 1.2 points wide: well inside any pixel threshold.
        let at = |h: &Harness<'_, LoopcraftApp>, tick: f32| {
            let p = cell(h, 0.0, 60);
            pos2(p.x + tick * h.state().piano.px_per_tick, p.y)
        };
        // Grabbed by its right edge (the note's drawing stops a point short of its end), dragged far
        // out and back to one cell past its end.
        let path = [at(&h, 70.0), at(&h, 1200.0), at(&h, 120.0)];
        drag_through(&mut h, &path, Modifiers::NONE);
        let len = notes(&h)[0].1;
        assert!(len > 96 && len <= 120, "one cell longer, not dropped: {len}");
        // Straight from the edge to the line a cell further and let go at once: a move shorter, and
        // a press briefer, than any drag.
        let (from, to) = (at(&h, len as f32 - 26.0), at(&h, len as f32 + 24.0));
        let button = |pos, pressed| egui::Event::PointerButton { pos, button: PointerButton::Primary, pressed, modifiers: Modifiers::NONE };
        for event in [egui::Event::PointerMoved(from), button(from, true), egui::Event::PointerMoved(to), button(to, false)] {
            h.event(event);
            h.run_steps(1);
        }
        h.run_steps(2);
        assert_eq!(notes(&h), [(0, len + 24, 60)], "one cell longer again, and no note drawn where it was let go");
        // The same with the last move and the release in one frame.
        let len = len + 24;
        let (from, to) = (at(&h, len as f32 - 26.0), at(&h, len as f32 + 24.0));
        for event in [egui::Event::PointerMoved(from), button(from, true)] {
            h.event(event);
            h.run_steps(1);
        }
        h.input_mut().events.extend([egui::Event::PointerMoved(to), button(to, false)]);
        h.run_steps(3);
        assert_eq!(notes(&h), [(0, len + 24, 60)], "moved and let go together, it still resizes");
    }

    /// A note a bar long (0..96 on key 60), zoomed out to 0.05 points per tick on the step grid
    /// (Line's cell would be two bars at this zoom).
    fn zoomed_out_note(h: &mut Harness<'_, LoopcraftApp>) {
        h.state_mut().exec("note.add", json!({"start": 0, "key": 60, "len": 96}));
        h.state_mut().session.view.snap = Snap::Step;
        h.state_mut().piano.px_per_tick = 0.05;
        h.run_steps(2);
    }

    /// Where `tick` is on key 60's row, at the zoom of the view.
    fn at(h: &Harness<'_, LoopcraftApp>, tick: f32) -> Pos2 {
        let p = cell(h, 0.0, 60);
        pos2(p.x + tick * h.state().piano.px_per_tick, p.y)
    }

    fn button(pos: Pos2, pressed: bool, modifiers: Modifiers) -> egui::Event {
        egui::Event::PointerButton { pos, button: PointerButton::Primary, pressed, modifiers }
    }

    #[test]
    fn a_short_resize_that_comes_whole_in_one_frame_resizes_only_its_note() {
        let mut h = harness();
        zoomed_out_note(&mut h);
        let (from, to) = (at(&h, 70.0), at(&h, 120.0));
        let gesture = [egui::Event::PointerMoved(from), button(from, true, Modifiers::NONE), egui::Event::PointerMoved(to), button(to, false, Modifiers::NONE)];
        h.input_mut().events.extend(gesture);
        h.run_steps(3);
        assert_eq!(notes(&h), [(0, 120, 60)], "one cell longer, and no note drawn where it was let go");
    }

    #[test]
    fn a_release_on_the_starting_line_commits_nothing_however_the_pointer_moves_on() {
        let mut h = harness();
        zoomed_out_note(&mut h);
        let before = h.state().session.history().0.len();
        // Out and back to the grid line the press was on (70 and 80 both snap to 72).
        let path = [at(&h, 70.0), at(&h, 1200.0), at(&h, 80.0)];
        hold_through(&mut h, &path, Modifiers::NONE);
        // Let go there, and the pointer goes on in the same frame.
        h.input_mut().events.extend([button(path[2], false, Modifiers::NONE), egui::Event::PointerMoved(path[1])]);
        h.run_steps(3);
        assert_eq!((notes(&h), h.state().session.history().0.len()), (vec![(0, 96, 60)], before));
    }

    #[test]
    fn delete_or_escape_before_the_first_move_lets_go_of_the_press() {
        for key_pressed in [Key::Delete, Key::Escape] {
            let mut h = harness();
            // Two notes the same, one over the other; the top one is selected and pressed by its edge.
            for _ in 0..2 {
                h.state_mut().exec("note.add", json!({"start": 0, "key": 60, "len": 96}));
            }
            h.run_steps(2);
            h.state_mut().piano.selected = vec![1];
            h.run_steps(1);
            let (from, to) = (cell(&h, 93.0, 60), cell(&h, 192.0, 60));
            h.event(egui::Event::PointerMoved(from));
            h.event(button(from, true, Modifiers::NONE));
            h.run_steps(1);
            key(&mut h, key_pressed);
            let survivors = if key_pressed == Key::Delete { vec![(0, 96, 60)] } else { vec![(0, 96, 60); 2] };
            assert_eq!(notes(&h), survivors);
            // Dragged out and let go after that: neither the note pressed nor the one under it changes.
            drag_rest(&mut h, &[to]);
            assert_eq!(notes(&h), survivors, "after {key_pressed:?}");
        }
    }

    /// Moves the pointer already held through `path`, and lets go at its end.
    fn drag_rest(h: &mut Harness<'_, LoopcraftApp>, path: &[Pos2]) {
        for &to in path {
            h.event(egui::Event::PointerMoved(to));
            h.run_steps(1);
        }
        if let Some(&to) = path.last() {
            release(h, to, Modifiers::NONE);
        }
    }

    #[test]
    fn with_alt_a_short_resize_sets_the_length_to_the_tick() {
        let mut h = harness();
        h.state_mut().exec("note.add", json!({"start": 0, "key": 60, "len": 96}));
        h.run_steps(2);
        // Two points along the edge, to a tick short of the end: far less than a drag.
        let (from, to) = (cell(&h, 93.0, 60), cell(&h, 95.0, 60));
        // As quick as a click: the whole gesture in one frame.
        h.input_mut().events.extend([
            egui::Event::ModifiersChanged(Modifiers::ALT),
            egui::Event::PointerMoved(from),
            button(from, true, Modifiers::ALT),
            egui::Event::PointerMoved(to),
            button(to, false, Modifiers::ALT),
            // Alt comes up in the same frame: the release was made with it.
            egui::Event::ModifiersChanged(Modifiers::NONE),
        ]);
        h.run_steps(3);
        assert_eq!(notes(&h), [(0, 95, 60)], "resized freely");
        assert!(h.state().session.view.piano.dialog.is_none(), "not taken for an Alt+click");
    }

    #[test]
    fn a_short_release_on_the_line_it_was_pressed_on_is_a_click_on_the_note() {
        let mut h = harness();
        h.state_mut().exec("note.add", json!({"start": 0, "key": 60, "len": 90}));
        h.run_steps(2);
        // Pressed at 88 on the edge of a note ending at 90, let go at 91 just past it: both snap to 96.
        let (from, to) = (cell(&h, 88.0, 60), cell(&h, 91.0, 60));
        let gesture = |modifiers| [egui::Event::PointerMoved(from), button(from, true, modifiers), egui::Event::PointerMoved(to), button(to, false, modifiers)];
        h.input_mut().events.extend(gesture(Modifiers::NONE));
        h.run_steps(3);
        assert_eq!((notes(&h), h.state().piano.selected.clone()), (vec![(0, 90, 60)], vec![0]), "the note is selected, no note drawn");
        // Alt+click on the edge, where the button went down and came up, still opens the note's properties.
        h.input_mut().events.extend([
            egui::Event::ModifiersChanged(Modifiers::ALT),
            egui::Event::PointerMoved(from),
            button(from, true, Modifiers::ALT),
            button(from, false, Modifiers::ALT),
        ]);
        h.run_steps(1);
        h.input_mut().events.push(egui::Event::ModifiersChanged(Modifiers::NONE));
        h.run_steps(2);
        assert_eq!(h.state().session.view.piano.dialog.as_ref().map(|d| d.tool.as_str()), Some(PROPS));
        assert_eq!(notes(&h), [(0, 90, 60)]);
    }

    #[test]
    fn a_release_and_a_new_press_in_one_frame_keep_to_their_own_notes() {
        let mut h = harness();
        h.state_mut().exec("note.add", json!({"start": 0, "key": 60, "len": 96}));
        h.state_mut().exec("note.add", json!({"start": 192, "key": 64, "len": 96}));
        h.run_steps(2);
        // A held click in the middle of the first note; its release and a press on the second
        // note's edge come in one frame.
        let (a, b) = (cell(&h, 40.0, 60), cell(&h, 285.0, 64));
        h.event(egui::Event::PointerMoved(a));
        h.event(button(a, true, Modifiers::NONE));
        h.run_steps(1);
        h.input_mut().events.extend([button(a, false, Modifiers::NONE), egui::Event::PointerMoved(b), button(b, true, Modifiers::NONE)]);
        h.run_steps(2);
        assert_eq!(notes(&h), [(0, 96, 60), (192, 96, 64)], "the first release resizes nothing");
        // The second note changes on its own resize and release.
        let to = cell(&h, 384.0, 64);
        drag_rest(&mut h, &[to]);
        assert_eq!(notes(&h), [(0, 96, 60), (192, 192, 64)]);
    }

    #[test]
    fn a_short_resize_let_go_with_the_next_press_in_one_frame_lands_and_the_next_one_works() {
        let mut h = harness();
        zoomed_out_note(&mut h);
        h.state_mut().exec("note.add", json!({"start": 192, "key": 64, "len": 96}));
        h.run_steps(2);
        let on_64 = |h: &Harness<'_, LoopcraftApp>, tick: f32| pos2(at(h, tick).x, cell(h, 0.0, 64).y);
        // Pressed on the first note's edge; then, in one frame, a short move a cell out, the
        // release, and a press on the second note's edge.
        let (a, a_to, b) = (at(&h, 70.0), at(&h, 120.0), on_64(&h, 265.0));
        h.event(egui::Event::PointerMoved(a));
        h.event(button(a, true, Modifiers::NONE));
        h.run_steps(1);
        h.input_mut().events.extend([
            egui::Event::PointerMoved(a_to),
            button(a_to, false, Modifiers::NONE),
            egui::Event::PointerMoved(b),
            button(b, true, Modifiers::NONE),
        ]);
        h.run_steps(1);
        assert_eq!(notes(&h), [(0, 120, 60), (192, 96, 64)], "the first resize lands on its own release");
        let to = on_64(&h, 384.0);
        drag_rest(&mut h, &[to]);
        assert_eq!(notes(&h), [(0, 120, 60), (192, 192, 64)], "and the second press resizes its note");
    }

    #[test]
    fn a_resize_let_go_with_the_next_press_in_one_frame_leaves_that_press_its_own_resize() {
        let mut h = harness();
        h.state_mut().exec("note.add", json!({"start": 0, "key": 60, "len": 96}));
        h.state_mut().exec("note.add", json!({"start": 192, "key": 64, "len": 96}));
        h.run_steps(2);
        let path = [cell(&h, 93.0, 60), cell(&h, 144.0, 60)];
        hold_through(&mut h, &path, Modifiers::NONE);
        assert!(matches!(h.state().piano.drag, Some(Drag::Resize { .. })), "the first resize is under way");
        // Its release and a press on the second note's edge, in one frame.
        let b = cell(&h, 285.0, 64);
        h.input_mut().events.extend([button(path[1], false, Modifiers::NONE), egui::Event::PointerMoved(b), button(b, true, Modifiers::NONE)]);
        h.run_steps(1);
        assert_eq!(notes(&h), [(0, 144, 60), (192, 96, 64)]);
        let to = cell(&h, 384.0, 64);
        drag_rest(&mut h, &[to]);
        assert_eq!(notes(&h), [(0, 144, 60), (192, 192, 64)], "the second resize is not let go for the first one's change");
    }

    #[test]
    fn a_resize_let_go_and_a_whole_second_resize_in_one_frame_both_land() {
        let mut h = harness();
        h.state_mut().exec("note.add", json!({"start": 0, "key": 60, "len": 96}));
        h.state_mut().exec("note.add", json!({"start": 192, "key": 64, "len": 96}));
        h.run_steps(2);
        let path = [cell(&h, 93.0, 60), cell(&h, 144.0, 60)];
        hold_through(&mut h, &path, Modifiers::NONE);
        assert!(matches!(h.state().piano.drag, Some(Drag::Resize { .. })), "the first resize is under way");
        // Its release, then the second note's edge pressed, dragged out and let go, all in one frame.
        let (b, b_to) = (cell(&h, 285.0, 64), cell(&h, 384.0, 64));
        let none = Modifiers::NONE;
        let second = [egui::Event::PointerMoved(b), button(b, true, none), egui::Event::PointerMoved(b_to), button(b_to, false, none)];
        h.input_mut().events.push(button(path[1], false, none));
        h.input_mut().events.extend(second);
        h.run_steps(3);
        assert_eq!(notes(&h), [(0, 144, 60), (192, 192, 64)], "both resizes land");
        assert!(h.state().piano.drag.is_none() && h.state().piano.edge_press.is_none());

        // Again, with Escape between the second press and its release: the first lands, the second not.
        let path = [cell(&h, 141.0, 60), cell(&h, 192.0, 60)];
        hold_through(&mut h, &path, Modifiers::NONE);
        let (b, b_to) = (cell(&h, 381.0, 64), cell(&h, 480.0, 64));
        let escape = |pressed| egui::Event::Key { key: Key::Escape, physical_key: None, pressed, repeat: false, modifiers: none };
        let second =
            [egui::Event::PointerMoved(b), button(b, true, none), egui::Event::PointerMoved(b_to), escape(true), escape(false), button(b_to, false, none)];
        h.input_mut().events.push(button(path[1], false, none));
        h.input_mut().events.extend(second);
        h.run_steps(3);
        assert_eq!(notes(&h), [(0, 192, 60), (192, 192, 64)], "the first lands, the one Escape let go of does not");

        // And with the window losing the keyboard in that frame: neither lands.
        let path = [cell(&h, 189.0, 60), cell(&h, 240.0, 60)];
        hold_through(&mut h, &path, Modifiers::NONE);
        let second = [egui::Event::PointerMoved(b), button(b, true, none), egui::Event::PointerMoved(b_to), button(b_to, false, none)];
        h.input_mut().focused = false;
        h.input_mut().events.push(button(path[1], false, none));
        h.input_mut().events.extend(second);
        h.run_steps(3);
        h.input_mut().focused = true;
        h.run_steps(1);
        assert_eq!(notes(&h), [(0, 192, 60), (192, 192, 64)], "nothing lands without the keyboard");
    }

    #[test]
    fn a_resize_takes_the_notes_selected_when_it_was_pressed() {
        let mut h = harness();
        for (start, key) in [(0, 60), (192, 64), (384, 67)] {
            h.state_mut().exec("note.add", json!({"start": start, "key": key, "len": 96}));
        }
        h.run_steps(2);
        h.state_mut().piano.selected = vec![0];
        h.run_steps(1);
        let from = cell(&h, 93.0, 60);
        h.event(egui::Event::PointerMoved(from));
        h.event(button(from, true, Modifiers::NONE));
        h.run_steps(1);
        // Everything is selected after the press, before the first move.
        h.state_mut().piano.selected = vec![0, 1, 2];
        h.run_steps(1);
        let to = cell(&h, 192.0, 60);
        drag_rest(&mut h, &[to]);
        assert_eq!(notes(&h), [(0, 192, 60), (192, 96, 64), (384, 96, 67)], "only the note held at the press");
    }

    #[test]
    fn escape_lets_go_of_a_short_resize_and_its_release_draws_nothing() {
        let mut h = harness();
        zoomed_out_note(&mut h);
        let at = |h: &Harness<'_, LoopcraftApp>, tick: f32| {
            let p = cell(h, 0.0, 60);
            pos2(p.x + tick * h.state().piano.px_per_tick, p.y)
        };
        // From the edge to a cell past the end (empty grid), too short a move to be a drag; then
        // Escape, and the release there.
        let (from, to) = (at(&h, 70.0), at(&h, 120.0));
        let button = |pos, pressed| egui::Event::PointerButton { pos, button: PointerButton::Primary, pressed, modifiers: Modifiers::NONE };
        let escape = |pressed| egui::Event::Key { key: Key::Escape, physical_key: None, pressed, repeat: false, modifiers: Modifiers::NONE };
        for event in [egui::Event::PointerMoved(from), button(from, true), egui::Event::PointerMoved(to)] {
            h.event(event);
            h.run_steps(1);
        }
        assert!(matches!(h.state().piano.drag, Some(Drag::Resize { .. })), "the resize is under way");
        h.input_mut().events.extend([escape(true), escape(false)]);
        h.run_steps(1);
        h.event(button(to, false));
        h.run_steps(3);
        assert_eq!(notes(&h), [(0, 96, 60)], "no change, and no note drawn where it was let go");
    }

    #[test]
    fn delete_over_the_roll_with_the_release_in_one_frame_is_one_undo_step() {
        let mut h = harness();
        resizing_two(&mut h, &[]);
        let before = h.state().session.history().0.len();
        // The grid does not have the keyboard: Delete goes by the pointer being over the roll.
        let at = cell(&h, 144.0, 60);
        key_and_release(&mut h, Key::Delete, at);
        assert_eq!((notes(&h), h.state().session.history().0.len() - before), (vec![], 1), "deleted, not resized as well");
        h.state_mut().exec("edit.undo", json!({}));
        assert_eq!(notes(&h), [(0, 96, 60), (192, 96, 64)], "one undo brings them back as they were");
    }

    /// `key` pressed and the held pointer let go at `at`, in one frame: put in that frame's input
    /// directly, since the harness's own queue gives them a frame each.
    fn key_and_release(h: &mut Harness<'_, LoopcraftApp>, key: Key, at: Pos2) {
        let key_event = |pressed| egui::Event::Key { key, physical_key: None, pressed, repeat: false, modifiers: Modifiers::NONE };
        let release = egui::Event::PointerButton { pos: at, button: PointerButton::Primary, pressed: false, modifiers: Modifiers::NONE };
        h.input_mut().events.extend([key_event(true), release]);
        h.run_steps(1);
        h.event(key_event(false));
        h.run_steps(2);
    }

    #[test]
    fn escape_with_the_release_in_one_frame_changes_nothing() {
        let mut h = harness();
        resizing_two(&mut h, &[]);
        let before = h.state().session.history().0.len();
        let at = cell(&h, 144.0, 60);
        key_and_release(&mut h, Key::Escape, at);
        assert_eq!(notes(&h), [(0, 96, 60), (192, 96, 64)]);
        assert_eq!(h.state().session.history().0.len(), before, "no undo step");
    }

    #[test]
    fn delete_with_the_release_in_one_frame_resizes_no_note_that_took_the_place() {
        let mut h = harness();
        let also = [json!({"start": 384, "key": 67, "len": 48}), json!({"start": 576, "key": 69, "len": 48})];
        resizing_two(&mut h, &also);
        // With the keyboard on the grid, its keys come before the release in the frame.
        h.ctx.memory_mut(|m| m.request_focus(egui::Id::unique("piano.grid")));
        h.run_steps(1);
        let at = cell(&h, 144.0, 60);
        key_and_release(&mut h, Key::Delete, at);
        assert_eq!(notes(&h), [(384, 48, 67), (576, 48, 69)], "the notes left keep their lengths");
    }

    #[test]
    fn a_press_on_an_edge_lets_go_when_the_window_loses_the_keyboard_before_it_resizes() {
        let mut h = harness();
        h.state_mut().exec("note.add", json!({"start": 0, "key": 60, "len": 96}));
        h.run_steps(2);
        // Held on the edge, not yet across a grid line (nor long enough to be a drag): no resize yet.
        let from = cell(&h, 93.0, 60);
        h.event(egui::Event::PointerMoved(from));
        h.event(button(from, true, Modifiers::NONE));
        h.run_steps(1);
        assert!(h.state().piano.drag.is_none() && h.state().piano.edge_press.is_some(), "a press waiting on the edge");
        // One frame without the keyboard.
        h.input_mut().focused = false;
        h.run_steps(1);
        h.input_mut().focused = true;
        let to = cell(&h, 192.0, 60);
        drag_rest(&mut h, &[to]);
        assert_eq!(notes(&h), [(0, 96, 60)], "the rest of the press resizes nothing");
    }

    #[test]
    fn escape_or_a_lost_keyboard_lets_go_of_an_edge_press_that_came_with_a_release() {
        for lose_keyboard in [false, true] {
            let mut h = harness();
            h.state_mut().exec("note.add", json!({"start": 0, "key": 60, "len": 96}));
            h.state_mut().exec("note.add", json!({"start": 192, "key": 64, "len": 96}));
            h.run_steps(2);
            let path = [cell(&h, 93.0, 60), cell(&h, 144.0, 60)];
            hold_through(&mut h, &path, Modifiers::NONE);
            assert!(matches!(h.state().piano.drag, Some(Drag::Resize { .. })), "the first resize is under way");
            // Its release and a press on the second note's edge in one frame, and in it Escape, or
            // the window losing the keyboard, while that press is still held.
            let b = cell(&h, 285.0, 64);
            let escape = |pressed| egui::Event::Key { key: Key::Escape, physical_key: None, pressed, repeat: false, modifiers: Modifiers::NONE };
            h.input_mut().events.extend([button(path[1], false, Modifiers::NONE), egui::Event::PointerMoved(b), button(b, true, Modifiers::NONE)]);
            if lose_keyboard {
                h.input_mut().focused = false;
            } else {
                h.input_mut().events.extend([escape(true), escape(false)]);
            }
            h.run_steps(1);
            h.input_mut().focused = true;
            let to = cell(&h, 384.0, 64);
            drag_rest(&mut h, &[to]);
            assert_eq!(notes(&h)[1], (192, 96, 64), "the second press resizes nothing (lost keyboard: {lose_keyboard})");
        }
    }

    #[test]
    fn a_press_that_closes_the_menu_does_not_resize() {
        let mut h = harness();
        h.state_mut().exec("note.add", json!({"start": 0, "key": 60, "len": 96}));
        h.run_steps(2);
        let pos = rect_of(&h, "piano.grid").center();
        h.event(egui::Event::PointerMoved(pos));
        for pressed in [true, false] {
            h.event(egui::Event::PointerButton { pos, button: PointerButton::Secondary, pressed, modifiers: Modifiers::NONE });
        }
        h.run_steps(3);
        assert!(h.state().widgets.iter().any(|w| w.0 == "piano.menu.quantize"), "the menu is open");
        let path = [cell(&h, 93.0, 60), cell(&h, 192.0, 60)];
        drag_through(&mut h, &path, Modifiers::NONE);
        assert_eq!(notes(&h), [(0, 96, 60)], "the press only closes the menu");
    }

    #[test]
    fn alt_let_go_after_the_button_in_one_frame_still_opens_the_properties() {
        let mut h = harness();
        h.state_mut().exec("note.add", json!({"start": 0, "key": 60, "len": 90}));
        h.state_mut().exec("note.add", json!({"start": 192, "key": 64, "len": 96}));
        h.run_steps(2);
        // Alt+click on the first note's edge, with Alt let go in the same frame as the button.
        let from = cell(&h, 88.0, 60);
        let alt_click = [
            egui::Event::ModifiersChanged(Modifiers::ALT),
            egui::Event::PointerMoved(from),
            button(from, true, Modifiers::ALT),
            button(from, false, Modifiers::ALT),
            egui::Event::ModifiersChanged(Modifiers::NONE),
        ];
        h.input_mut().events.extend(alt_click.clone());
        h.run_steps(3);
        let dialog = |h: &Harness<'_, LoopcraftApp>| h.state().session.view.piano.dialog.as_ref().map(|d| d.tool.clone());
        assert_eq!(dialog(&h).as_deref(), Some(PROPS), "made with Alt, the click asks about the note");
        h.state_mut().session.view.piano.dialog = None;
        h.run_steps(1);
        // The same click coming in the frame a resize of the second note is let go.
        let path = [cell(&h, 285.0, 64), cell(&h, 336.0, 64)];
        hold_through(&mut h, &path, Modifiers::NONE);
        h.input_mut().events.push(button(path[1], false, Modifiers::NONE));
        h.input_mut().events.extend(alt_click);
        h.run_steps(3);
        assert_eq!(notes(&h), [(0, 90, 60), (192, 144, 64)], "the resize lands, the click resizes nothing");
        assert_eq!(dialog(&h).as_deref(), Some(PROPS), "and the click still asks about its note");
        assert_eq!(h.state().piano.selected, [0]);
    }

    #[test]
    fn a_release_on_the_line_it_began_on_changes_nothing_after_a_scroll() {
        let mut h = harness();
        h.state_mut().exec("note.add", json!({"start": 0, "key": 60, "len": 90}));
        h.run_steps(2);
        // Pressed at 88 on the edge of a note ending at 90 (the line at 96), and dragged out.
        let path = [cell(&h, 88.0, 60), cell(&h, 160.0, 60)];
        hold_through(&mut h, &path, Modifiers::NONE);
        assert!(matches!(h.state().piano.drag, Some(Drag::Resize { .. })), "the resize is under way");
        // The view scrolls half a bar on, and the pointer goes back to the line at 96.
        h.state_mut().piano.scroll = 48.0;
        h.run_steps(1);
        let back = cell(&h, 96.0 - 48.0, 60);
        drag_rest(&mut h, &[back]);
        assert_eq!(notes(&h), [(0, 90, 60)], "let go on the line it began on, at any scroll");
    }

    /// The Properties dialog open, if one is: its tool, and the note's length it shows.
    fn props_dialog(h: &Harness<'_, LoopcraftApp>) -> Option<(String, Option<u64>)> {
        h.state().session.view.piano.dialog.as_ref().map(|d| (d.tool.clone(), d.params.get("len").and_then(Value::as_u64)))
    }

    #[test]
    fn an_edge_click_goes_by_the_shift_and_ctrl_its_release_was_made_with() {
        let mut h = harness();
        h.state_mut().exec("note.add", json!({"start": 0, "key": 60, "len": 90}));
        h.state_mut().exec("note.add", json!({"start": 192, "key": 64, "len": 96}));
        h.run_steps(2);
        let from = cell(&h, 88.0, 60);
        // Alt+click on the edge, and Shift or Ctrl going down after the release in the same frame.
        for after in [Modifiers::SHIFT, Modifiers::COMMAND] {
            h.state_mut().session.view.piano.dialog = None;
            h.state_mut().piano.selected.clear();
            h.run_steps(1);
            h.input_mut().events.extend([
                egui::Event::ModifiersChanged(Modifiers::ALT),
                egui::Event::PointerMoved(from),
                button(from, true, Modifiers::ALT),
                button(from, false, Modifiers::ALT),
                egui::Event::ModifiersChanged(after),
            ]);
            h.run_steps(1);
            h.input_mut().events.push(egui::Event::ModifiersChanged(Modifiers::NONE));
            h.run_steps(2);
            assert_eq!(props_dialog(&h).map(|d| d.0).as_deref(), Some(PROPS), "{after:?} after the release");
        }
        // With both notes selected: Shift held at the press and let go before the release, Alt
        // throughout. The release says Alt alone: the properties of the whole selection.
        let resize_second = |h: &mut Harness<'_, LoopcraftApp>| {
            let path = [cell(h, 285.0, 64), cell(h, 285.0, 64)];
            hold_through(h, &path, Modifiers::NONE);
        };
        for deferred in [false, true] {
            h.state_mut().session.view.piano.dialog = None;
            h.state_mut().piano.selected = vec![0, 1];
            h.run_steps(1);
            if deferred {
                // In the frame a press on the second note is let go.
                resize_second(&mut h);
                let at = cell(&h, 285.0, 64);
                h.input_mut().events.push(button(at, false, Modifiers::NONE));
            }
            let shift_alt = Modifiers::SHIFT | Modifiers::ALT;
            h.input_mut().events.extend([
                egui::Event::ModifiersChanged(shift_alt),
                egui::Event::PointerMoved(from),
                button(from, true, shift_alt),
                egui::Event::ModifiersChanged(Modifiers::ALT),
                button(from, false, Modifiers::ALT),
            ]);
            h.run_steps(1);
            h.input_mut().events.push(egui::Event::ModifiersChanged(Modifiers::NONE));
            h.run_steps(2);
            assert_eq!(props_dialog(&h).map(|d| d.0).as_deref(), Some(PROPS_MANY), "the selection's properties (deferred: {deferred})");
            assert_eq!(h.state().piano.selected, [0, 1], "the selection kept (deferred: {deferred})");
        }
    }

    #[test]
    fn an_alt_click_on_a_note_just_resized_shows_its_new_length() {
        let mut h = harness();
        h.state_mut().exec("note.add", json!({"start": 0, "key": 60, "len": 96}));
        h.run_steps(2);
        let path = [cell(&h, 93.0, 60), cell(&h, 144.0, 60)];
        hold_through(&mut h, &path, Modifiers::NONE);
        assert!(matches!(h.state().piano.drag, Some(Drag::Resize { .. })), "the resize is under way");
        // Its release, and an Alt+click on the note's new edge, in one frame.
        let edge = cell(&h, 141.0, 60);
        h.input_mut().events.extend([
            button(path[1], false, Modifiers::NONE),
            egui::Event::ModifiersChanged(Modifiers::ALT),
            egui::Event::PointerMoved(edge),
            button(edge, true, Modifiers::ALT),
            button(edge, false, Modifiers::ALT),
        ]);
        h.run_steps(1);
        h.input_mut().events.push(egui::Event::ModifiersChanged(Modifiers::NONE));
        h.run_steps(2);
        assert_eq!(notes(&h), [(0, 144, 60)], "the resize lands");
        assert_eq!(props_dialog(&h), Some((PROPS.to_string(), Some(144))), "the dialog shows the length it has now");
    }

    #[test]
    fn an_edge_click_after_a_short_scroll_stays_on_its_note() {
        let mut h = harness();
        h.state_mut().exec("note.add", json!({"start": 0, "key": 60, "len": 96}));
        h.run_steps(2);
        // Pressed on the edge, 3 ticks short of the end.
        let from = cell(&h, 93.0, 60);
        h.event(egui::Event::PointerMoved(from));
        h.event(button(from, true, Modifiers::NONE));
        h.run_steps(1);
        // The view scrolls 4 ticks on: the note is no longer under where the press landed. Let go on
        // the same tick (4 points back: short of a drag).
        h.state_mut().piano.scroll = 4.0;
        h.run_steps(1);
        let to = cell(&h, 89.0, 60);
        h.event(egui::Event::PointerMoved(to));
        h.event(button(to, false, Modifiers::NONE));
        h.run_steps(2);
        assert_eq!(notes(&h), [(0, 96, 60)], "a click on the note, not a note drawn where it was");
        assert_eq!(h.state().piano.selected, [0], "the note it pressed is selected");
    }

    #[test]
    fn an_edge_click_pressed_with_ctrl_goes_by_the_alt_it_was_let_go_with() {
        let mut h = harness();
        for (start, key) in [(0, 60), (192, 64), (384, 67)] {
            h.state_mut().exec("note.add", json!({"start": start, "key": key, "len": 90}));
        }
        h.run_steps(2);
        let from = cell(&h, 88.0, 60);
        // Ctrl down at the press, let go before the button, which comes up with Alt alone; Alt
        // comes up right after it, in the same frame.
        let ctrl_then_alt = [
            egui::Event::ModifiersChanged(Modifiers::COMMAND),
            egui::Event::PointerMoved(from),
            button(from, true, Modifiers::COMMAND),
            egui::Event::ModifiersChanged(Modifiers::ALT),
            button(from, false, Modifiers::ALT),
            egui::Event::ModifiersChanged(Modifiers::NONE),
        ];
        // On its own, on a note in a two-note selection: the selection's properties.
        h.state_mut().piano.selected = vec![0, 1];
        h.run_steps(1);
        h.input_mut().events.extend(ctrl_then_alt.clone());
        h.run_steps(3);
        assert_eq!(props_dialog(&h).map(|d| d.0).as_deref(), Some(PROPS_MANY), "the selection's properties");
        assert_eq!(h.state().piano.selected, [0, 1]);
        assert_eq!(notes(&h), [(0, 90, 60), (192, 90, 64), (384, 90, 67)], "nothing resized");
        // In the frame a resize of the third note is let go: that note alone is selected then, and
        // the click asks about the note it pressed.
        h.state_mut().session.view.piano.dialog = None;
        h.run_steps(1);
        let path = [cell(&h, 471.0, 67), cell(&h, 528.0, 67)];
        hold_through(&mut h, &path, Modifiers::NONE);
        assert!(matches!(h.state().piano.drag, Some(Drag::Resize { .. })), "the resize is under way");
        h.input_mut().events.push(button(path[1], false, Modifiers::NONE));
        h.input_mut().events.extend(ctrl_then_alt);
        h.run_steps(3);
        assert_eq!(notes(&h), [(0, 90, 60), (192, 90, 64), (384, 144, 67)], "the resize lands");
        assert_eq!(props_dialog(&h), Some((PROPS.to_string(), Some(90))), "the pressed note's properties");
        assert_eq!(h.state().piano.selected, [0]);
    }

    #[test]
    fn a_ctrl_drag_from_a_note_edge_selects_and_resizes_nothing() {
        let mut h = harness();
        h.state_mut().exec("note.add", json!({"start": 0, "key": 60, "len": 96}));
        h.state_mut().exec("note.add", json!({"start": 192, "key": 64, "len": 96}));
        h.run_steps(2);
        // Ctrl held from the press on the first note's edge through the whole drag.
        let ctrl = Modifiers::COMMAND;
        let path = [cell(&h, 93.0, 60), cell(&h, 200.0, 62), cell(&h, 300.0, 65)];
        h.event_modifiers(egui::Event::PointerMoved(path[0]), ctrl);
        h.event_modifiers(button(path[0], true, ctrl), ctrl);
        h.run_steps(1);
        for &to in &path[1..] {
            h.event_modifiers(egui::Event::PointerMoved(to), ctrl);
            h.run_steps(1);
        }
        assert!(matches!(h.state().piano.drag, Some(Drag::Select { .. })), "a selection box, not a resize");
        h.event_modifiers(button(path[2], false, ctrl), ctrl);
        h.run_steps(2);
        assert_eq!(notes(&h), [(0, 96, 60), (192, 96, 64)], "nothing resized");
        assert!(!h.state().piano.selected.is_empty(), "the box selected what it crossed");
    }

    #[test]
    fn a_drag_pressed_on_an_edge_with_ctrl_selects_even_with_ctrl_let_go() {
        let mut h = harness();
        for (start, key) in [(0, 60), (192, 64), (384, 67)] {
            h.state_mut().exec("note.add", json!({"start": start, "key": key, "len": 90}));
        }
        h.run_steps(2);
        // Pressed on the first note's edge with Ctrl, Ctrl let go, then dragged over the second note.
        let ctrl = Modifiers::COMMAND;
        let path = [cell(&h, 88.0, 60), cell(&h, 200.0, 62), cell(&h, 300.0, 65)];
        h.event_modifiers(egui::Event::PointerMoved(path[0]), ctrl);
        h.event_modifiers(button(path[0], true, ctrl), ctrl);
        h.run_steps(1);
        drag_rest(&mut h, &path[1..]);
        assert_eq!(notes(&h), [(0, 90, 60), (192, 90, 64), (384, 90, 67)], "a selection box, not a resize");
        assert_eq!(h.state().piano.selected, [0, 1], "the box selects what it crossed");

        // The same box, made in one frame with the release of a resize of the third note.
        let resize = [cell(&h, 471.0, 67), cell(&h, 528.0, 67)];
        hold_through(&mut h, &resize, Modifiers::NONE);
        assert!(matches!(h.state().piano.drag, Some(Drag::Resize { .. })), "the resize is under way");
        h.input_mut().events.extend([
            button(resize[1], false, Modifiers::NONE),
            egui::Event::ModifiersChanged(ctrl),
            egui::Event::PointerMoved(path[0]),
            button(path[0], true, ctrl),
            egui::Event::ModifiersChanged(Modifiers::NONE),
            egui::Event::PointerMoved(path[2]),
            button(path[2], false, Modifiers::NONE),
        ]);
        h.run_steps(3);
        assert_eq!(notes(&h), [(0, 90, 60), (192, 90, 64), (384, 144, 67)], "the resize lands, the box resizes nothing");
        assert_eq!(h.state().piano.selected, [0, 1], "and the box selects what it crossed");
    }

    #[test]
    fn a_click_in_the_frame_a_ctrl_box_from_an_edge_is_let_go_draws_its_note() {
        let mut h = harness();
        h.state_mut().exec("note.add", json!({"start": 0, "key": 60, "len": 96}));
        h.state_mut().exec("note.add", json!({"start": 192, "key": 64, "len": 96}));
        h.run_steps(2);
        // A box from the first note's edge, Ctrl held throughout.
        let ctrl = Modifiers::COMMAND;
        let path = [cell(&h, 93.0, 60), cell(&h, 200.0, 62), cell(&h, 300.0, 65)];
        h.event_modifiers(egui::Event::PointerMoved(path[0]), ctrl);
        h.event_modifiers(button(path[0], true, ctrl), ctrl);
        h.run_steps(1);
        for &to in &path[1..] {
            h.event_modifiers(egui::Event::PointerMoved(to), ctrl);
            h.run_steps(1);
        }
        assert!(matches!(h.state().piano.drag, Some(Drag::Select { .. })), "the box is under way");
        // Its release with Ctrl, and a click on empty grid without it, in one frame.
        let empty = cell(&h, 600.0, 70);
        h.input_mut().events.extend([
            button(path[2], false, ctrl),
            egui::Event::ModifiersChanged(Modifiers::NONE),
            egui::Event::PointerMoved(empty),
            button(empty, true, Modifiers::NONE),
            button(empty, false, Modifiers::NONE),
        ]);
        h.run_steps(3);
        assert_eq!(notes(&h).len(), 3, "the click draws a note: {:?}", notes(&h));
        assert_eq!(&notes(&h)[..2], [(0, 96, 60), (192, 96, 64)], "the box resized nothing");
    }

    #[test]
    fn a_ctrl_box_from_an_edge_dragged_and_let_go_in_one_frame_selects_and_lets_the_next_click_draw() {
        let mut h = harness();
        h.state_mut().exec("note.add", json!({"start": 0, "key": 60, "len": 96}));
        h.state_mut().exec("note.add", json!({"start": 192, "key": 64, "len": 96}));
        h.run_steps(2);
        let ctrl = Modifiers::COMMAND;
        let path = [cell(&h, 93.0, 60), cell(&h, 300.0, 65)];
        let press = |h: &mut Harness<'_, LoopcraftApp>| {
            h.event_modifiers(egui::Event::PointerMoved(path[0]), ctrl);
            h.event_modifiers(button(path[0], true, ctrl), ctrl);
            h.run_steps(1);
        };
        // Pressed on the first note's edge with Ctrl; the first move past the drag threshold and
        // the release come in one frame, so egui starts no drag.
        press(&mut h);
        h.input_mut().events.extend([egui::Event::PointerMoved(path[1]), button(path[1], false, ctrl)]);
        h.run_steps(3);
        assert_eq!(notes(&h), [(0, 96, 60), (192, 96, 64)], "nothing resized");
        assert_eq!(h.state().piano.selected, [0, 1], "the box selects what it crossed");

        // The same, with a click on empty grid without Ctrl after it in that frame.
        h.state_mut().piano.selected.clear();
        press(&mut h);
        let empty = cell(&h, 600.0, 70);
        h.input_mut().events.extend([
            egui::Event::PointerMoved(path[1]),
            button(path[1], false, ctrl),
            egui::Event::ModifiersChanged(Modifiers::NONE),
            egui::Event::PointerMoved(empty),
            button(empty, true, Modifiers::NONE),
            button(empty, false, Modifiers::NONE),
        ]);
        h.run_steps(3);
        let drawn = notes(&h);
        assert_eq!(drawn.len(), 3, "the click draws one note: {drawn:?}");
        assert_eq!(&drawn[..2], [(0, 96, 60), (192, 96, 64)], "the box resized nothing");
        assert_eq!((drawn[2].0, drawn[2].2), (600, 70), "the note is drawn at the clicked cell");
    }

    #[test]
    fn a_click_in_the_frame_an_edge_click_is_let_go_draws_its_note() {
        let mut h = harness();
        h.state_mut().exec("note.add", json!({"start": 0, "key": 60, "len": 96}));
        h.run_steps(2);
        // Pressed on the note's edge in one frame; let go on the line it began on, and a click on
        // empty grid, in the next.
        let edge = cell(&h, 93.0, 60);
        h.event(egui::Event::PointerMoved(edge));
        h.event(button(edge, true, Modifiers::NONE));
        h.run_steps(1);
        let empty = cell(&h, 600.0, 70);
        h.input_mut().events.extend([
            button(edge, false, Modifiers::NONE),
            egui::Event::PointerMoved(empty),
            button(empty, true, Modifiers::NONE),
            button(empty, false, Modifiers::NONE),
        ]);
        h.run_steps(3);
        let drawn = notes(&h);
        assert_eq!(drawn.len(), 2, "the click draws one note: {drawn:?}");
        assert_eq!(drawn[0], (0, 96, 60), "the edge click resized nothing");
        assert_eq!((drawn[1].0, drawn[1].2), (600, 70), "the note is drawn at the clicked cell");
    }

    #[test]
    fn an_alt_click_on_an_edge_keeps_its_properties_on_its_note_after_a_click_in_its_frame() {
        let mut h = harness();
        h.state_mut().exec("note.add", json!({"start": 0, "key": 60, "len": 96}));
        h.state_mut().exec("note.add", json!({"start": 192, "key": 64, "len": 96}));
        h.run_steps(2);
        // Pressed on the first note's edge in one frame; let go with Alt on the line it began on,
        // and a click on empty grid without Alt, in the next.
        let edge = cell(&h, 93.0, 60);
        h.event(egui::Event::PointerMoved(edge));
        h.event(button(edge, true, Modifiers::NONE));
        h.run_steps(1);
        let empty = cell(&h, 600.0, 70);
        h.input_mut().events.extend([
            egui::Event::ModifiersChanged(Modifiers::ALT),
            button(edge, false, Modifiers::ALT),
            egui::Event::ModifiersChanged(Modifiers::NONE),
            egui::Event::PointerMoved(empty),
            button(empty, true, Modifiers::NONE),
            button(empty, false, Modifiers::NONE),
        ]);
        h.run_steps(3);
        assert_eq!(notes(&h).len(), 3, "the click draws its note: {:?}", notes(&h));
        assert_eq!(props_dialog(&h).map(|d| d.0).as_deref(), Some(PROPS), "the Alt-clicked note's properties");
        assert_eq!(h.state().piano.selected, [0], "on the Alt-clicked note");
        // Apply, with the velocity changed: only that note changes.
        let mut params = h.state().session.view.piano.dialog.as_ref().map(|d| d.params.clone()).unwrap_or_default();
        params.insert("velocity".to_string(), json!(0.25));
        assert!(h.state_mut().note_tool("note.props", Value::Object(params)), "{}", h.state().status);
        let session = &h.state().session;
        let id = session.project.channels[session.channel].id;
        let vels: Vec<f32> = session.project.patterns[0].notes[&id].iter().map(|n| n.vel).collect();
        assert_eq!(vels[0], 0.25, "the Alt-clicked note: {vels:?}");
        assert!(vels[1..].iter().all(|&v| v != 0.25), "no other note changes: {vels:?}");
    }

    #[test]
    fn a_ctrl_shift_box_from_an_edge_dragged_and_let_go_in_one_frame_adds_to_the_selection() {
        let mut h = harness();
        for (start, key) in [(0, 60), (192, 64), (384, 67)] {
            h.state_mut().exec("note.add", json!({"start": start, "key": key, "len": 96}));
        }
        h.run_steps(2);
        // The third note selected, outside the box.
        h.state_mut().piano.selected = vec![2];
        h.run_steps(1);
        // A Ctrl+Shift press on the first note's edge, then its first move past the drag threshold
        // and its release in one frame, so egui starts no drag.
        let both = Modifiers::COMMAND | Modifiers::SHIFT;
        let path = [cell(&h, 93.0, 60), cell(&h, 300.0, 65)];
        h.event_modifiers(egui::Event::PointerMoved(path[0]), both);
        h.event_modifiers(button(path[0], true, both), both);
        h.run_steps(1);
        h.input_mut().events.extend([egui::Event::PointerMoved(path[1]), button(path[1], false, both)]);
        h.run_steps(3);
        assert_eq!(notes(&h), [(0, 96, 60), (192, 96, 64), (384, 96, 67)], "nothing resized");
        assert_eq!(h.state().piano.selected, [0, 1, 2], "the box adds what it crossed to the selection");
    }

    /// The velocities of channel `channel`'s notes in pattern 0, in stored order.
    fn vels_of(h: &Harness<'_, LoopcraftApp>, channel: usize) -> Vec<f32> {
        let session = &h.state().session;
        let id = session.project.channels[channel].id;
        session.project.patterns[0].notes.get(&id).into_iter().flatten().map(|n| n.vel).collect()
    }

    /// Applies the open Properties dialog with the velocity set to `vel`, by its Apply button.
    fn apply_velocity(h: &mut Harness<'_, LoopcraftApp>, vel: f32) {
        if let Some(dialog) = &mut h.state_mut().session.view.piano.dialog {
            dialog.params.insert("velocity".to_string(), json!(vel));
        }
        h.run_steps(1);
        click(h, "piano.dialog.go");
        assert!(h.state().session.view.piano.dialog.is_none(), "applied: {}", h.state().status);
    }

    #[test]
    fn an_alt_click_on_an_edge_opens_its_properties_when_a_drag_begins_after_it_in_its_frame() {
        // The drag that follows stays in the grid, or leaves it. egui starts no drag in a frame
        // with a press, so this holds without the press's own crossing rule too: it guards the
        // Alt-click against a drag start that is not its own.
        for leave in [false, true] {
            let mut h = harness();
            h.state_mut().exec("note.add", json!({"start": 0, "key": 60, "len": 96}));
            h.state_mut().exec("note.add", json!({"start": 192, "key": 64, "len": 96}));
            h.run_steps(2);
            let (first, second) = (cell(&h, 93.0, 60), cell(&h, 285.0, 64));
            let to = if leave { pos2(cell(&h, 330.0, 64).x, rect_of(&h, "piano.grid").top() - 40.0) } else { cell(&h, 330.0, 64) };
            // Pressed on the first note's edge; then, in one frame, let go with Alt where it was
            // pressed, and a press on the second note's edge moved past the drag threshold.
            h.event(egui::Event::PointerMoved(first));
            h.event(button(first, true, Modifiers::NONE));
            h.run_steps(1);
            h.input_mut().events.extend([
                egui::Event::ModifiersChanged(Modifiers::ALT),
                button(first, false, Modifiers::ALT),
                egui::Event::ModifiersChanged(Modifiers::NONE),
                egui::Event::PointerMoved(second),
                button(second, true, Modifiers::NONE),
                egui::Event::PointerMoved(to),
            ]);
            h.run_steps(1);
            assert_eq!(props_dialog(&h), Some((PROPS.to_string(), Some(96))), "the first note's properties (leaving the grid: {leave})");
            release(&mut h, to, Modifiers::NONE);
            h.run_steps(2);
            assert_eq!(notes(&h)[0], (0, 96, 60), "the first note is not resized (leaving the grid: {leave})");
            apply_velocity(&mut h, 0.25);
            let vels = vels_of(&h, 0);
            assert!(vels[0] == 0.25 && vels[1] != 0.25, "Apply edits the first note alone (leaving the grid: {leave}): {vels:?}");
        }
    }

    #[test]
    fn an_alt_click_on_an_edge_keeps_its_properties_on_its_channel_after_a_ghost_click_in_its_frame() {
        let mut h = harness();
        h.state_mut().exec("note.add", json!({"start": 0, "key": 60, "len": 96}));
        h.state_mut().exec("note.add", json!({"channel": 2, "start": 192, "key": 64, "len": 96}));
        h.run_steps(2);
        click(&mut h, "piano.ghosts.lock");
        assert!(!h.state().session.view.piano.ghost_lock, "ghosts unlocked");
        // Pressed on channel 0's note's edge; then, in one frame, let go with Alt where it was
        // pressed, and a click on channel 2's ghost.
        let (edge, ghost) = (cell(&h, 93.0, 60), cell(&h, 240.0, 64));
        h.event(egui::Event::PointerMoved(edge));
        h.event(button(edge, true, Modifiers::NONE));
        h.run_steps(1);
        h.input_mut().events.extend([
            egui::Event::ModifiersChanged(Modifiers::ALT),
            button(edge, false, Modifiers::ALT),
            egui::Event::ModifiersChanged(Modifiers::NONE),
            egui::Event::PointerMoved(ghost),
            button(ghost, true, Modifiers::NONE),
            button(ghost, false, Modifiers::NONE),
        ]);
        h.run_steps(3);
        assert_eq!(props_dialog(&h), Some((PROPS.to_string(), Some(96))), "the Alt-clicked note's properties");
        apply_velocity(&mut h, 0.25);
        let (asked, other) = (vels_of(&h, 0), vels_of(&h, 2));
        assert!(asked == [0.25] && other.iter().all(|&v| v != 0.25), "Apply edits the Alt-clicked note alone: {asked:?} {other:?}");
    }

    #[test]
    fn an_alt_click_on_an_edge_asks_about_nothing_when_its_note_is_deleted_in_its_frame() {
        let mut h = harness();
        h.state_mut().exec("note.add", json!({"start": 0, "key": 60, "len": 96}));
        h.state_mut().exec("note.add", json!({"start": 192, "key": 64, "len": 96}));
        h.run_steps(2);
        // Pressed on the first note's edge; then, in one frame, let go with Alt where it was
        // pressed, and Delete, which takes the selection the Alt-click made.
        let edge = cell(&h, 93.0, 60);
        h.event(egui::Event::PointerMoved(edge));
        h.event(button(edge, true, Modifiers::NONE));
        h.run_steps(1);
        let key = |pressed| egui::Event::Key { key: Key::Delete, physical_key: None, pressed, repeat: false, modifiers: Modifiers::NONE };
        h.input_mut().events.extend([
            egui::Event::ModifiersChanged(Modifiers::ALT),
            button(edge, false, Modifiers::ALT),
            egui::Event::ModifiersChanged(Modifiers::NONE),
            key(true),
        ]);
        h.run_steps(1);
        h.event(key(false));
        h.run_steps(2);
        assert_eq!(notes(&h), [(192, 96, 64)], "the Alt-clicked note is deleted");
        assert_eq!(props_dialog(&h), None, "no Properties for notes that are gone (its Apply would edit every note)");
    }

    #[test]
    fn a_paint_press_after_an_edge_click_in_its_frame_paints_when_dragged() {
        let mut h = harness();
        h.state_mut().exec("note.add", json!({"start": 0, "key": 60, "len": 96}));
        h.state_mut().session.view.piano.tool = Tool::Paint;
        h.run_steps(2);
        // Pressed on the note's edge; then, in one frame, let go where it was pressed, and a press
        // on empty grid that stays down.
        let (edge, from) = (cell(&h, 93.0, 60), cell(&h, 600.0, 70));
        h.event(egui::Event::PointerMoved(edge));
        h.event(button(edge, true, Modifiers::NONE));
        h.run_steps(1);
        h.input_mut().events.extend([button(edge, false, Modifiers::NONE), egui::Event::PointerMoved(from), button(from, true, Modifiers::NONE)]);
        h.run_steps(1);
        assert_eq!(notes(&h).len(), 1, "the press is not a click while it is held: {:?}", notes(&h));
        // Dragged along the row, it paints.
        let path = [cell(&h, 700.0, 70), cell(&h, 800.0, 70), cell(&h, 900.0, 70)];
        drag_rest(&mut h, &path);
        let painted: Vec<_> = notes(&h).into_iter().filter(|n| n.2 == 70).collect();
        assert!(painted.len() > 2, "a painted run: {painted:?}");
    }

    #[test]
    fn a_double_click_on_a_note_edge_asks_about_the_note_in_one_frame_as_over_frames() {
        for batched in [false, true] {
            let mut h = harness();
            // The harness steps a quarter second a frame; egui's double-click window is 0.3 s.
            h.ctx.options_mut(|o| o.input_options.max_double_click_delay = 5.0);
            h.state_mut().exec("note.add", json!({"start": 0, "key": 60, "len": 96}));
            h.state_mut().exec("note.add", json!({"start": 192, "key": 64, "len": 96}));
            h.run_steps(2);
            // Pressed on the first note's edge; let go, and pressed and let go there again: over
            // frames, or with the second click in the frame of the first's release.
            let edge = cell(&h, 93.0, 60);
            h.event(egui::Event::PointerMoved(edge));
            h.event(button(edge, true, Modifiers::NONE));
            h.run_steps(1);
            if batched {
                h.input_mut().events.extend([button(edge, false, Modifiers::NONE), button(edge, true, Modifiers::NONE), button(edge, false, Modifiers::NONE)]);
            } else {
                h.event(button(edge, false, Modifiers::NONE));
                h.run_steps(1);
                h.input_mut().events.extend([button(edge, true, Modifiers::NONE), button(edge, false, Modifiers::NONE)]);
            }
            h.run_steps(3);
            assert_eq!(props_dialog(&h), Some((PROPS.to_string(), Some(96))), "the double-click asks about the note (batched: {batched})");
            assert_eq!(notes(&h), [(0, 96, 60), (192, 96, 64)], "nothing resized (batched: {batched})");
        }
    }

    #[test]
    fn an_alt_click_deleted_in_its_frame_does_not_pass_to_an_identical_note() {
        let mut h = harness();
        // Two identical notes stacked at indexes 0 and 1, and another at 2.
        for (start, key) in [(0, 60), (0, 60), (192, 64)] {
            h.state_mut().exec("note.add", json!({"start": start, "key": key, "len": 96}));
        }
        h.run_steps(2);
        h.state_mut().piano.selected = vec![0, 2];
        h.run_steps(1);
        // Pressed on the third note's edge; then, in one frame, let go with Alt where it was
        // pressed (asking about the selection, 0 and 2), and Delete, which takes both.
        let edge = cell(&h, 285.0, 64);
        h.event(egui::Event::PointerMoved(edge));
        h.event(button(edge, true, Modifiers::NONE));
        h.run_steps(1);
        let key = |pressed| egui::Event::Key { key: Key::Delete, physical_key: None, pressed, repeat: false, modifiers: Modifiers::NONE };
        h.input_mut().events.extend([
            egui::Event::ModifiersChanged(Modifiers::ALT),
            button(edge, false, Modifiers::ALT),
            egui::Event::ModifiersChanged(Modifiers::NONE),
            key(true),
        ]);
        h.run_steps(1);
        h.event(key(false));
        h.run_steps(2);
        assert_eq!(notes(&h), [(0, 96, 60)], "both asked-about notes are deleted; the other stacked note is left");
        assert_eq!(props_dialog(&h), None, "Properties does not pass to the note left in a deleted one's place");
    }

    #[test]
    fn a_press_held_after_an_alt_click_in_its_frame_does_not_move_its_properties() {
        // The later press is on the second note's edge (a resize once it crosses a line) or on its
        // body (a move once it drags).
        for at in [285.0, 230.0] {
            let mut h = harness();
            h.state_mut().exec("note.add", json!({"start": 0, "key": 60, "len": 96}));
            h.state_mut().exec("note.add", json!({"start": 192, "key": 64, "len": 96}));
            h.run_steps(2);
            let (first, second) = (cell(&h, 93.0, 60), cell(&h, at, 64));
            // Pressed on the first note's edge; then, in one frame, let go with Alt where it was
            // pressed, and a press on the second note that stays down.
            h.event(egui::Event::PointerMoved(first));
            h.event(button(first, true, Modifiers::NONE));
            h.run_steps(1);
            h.input_mut().events.extend([
                egui::Event::ModifiersChanged(Modifiers::ALT),
                button(first, false, Modifiers::ALT),
                egui::Event::ModifiersChanged(Modifiers::NONE),
                egui::Event::PointerMoved(second),
                button(second, true, Modifiers::NONE),
            ]);
            h.run_steps(1);
            assert_eq!(props_dialog(&h), Some((PROPS.to_string(), Some(96))), "the first note's properties (pressed at {at})");
            // Dragged across grid lines in the frames after, and let go.
            let path = [cell(&h, at + 100.0, 64), cell(&h, at + 150.0, 64)];
            drag_rest(&mut h, &path);
            h.run_steps(2);
            assert_eq!(notes(&h), [(0, 96, 60), (192, 96, 64)], "the held press is given up: nothing resized or moved (pressed at {at})");
            apply_velocity(&mut h, 0.25);
            let vels = vels_of(&h, 0);
            assert!(vels[0] == 0.25 && vels[1] != 0.25, "Apply edits the Alt-clicked note alone (pressed at {at}): {vels:?}");
        }
    }
}
