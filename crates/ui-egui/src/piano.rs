//! The piano roll for the selected channel in the selected pattern. The strip in the panel's header
//! picks the tool (draw, paint, delete, mute, select, slice), whether the notes drawn are slide or
//! portamento notes, the channel being edited, the scale to
//! highlight (and to snap to), whether the other channels' notes show through as ghosts (and can
//! be grabbed), the chord or scale run the draw tool stamps, the view and the note tools. With the
//! draw tool, click to add a note, drag to move, drag the right edge to resize; double-click or
//! Alt+click a note for its properties. Right-click opens the note tools; drag on the ruler selects
//! a stretch of time for them. The lane at the bottom edits velocity, pan or fine pitch, as the key
//! in its corner under the keyboard picks.
//!
//! What is switched on here beyond the tool in hand is `Session::view.piano` (so `inspect` shows
//! it); the tools that take numbers open the dialog in [`crate::pianotools`].

use egui::{Key, PointerButton, vec2};
use std::collections::HashSet;
use std::ops::RangeInclusive;
mod pointers;
use pointers::{Drag, EdgePress, Stretch};
pub(crate) const PREVIEW_HOLD: u8 = u8::MAX;
use std::sync::Arc;

// PLAN: the roll and its gutter are craft-audio's `ui` feature: `crates/ui-egui/Cargo.toml` asks `craft` for `audio` beside `ui` (owner shell-w4, the P3 line there).
use craft::audio::ui::piano_keys::PianoKeys;
use craft::audio::ui::piano_roll::{EditKeys, NoteEdit, NoteLevels, NoteTool, PianoNote, PianoRoll, PianoRollOutput};
use craft::behavior::geometry::SnapSuspend;
use craft::behavior::{EditEvent, EditEvents, SelectionChange};
use craft::keymap::{Chord, CommandRef, Keymap, Mods};
use craft::theme::{Rgba, Srgba};
use craft::time::{Tick, TimeRange};
use craft::timeline::ui::{
    Overlay, RangeGrab, RulerLook, RulerSpan, SweepSnap, TimeAxis, TimeKeys, TimeMark, TimeMarkLook, TimelineRuler, TimelineView, time_axis,
};
use craft::timeline::{FollowMode, SnapTargets, TimeDivisions, TimeView, snap_floor};
use craft::ui::bars::{Bar, BarKind};
use craft::ui::buttons::{Button, ToggleButton};
use craft::ui::choice::Segmented;
use craft::ui::contract::{
    Bind, BodyCx, CommandSet, Commands, DropMark, DropOperation, DropTarget, DropZone, Entry, PadEdges, Props as _, Show as _, ShowContainer as _, Sizing,
    Trigger,
};
use craft::ui::display::Text;
use craft::ui::layout_components::{Row, Stack};
use craft::ui::menu::{Menu, MenuItem, MenuRow, menu_rows};
use craft::ui::pickers::Select;
use craft::ui::runtime::access::{Politeness, announce};
use craft::ui::runtime::commands::{CommandScope, CommandState, EditCommands};
use craft::ui::runtime::drag;
use craft::ui::runtime::env::Env;
use craft::ui::runtime::focus::NudgeMods;
use craft::ui::runtime::keys;
use craft::ui::style::{DataColor, StyleCx};
use egui::{Pos2, Rect, Ui, pos2};
use loopcraft_engine::pianoroll::{CHORDS, KEY_HEIGHTS, SCALES, STAMP_RUN, in_scale, nearest_in_scale, time_of};
use loopcraft_engine::views::{Snap, Tool};
use loopcraft_engine::{Held, prefs};
use loopcraft_project::{MAX_TICK, NOTE_COLORS, Note, Project, STEP};
use serde_json::{Value, json};

use crate::grid::{self, MusicGrid, at};
use crate::pianotools::{self, PROPS, PROPS_MANY};
use crate::theme::NOTE_GROUPS;
use crate::{DragPayload, LoopcraftApp, export, gesture, glyphs, readout, widgets};

pub(crate) const NOTE_NAMES: [&str; 12] = ["C", "C#", "D", "D#", "E", "F", "F#", "G", "G#", "A", "A#", "B"];
/// How far a press of the View menu's key-height entries goes.
const KEY_ZOOM: f32 = 1.25;
/// The command that fits the time selection to the selected notes.
const TIME_OF_NOTES: &str = "pianoRoll.timeOfNotes";
/// The roll's opening zoom, production's: a point a tick, so a bar of 4/4 is 384 points wide.
const POINTS_PER_TICK: f32 = 1.0;

/// Each tool with its automation name and hint.
const TOOLS: [(Tool, &str, &str); 6] = [
    (Tool::Draw, "draw", "Draw: click to add a note (or the stamp), drag to move it or its right edge to resize"),
    (Tool::Paint, "paint", "Paint: drag to lay down a run of notes on the snap grid"),
    (Tool::Delete, "delete", "Delete: click or drag over notes to remove them"),
    (Tool::Mute, "mute", "Mute: click a note to silence it or bring it back"),
    (Tool::Select, "select", "Select: drag a box around notes, click one to pick it"),
    (Tool::Slice, "slice", "Slice: click a note to cut it in two, or drag up or down across notes to cut them all"),
];

/// Semitone moves of the selection: the command that carries the shortcut, the semitones, the
/// automation name and the menu label.
const TRANSPOSE: [(PianoCommand, i32, &str, &str); 4] = [
    (PianoCommand::OctaveUp, 12, "octaveUp", "Octave up"),
    (PianoCommand::OctaveDown, -12, "octaveDown", "Octave down"),
    (PianoCommand::SemitoneUp, 1, "semitoneUp", "Semitone up"),
    (PianoCommand::SemitoneDown, -1, "semitoneDown", "Semitone down"),
];

/// Moves of the selection in time: the command that carries the shortcut, the direction, and
/// whether it goes a bar (Ctrl) rather than a grid step (Shift).
const NUDGES: [(PianoCommand, i64, bool); 4] =
    [(PianoCommand::StepLeft, -1, false), (PianoCommand::StepRight, 1, false), (PianoCommand::BarLeft, -1, true), (PianoCommand::BarRight, 1, true)];

/// The roll's command scope. The dock shows the panel, its header tools included, as an instance of
/// it, so the roll's keys act from every control of the panel (L-213).
pub(crate) const SCOPE: CommandScope = <PianoCommand as CommandSet>::SCOPE;

/// The piano roll's own chords, taken in its command scope while focus is in the roll: the
/// nudges and transposes of [`NUDGES`] and [`TRANSPOSE`], and the note tools' shortcuts. Ctrl is the
/// platform's command key.
#[derive(Clone, Copy, Debug, PartialEq, Eq, CommandSet)]
#[command(prefix = "pianoRoll", scope = "pianoRoll")]
enum PianoCommand {
    #[command(label = "Rotate notes left", default = "Cmd+Shift+Left")]
    RotateLeft,
    #[command(label = "Rotate notes right", default = "Cmd+Shift+Right")]
    RotateRight,
    #[command(label = "Octave up", default = "Cmd+Up")]
    OctaveUp,
    #[command(label = "Octave down", default = "Cmd+Down")]
    OctaveDown,
    #[command(label = "Semitone up", default = "Shift+Up")]
    SemitoneUp,
    #[command(label = "Semitone down", default = "Shift+Down")]
    SemitoneDown,
    #[command(label = "Earlier by a grid step", default = "Shift+Left")]
    StepLeft,
    #[command(label = "Later by a grid step", default = "Shift+Right")]
    StepRight,
    #[command(label = "Earlier by a bar", default = "Cmd+Left")]
    BarLeft,
    #[command(label = "Later by a bar", default = "Cmd+Right")]
    BarRight,
    #[command(label = "Invert selection", default = "Cmd+I")]
    Invert,
    #[command(label = "Quantize", default = "Cmd+Q")]
    Quantize,
    #[command(label = "Legato", default = "Cmd+L")]
    Legato,
    #[command(label = "Chop", default = "Cmd+U")]
    Chop,
    #[command(label = "Randomize…", default = "Alt+R")]
    Randomize,
    #[command(label = "Claw…", default = "Alt+W")]
    Claw,
    #[command(label = "Flam…", default = "Alt+F")]
    Flam,
}

impl PianoCommand {
    const ALL: [PianoCommand; 17] = [
        PianoCommand::RotateLeft,
        PianoCommand::RotateRight,
        PianoCommand::OctaveUp,
        PianoCommand::OctaveDown,
        PianoCommand::SemitoneUp,
        PianoCommand::SemitoneDown,
        PianoCommand::StepLeft,
        PianoCommand::StepRight,
        PianoCommand::BarLeft,
        PianoCommand::BarRight,
        PianoCommand::Invert,
        PianoCommand::Quantize,
        PianoCommand::Legato,
        PianoCommand::Chop,
        PianoCommand::Randomize,
        PianoCommand::Claw,
        PianoCommand::Flam,
    ];

    /// What the chord picks: a Shift nudge goes `step`, a Ctrl nudge a `bar`, and the quick tools
    /// work on `grid`.
    fn pick(self, step: u32, bar: u32, grid: u32) -> Pick {
        if let Some((_, semitones, ..)) = TRANSPOSE.iter().find(|row| row.0 == self) {
            return Pick::Run("note.transpose", json!({"semitones": semitones}));
        }
        if let Some((_, sign, by_bar)) = NUDGES.iter().find(|row| row.0 == self) {
            let by = i64::from(if *by_bar { bar } else { step });
            return Pick::Run("note.edit", json!({"dstart": sign * by}));
        }
        match self {
            PianoCommand::RotateLeft => Pick::Rotate(-i64::from(grid)),
            PianoCommand::RotateRight => Pick::Rotate(i64::from(grid)),
            PianoCommand::Quantize => Pick::Run("note.quantize", json!({"grid": grid})),
            PianoCommand::Legato => Pick::Run("note.legato", json!({})),
            PianoCommand::Chop => Pick::Run("note.chop", json!({"grid": grid})),
            PianoCommand::Randomize => Pick::Dialog("randomize"),
            PianoCommand::Claw => Pick::Dialog("claw"),
            PianoCommand::Flam => Pick::Dialog("flam"),
            _ => Pick::Invert,
        }
    }
}

/// The grid's commands from the keyboard, each the engine's command of the same id
/// ([`loopcraft_engine::gridkeys`]) run at the roll's cursor: on the selection when there is one,
/// else on the notes that sound under the cursor. Taken in the roll's command scope, so their keys
/// work only there, and rebound like every command (the preferences keep a binding under the
/// engine's id). The moves with Ctrl go a bar or an octave.
#[derive(Clone, Copy, Debug, PartialEq, Eq, CommandSet)]
#[command(prefix = "pianoRoll", scope = "pianoRoll")]
enum GridCommand {
    #[command(id = "pianoRoll.addNote", label = "Add note at cursor", default = "Insert")]
    AddNote,
    #[command(id = "pianoRoll.selectNote", label = "Select note at cursor", default = "Enter")]
    SelectNote,
    #[command(id = "pianoRoll.moveLeft", label = "Move notes left", default = "Alt+Left")]
    MoveLeft,
    #[command(id = "pianoRoll.moveRight", label = "Move notes right", default = "Alt+Right")]
    MoveRight,
    #[command(id = "pianoRoll.moveUp", label = "Move notes up", default = "Alt+Up")]
    MoveUp,
    #[command(id = "pianoRoll.moveDown", label = "Move notes down", default = "Alt+Down")]
    MoveDown,
    #[command(label = "Move notes left a bar", default = "Cmd+Alt+Left")]
    MoveLeftBar,
    #[command(label = "Move notes right a bar", default = "Cmd+Alt+Right")]
    MoveRightBar,
    #[command(label = "Move notes up an octave", default = "Cmd+Alt+Up")]
    MoveUpOctave,
    #[command(label = "Move notes down an octave", default = "Cmd+Alt+Down")]
    MoveDownOctave,
    #[command(id = "pianoRoll.lengthen", label = "Lengthen notes", default = "=", default = "+")]
    Lengthen,
    #[command(id = "pianoRoll.shorten", label = "Shorten notes", default = "-")]
    Shorten,
    #[command(id = "pianoRoll.startEarlier", label = "Lengthen notes at the start", default = "Alt+=", default = "Alt++")]
    StartEarlier,
    #[command(id = "pianoRoll.startLater", label = "Shorten notes at the start", default = "Alt+-")]
    StartLater,
    #[command(id = "pianoRoll.deleteNotes", label = "Delete notes at cursor", default = "Delete", default = "Backspace")]
    DeleteNotes,
}

impl GridCommand {
    const ALL: [GridCommand; 15] = [
        GridCommand::AddNote,
        GridCommand::SelectNote,
        GridCommand::MoveLeft,
        GridCommand::MoveRight,
        GridCommand::MoveUp,
        GridCommand::MoveDown,
        GridCommand::MoveLeftBar,
        GridCommand::MoveRightBar,
        GridCommand::MoveUpOctave,
        GridCommand::MoveDownOctave,
        GridCommand::Lengthen,
        GridCommand::Shorten,
        GridCommand::StartEarlier,
        GridCommand::StartLater,
        GridCommand::DeleteNotes,
    ];

    /// The engine command it runs, and what it is given beside the cursor and the selection: the
    /// grid a move or a stretch goes by (`step` or a `bar`), the semitones a move goes, and for
    /// a note written the length new notes get (`len`).
    fn engine(self, step: u32, bar: u32, len: u32) -> (&'static str, Value) {
        match self {
            GridCommand::AddNote => ("pianoRoll.addNote", json!({"len": len})),
            GridCommand::SelectNote => ("pianoRoll.selectNote", json!({"len": len})),
            GridCommand::MoveLeft => ("pianoRoll.moveLeft", json!({"grid": step})),
            GridCommand::MoveRight => ("pianoRoll.moveRight", json!({"grid": step})),
            GridCommand::MoveUp => ("pianoRoll.moveUp", json!({"semitones": 1})),
            GridCommand::MoveDown => ("pianoRoll.moveDown", json!({"semitones": 1})),
            GridCommand::MoveLeftBar => ("pianoRoll.moveLeft", json!({"grid": bar})),
            GridCommand::MoveRightBar => ("pianoRoll.moveRight", json!({"grid": bar})),
            GridCommand::MoveUpOctave => ("pianoRoll.moveUp", json!({"semitones": 12})),
            GridCommand::MoveDownOctave => ("pianoRoll.moveDown", json!({"semitones": 12})),
            GridCommand::Lengthen => ("pianoRoll.lengthen", json!({"grid": step})),
            GridCommand::Shorten => ("pianoRoll.shorten", json!({"grid": step})),
            GridCommand::StartEarlier => ("pianoRoll.startEarlier", json!({"grid": step})),
            GridCommand::StartLater => ("pianoRoll.startLater", json!({"grid": step})),
            GridCommand::DeleteNotes => ("pianoRoll.deleteNotes", json!({})),
        }
    }
}

/// Runs the grid command `command` at the roll's cursor in `pattern` for `channel`, brings the
/// selection and the cursor in line with what it did, and says that: "Note added", "2 notes
/// moved", "Cannot move further". A note written is the selection, so the keys after it act on it
/// alone; a move takes the cursor along with the notes.
fn grid_command(app: &mut LoopcraftApp, ctx: &egui::Context, command: GridCommand, (channel, pattern): (usize, usize), (step, bar): (u32, u32)) {
    let (tick, key) = (ticks(app.piano.cursor.0), app.piano.cursor.1);
    let (id, mut params) = command.engine(step, bar, app.piano.note_len);
    (params["channel"], params["pattern"], params["start"], params["key"]) = (json!(channel), json!(pattern), json!(tick), json!(key));
    let writes = matches!(command, GridCommand::AddNote | GridCommand::SelectNote);
    let is_start_trim = matches!(command, GridCommand::StartEarlier | GridCommand::StartLater);
    if !is_start_trim {
        app.piano.trim_target = None;
    }
    let channel_id = app.session.project.channels.get(channel).map(|c| c.id);
    let repeat_index = if is_start_trim && app.piano.selected.is_empty() {
        app.piano.trim_target.as_ref().and_then(|t| {
            (Arc::ptr_eq(&t.project, &app.session.project) && Some(t.channel_id) == channel_id && t.pattern == pattern && t.cursor == (tick, key))
                .then_some(t.index)
        })
    } else {
        None
    };
    if writes {
        // A note written is of the kind the draw mode says.
        let draw = &app.session.view.piano;
        (params["slide"], params["porta"], params["color"]) = (json!(draw.slide), json!(draw.porta), json!(draw.color));
    } else if !app.piano.selected.is_empty() {
        params["indexes"] = json!(app.piano.selected);
    } else if let Some(index) = repeat_index {
        params["indexes"] = json!([index]);
    }
    let Some(out) = app.exec(id, params) else { return };
    let picked = indexes_of(&out);
    let count = |n: usize| if n == 1 { "1 note".to_string() } else { format!("{n} notes") };
    let lengthen = command == GridCommand::Lengthen;
    let said = match command {
        _ if writes => {
            app.piano.selected = picked.clone();
            if out["added"] == true { "Note added".to_string() } else { format!("{} selected", count(picked.len())) }
        }
        GridCommand::DeleteNotes => {
            app.piano.selected.clear();
            match out["removed"].as_u64().unwrap_or(0) as usize {
                0 => "No note here".to_string(),
                n => format!("{} deleted", count(n)),
            }
        }
        // With no note to stretch, the notes drawn next are.
        GridCommand::Lengthen | GridCommand::Shorten if picked.is_empty() => {
            let by = if lengthen { i64::from(step) } else { -i64::from(step) };
            app.piano.note_len = (i64::from(app.piano.note_len) + by).clamp(i64::from(step), i64::from(MAX_TICK)) as u32;
            format!("New notes {} long", readout::length(app.piano.note_len, bar))
        }
        // Told by what changed: at the shortest, or at the end of the grid, nothing did.
        GridCommand::Lengthen | GridCommand::Shorten => match (out["changed"].as_u64().unwrap_or(0) as usize, out["lens"].as_array().map(Vec::as_slice)) {
            (0, _) => format!("Cannot {} further", if lengthen { "lengthen" } else { "shorten" }),
            (_, Some([len])) => format!("Note {} long", readout::length(len.as_u64().unwrap_or(0) as u32, bar)),
            (changed, _) => format!("{} {}", count(changed), if lengthen { "lengthened" } else { "shortened" }),
        },
        GridCommand::StartEarlier | GridCommand::StartLater if picked.is_empty() => {
            app.piano.trim_target = None;
            "No note here".to_string()
        }
        GridCommand::StartEarlier | GridCommand::StartLater => {
            let changed = out["changed"].as_u64().unwrap_or(0) as usize;
            if app.piano.selected.is_empty() {
                let new_tick = if changed > 0
                    && let Some(to) = out["starts"].as_array().and_then(|a| a.first()).and_then(Value::as_u64)
                {
                    let t = to.min(u64::from(MAX_TICK)) as u32;
                    app.piano.cursor.0 = at(t);
                    t
                } else {
                    tick
                };
                app.piano.trim_target = (picked.len() == 1)
                    .then(|| {
                        channel_id.map(|channel_id| TrimTarget {
                            project: app.session.project.clone(),
                            channel_id,
                            pattern,
                            index: picked[0],
                            cursor: (new_tick, key),
                        })
                    })
                    .flatten();
            } else {
                app.piano.trim_target = None;
            }
            let earlier = command == GridCommand::StartEarlier;
            match (changed, out["lens"].as_array().map(Vec::as_slice)) {
                (0, _) => format!("Cannot {} further", if earlier { "lengthen" } else { "shorten" }),
                (_, Some([len])) => format!("Note {} long", readout::length(len.as_u64().unwrap_or(0) as u32, bar)),
                (changed, _) => format!("{} {}", count(changed), if earlier { "lengthened" } else { "shortened" }),
            }
        }
        _ if picked.is_empty() => "No note here".to_string(),
        _ if out["moved"] != true => "Cannot move further".to_string(),
        _ => {
            let (dtick, dkey) = (out["dstart"].as_i64().unwrap_or(0), out["dkey"].as_i64().unwrap_or(0));
            let to = (i64::from(tick) + dtick).clamp(0, i64::from(MAX_TICK)) as u32;
            app.piano.cursor = (at(to), (i64::from(key) + dkey).clamp(0, 127) as u8);
            format!("{} moved", count(picked.len()))
        }
    };
    // The selection names the notes as this command left them.
    app.piano.held.keep(&app.session.project);
    announce(ctx, said, Politeness::Polite);
}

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
        match self {
            Lane::Velocity => ("note.set", json!({"index": index, "vel": frac})),
            Lane::Pan => ("note.set", json!({"index": index, "pan": frac * 2.0 - 1.0})),
            Lane::Fine => ("note.fine", json!({"indexes": [index], "cents": (frac * 200.0 - 100.0).round()})),
            Lane::Cutoff => ("note.set", json!({"index": index, "cutoff": frac * 2.0 - 1.0})),
            Lane::Resonance => ("note.set", json!({"index": index, "resonance": frac * 2.0 - 1.0})),
            Lane::Release => ("note.set", json!({"index": index, "release": frac * 2.0 - 1.0})),
        }
    }
}

/// What was picked from the note tools, by menu or by key.
#[derive(Clone)]
enum Pick {
    Time(&'static str, Value),
    Rotate(i64),
    Stacked,
    ChangeColor,
    SelectColor,
    /// A command to run on the notes the tools act on.
    Run(&'static str, Value),
    /// A tool of [`pianotools::TOOLS`] whose dialog to open.
    Dialog(&'static str),
    Props,
    SelectAll,
    Invert,
    /// Delete with focus in the roll's scope but not on the roll, which erases on its own.
    Erase,
    /// What the lane edits.
    Lane(Lane),
    /// The displayed score, to a MIDI file the host asks where to write.
    ExportMidi,
    /// The time selection set to the time the selected notes take up.
    TimeOfNotes,
}

/// A range fits the keys and their notes together, without changing the free view.
fn keyboard_range_menu(ui: &mut Ui, current: Option<(u8, u8)>) -> Option<ViewPick> {
    let mut pick = None;
    Menu::submenu_row_keyed(ui, "Keyboard range", "piano.view.keyboard", true, None, |ui, _| {
        let mut choice = |id: &str, label: String, range| {
            let row = MenuItem::new(label).radio_mark(current == range).automation_key(format!("piano.view.keyboard.{id}"));
            if row.show(ui).ran {
                pick = Some(ViewPick::Keyboard(range));
            }
        };
        choice("free", "Free scrolling".into(), None);
        for (low, high) in [(48, 72), (36, 84), (36, 96), (28, 103), (21, 108)] {
            let count = high - low + 1;
            let label = format!("{count} keys ({}–{})", key_name(low), key_name(high));
            choice(&count.to_string(), label, Some((low, high)));
        }
    });
    pick
}

/// What was picked from the View menu.
#[derive(Clone, Copy)]
enum ViewPick {
    /// The pattern (`true`) or the notes the tools act on, across the grid.
    Zoom(bool),
    /// Key rows this many times as tall.
    Keys(f32),
    Keyboard(Option<(u8, u8)>),
    Shade,
    ClearRange,
}

pub(crate) struct View {
    /// The two parts of the panel where the roll's colour shortcuts take precedence.
    color_header: Option<(egui::LayerId, Rect)>,
    color_body: Option<(egui::Id, egui::LayerId, Rect)>,
    color_keys: Vec<(egui::Id, Chord, Pick)>,
    /// A playlist marker had the focus in the last frame. It keeps its Ctrl+Enter, which selects
    /// its section, from the time selection's shortcut.
    pub(crate) marker_focused: bool,
    /// The time axis the roll sits on: its zoom and scroll.
    pub view: TimeView,
    /// Source bar requested by a Playlist clip, consumed when the grid first draws.
    pub open_at: Option<u32>,
    /// That bar holds the view against playback follow until the transport stops, open or not.
    pub open_held: bool,
    /// The top row when scrolling freely, retained while fitting a keyboard.
    pub top_key: f32,
    /// Length given to new notes: the last length drawn or resized to, or the grid cell picked since.
    pub note_len: u32,
    /// Both the snap mode and its cell matter: different modes can give the same cell.
    grid_len: (Snap, u32),
    /// The note sounding while the pointer is held (channel, key).
    previewing: Option<(u32, u8)>,
    ghost_held: bool,
    rotated: Option<(Arc<Project>, (usize, usize), Option<Vec<usize>>, u64)>,
    drag: Option<Drag>,
    edge_press: Option<EdgePress>,
    /// The note grabbed by a body drag and its pitch before the move. The
    /// scale constrains this pitch, preserving the intervals of a selection.
    move_anchor: Option<(u64, u8)>,
    placed: Option<gesture::Placement<pointers::NewNotes>>,
    /// The press belongs to an edge resize or selection box. Ignore any later
    /// drag events from the shared roll for the same press, even after cancellation.
    claimed: bool,
    /// Follow the playhead over the time grid alone, excluding the key gutter.
    follow: craft::timeline::Follow,
    grid_width: f32,
    /// The pitch grid before clipping, excluding the keys, ruler and controller lane.
    pub(crate) grid_bounds: Option<Rect>,
    pub(crate) grid_clip: Rect,
    /// Distance into the grid of the first exposed column in the last completed pass.
    pub(crate) visible_offset: Option<f32>,
    /// A click asked about these notes before the rest of its input batch arrived.
    asked: Option<Asked>,
    stretching: Option<Stretch>,
    stretch_focus: bool,
    /// Direction and bar modifier of a stretch key before the slider takes it.
    stretch_key: Option<(i32, bool)>,
    sweep: widgets::Sweep,
    lane_sweep: widgets::Sweep,
    lane_level: f32,
    lane_shift: bool,
    stroke: u64,
    band_base: Option<(HashSet<usize>, Held)>,
    /// Selected note indexes, valid for `selected_in` (channel, pattern).
    pub selected: Vec<usize>,
    selected_in: (usize, usize),
    /// The project the selection was made or kept in: see [`Held`].
    pub held: Held,
    pub lane: Lane,
    /// The keyboard's cursor on the grid: a tick and a key.
    pub cursor: (Tick, u8),
    /// Where a selection made with Shift and the arrows began: the roll's `cursor_anchor`, held
    /// here from one key press to the next.
    anchor: Option<(Tick, u8)>,
    /// Whether the roll's grid held the key focus in the last pass: the grid's keys are its own only there (on the
    /// ruler, say, Alt+Left is the app's again).
    on_grid: bool,
    /// A modeless Properties form opens alongside the grid. Its initial
    /// field should not take the next note edit from the roll.
    pub(crate) keep_grid: bool,
    /// What the View menu asked to show; `show` takes it once and hands it to the view and the
    /// roll, which alone know the grid's width and its rows.
    fit: Option<Fit>,
    /// The unselected note just trimmed by `StartEarlier` / `StartLater`, kept without adding it
    /// to `selected` so repeated presses stay on the same note while `Delete` uses the cursor.
    trim_target: Option<TrimTarget>,
}

/// A View menu request to bring a stretch of the pattern into view.
struct Fit {
    /// The span to show across the grid.
    span: TimeRange,
    /// The keys to bring into the rows, when the request is for notes.
    keys: Option<RangeInclusive<u8>>,
}

/// The unselected note a start-trim command just trimmed, remembered across consecutive
/// `StartEarlier` / `StartLater` presses so repeated trims stay on the same note without
/// adding it to the persistent `selected` set.
struct TrimTarget {
    project: Arc<Project>,
    channel_id: u32,
    pattern: usize,
    index: usize,
    cursor: (u32, u8),
}

impl Default for View {
    fn default() -> Self {
        View {
            color_header: None,
            color_body: None,
            color_keys: Vec::new(),
            marker_focused: false,
            view: TimeView { start: at(0), points_per_second: f64::from(POINTS_PER_TICK) / at(1).seconds() },
            open_at: None,
            open_held: false,
            top_key: 84.0,
            note_len: STEP * 2,
            grid_len: (Snap::Auto, STEP),
            previewing: None,
            ghost_held: false,
            rotated: None,
            drag: None,
            edge_press: None,
            move_anchor: None,
            placed: None,
            claimed: false,
            follow: craft::timeline::Follow::default(),
            grid_width: 0.,
            grid_bounds: None,
            grid_clip: Rect::NOTHING,
            visible_offset: None,
            asked: None,
            stretching: None,
            stretch_focus: false,
            stretch_key: None,
            sweep: widgets::Sweep::default(),
            lane_sweep: widgets::Sweep::default(),
            lane_level: 0.,
            lane_shift: false,
            stroke: 0,
            band_base: None,
            selected: Vec::new(),
            selected_in: (0, 0),
            held: Held::default(),
            lane: Lane::default(),
            cursor: (Tick(0), loopcraft_project::ROOT_KEY),
            anchor: None,
            on_grid: false,
            keep_grid: false,
            fit: None,
            trim_target: None,
        }
    }
}

impl View {
    /// Claim the current bindings of the colour commands and of the time selection from the notes
    /// before Craft dispatches grid, navigation or window commands. The pointer may cross the panel
    /// edge in the same window batch as the shortcut.
    pub(super) fn capture_color_shortcut(&mut self, ctx: &egui::Context, keymap: &Keymap, events: &[egui::Event], enabled: bool) {
        self.color_keys.clear();
        let header = self.color_header.take();
        let marker_focused = std::mem::take(&mut self.marker_focused);
        let Some((id, layer, body)) = self.color_body.take() else { return };
        if !enabled || ctx.text_edit_focused() || widgets::menu_or_modal_open(ctx) {
            return;
        }
        let pointer = events
            .iter()
            .rev()
            .find_map(|event| match event {
                egui::Event::PointerMoved(pos) | egui::Event::PointerButton { pos, .. } => Some(Some(*pos)),
                egui::Event::PointerGone => Some(None),
                _ => None,
            })
            .unwrap_or_else(|| ctx.pointer_interact_pos());
        let Some(pos) = pointer else { return };
        let top = ctx.layer_id_at(pos);
        let over = |(layer, rect): (egui::LayerId, Rect)| {
            top == Some(layer) && rect.contains(ctx.layer_transform_from_global(layer).map_or(pos, |transform| transform * pos))
        };
        if !over((layer, body)) && !header.is_some_and(over) {
            return;
        }
        for (command, pick) in [("note.color", Pick::ChangeColor), ("note.selectColor", Pick::SelectColor), (TIME_OF_NOTES, Pick::TimeOfNotes)] {
            if marker_focused && command == TIME_OF_NOTES {
                continue;
            }
            if let Some(chord) = keymap.shown_chord(&CommandRef::new(command)) {
                keys::capture(ctx, id, chord);
                self.color_keys.push((id, chord, pick));
            }
        }
    }

    pub(crate) fn read_stretch_key(&mut self, events: &[egui::Event]) {
        self.stretch_key = events.iter().find_map(|event| match event {
            egui::Event::Key { key: Key::ArrowRight, pressed: true, modifiers, .. } => Some((1, modifiers.command)),
            egui::Event::Key { key: Key::ArrowLeft, pressed: true, modifiers, .. } => Some((-1, modifiers.command)),
            _ => None,
        });
    }

    pub(crate) fn waiting_for_properties(&self) -> bool {
        self.asked.is_some()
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

    /// The first tick the grid shows.
    pub fn scroll(&self) -> f32 {
        grid::app_tick(self.view.start)
    }

    /// Points a tick.
    pub fn px_per_tick(&self) -> f32 {
        (self.view.points_per_second * grid::tick(1.0).seconds()) as f32
    }

    /// The selection when note `i` is part of it, that note alone otherwise.
    fn group(&self, i: usize) -> Vec<usize> {
        if self.selected.contains(&i) { self.selected.clone() } else { vec![i] }
    }

    /// Selects `notes` of `project`, the project as a command run from outside the roll (a
    /// shortcut, a tool's dialog) left it and reported them in.
    pub(crate) fn select(&mut self, notes: Vec<usize>, project: &std::sync::Arc<Project>) {
        self.selected = notes;
        self.held.keep(project);
    }
}

/// The tick of framework time `t`, held to the ticks a note can have.
fn ticks(t: Tick) -> u32 {
    grid::app_tick(t).round().clamp(0.0, MAX_TICK as f32) as u32
}

/// A framework span of time in ticks, either way.
fn delta(t: Tick) -> i64 {
    grid::app_tick(t).round() as i64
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

/// The notes of `channel` (by id) in `pattern`. The selection names notes by their place: it
/// holds while these are as the roll left them, and goes when something else (an undo, a command
/// from elsewhere) has changed them.
fn shown(project: &Project, pattern: usize, channel: u32) -> Option<&Vec<Note>> {
    project.patterns.get(pattern)?.notes.get(&channel)
}

/// The snap the roll works to: its own, or the toolbar's while it follows that (Main).
fn roll_snap(app: &LoopcraftApp) -> Snap {
    app.session.view.piano.snap.unwrap_or(app.session.view.snap)
}

/// The roll's snap grid in ticks. Line follows the zoom of the music timeline.
fn snap_step(app: &LoopcraftApp, bar: u32) -> u32 {
    let beat = app.session.project.beat_ticks();
    let line = Snap::line(app.piano.px_per_tick(), grid::PIANO_LINE_PX, beat, bar);
    grid::snap_cell(roll_snap(app), line, beat, bar)
}

/// The grid the note tools work on: the snap grid, or steps when snap is off.
fn tool_grid(app: &LoopcraftApp, project: &Project) -> u32 {
    match snap_step(app, project.bar_ticks()) {
        1 => STEP,
        grid => grid,
    }
}

/// The roll's tool for the app's.
fn note_tool(tool: Tool) -> NoteTool {
    match tool {
        Tool::Draw => NoteTool::Draw,
        Tool::Paint => NoteTool::Paint,
        Tool::Delete => NoteTool::Delete,
        Tool::Mute => NoteTool::Mute,
        Tool::Slice => NoteTool::Slice,
        Tool::Select => NoteTool::Select,
    }
}

/// The menu entry that opens the dialog of the tool `id`; `keys` names its shortcut, if it has one.
fn dialog_item(id: &str, keys: &'static str) -> Option<MenuRow<Pick>> {
    let tool = pianotools::tool(id)?;
    let entry = Entry::new(Pick::Dialog(tool.id), format!("{}…", tool.label)).key(format!("dialog.{id}"));
    Some(if keys.is_empty() { MenuRow::Entry(entry) } else { MenuRow::Shortcut(entry, keys.into()) })
}

/// A plain entry of the note tools, keyed `id` under the menu's key.
fn item(pick: Pick, id: &str, label: &'static str) -> MenuRow<Pick> {
    MenuRow::Entry(Entry::new(pick, label).key(id.to_owned()))
}

/// An entry of the note tools that shows its shortcut.
fn keyed(pick: Pick, id: &str, label: &'static str, keys: &'static str) -> MenuRow<Pick> {
    MenuRow::Shortcut(Entry::new(pick, label).key(id.to_owned()), keys.into())
}

/// Keep the visible and spoken command labels together when a shortcut is rebound.
fn bound_item(pick: Pick, id: &'static str, label: &'static str, command: &str) -> MenuRow<Pick> {
    let keys = prefs::shortcut_of(command);
    if keys.is_empty() { item(pick, id, label) } else { MenuRow::Entry(Entry::new(pick, format!("{label} ({keys})")).key(id)) }
}

/// The note tools: what a right-click on the roll and the strip's Tools key open, as rows of the
/// menu they show in. The quick ones work on `grid`; `scale` is the highlighted scale, as its root
/// and name; the score export leads them where the host has a file picker (`can_export`). The time
/// edits need a time selection (`has_range`), and fitting it to the notes a selection (`has_notes`).
fn tools_menu(ui: &mut Ui, (has_range, has_notes): (bool, bool), grid: u32, scale: Option<(u8, &str)>, can_export: bool) -> Option<Pick> {
    let mut pick = None;
    for (id, label, command, params) in [
        ("insertSpace", "Insert space", "pianoRoll.insertSpace", json!({})),
        ("sliceAndInsertSpace", "Slice and insert space", "pianoRoll.insertSpace", json!({"slice":true})),
        ("deleteSpace", "Delete space", "pianoRoll.deleteSpace", json!({})),
    ] {
        if craft::ui::menu::MenuItem::new(label).automation_key(format!("piano.menu.{id}")).enabled(has_range).show(ui).ran {
            pick = Some(Pick::Time(command, params));
        }
    }
    let fit = match bound_item(Pick::TimeOfNotes, "timeOfNotes", "Time selection from the selected notes", TIME_OF_NOTES) {
        MenuRow::Entry(entry) => MenuRow::Entry(entry.enabled(has_notes)),
        row => row,
    };
    pick = menu_rows(ui, &[fit, MenuRow::Entry(Entry::separator())]).or(pick);
    if can_export {
        let score = [item(Pick::ExportMidi, "exportMidi", "Export score as MIDI…"), MenuRow::Entry(Entry::separator())];
        pick = menu_rows(ui, &score).or(pick);
    }
    let on_grid = json!({"grid": grid});
    let quick = [
        keyed(Pick::Run("note.quantize", on_grid.clone()), "quantize", "Quantize", "Ctrl+Q"),
        keyed(Pick::Run("note.legato", json!({})), "legato", "Legato", "Ctrl+L"),
        keyed(Pick::Run("note.chop", on_grid), "chop", "Chop", "Ctrl+U"),
        item(Pick::Run("note.glue", json!({})), "glue", "Glue"),
    ];
    pick = menu_rows(ui, &quick).or(pick);
    let chords: Vec<MenuRow<Pick>> = CHORDS
        .iter()
        .map(|(kind, _)| MenuRow::Entry(Entry::new(Pick::Run("note.chord", json!({"kind": kind})), title(kind)).key(format!("chord.{kind}"))))
        .collect();
    let flips = [("time", "In time"), ("pitch", "In pitch")]
        .map(|(axis, label)| MenuRow::Entry(Entry::new(Pick::Run("note.flip", json!({"axis": axis})), label).key(format!("flip.{axis}"))));
    for (label, key, rows) in [("Chord", "piano.menu.chord", &chords[..]), ("Flip", "piano.menu.flip", &flips[..])] {
        Menu::submenu_row_keyed(ui, label, key, true, None, |ui, _| {
            if let Some(picked) = menu_rows(ui, rows) {
                pick = Some(picked);
            }
        });
    }
    let limit = match scale {
        Some((root, kind)) => {
            let label = format!("Limit to {} {}", NOTE_NAMES.get(usize::from(root)).copied().unwrap_or_default(), title(kind).to_lowercase());
            MenuRow::Entry(Entry::new(Pick::Run("note.limit", json!({"key": root, "scale": kind})), label).key("scale"))
        }
        None => MenuRow::Entry(Entry::new(Pick::Run("note.limit", Value::Null), "Limit to scale (pick a scale above)").key("scale").enabled(false)),
    };
    let mut rows = vec![limit, MenuRow::Entry(Entry::separator())];
    rows.extend(
        [
            ("quantize", ""),
            ("staccato", ""),
            ("arpeggiate", ""),
            ("strum", ""),
            ("chop", ""),
            ("claw", "Alt+W"),
            ("flam", "Alt+F"),
            ("thin", ""),
            ("randomize", "Alt+R"),
            ("humanize", ""),
            ("scaleLevels", ""),
            ("lfo", ""),
        ]
        .into_iter()
        .filter_map(|(id, keys)| dialog_item(id, keys)),
    );
    rows.push(MenuRow::Entry(Entry::separator()));
    rows.extend(
        [("mute", "Mute or unmute", "note.mute"), ("slide", "Slide on or off", "note.slide"), ("porta", "Portamento on or off", "note.porta")]
            .map(|(id, label, command)| item(Pick::Run(command, json!({})), id, label)),
    );
    rows.push(bound_item(Pick::ChangeColor, "color", "Change color", "note.color"));
    pick = menu_rows(ui, &rows).or(pick);
    let mut moves: Vec<MenuRow<Pick>> = TRANSPOSE
        .iter()
        .map(|(_, semitones, id, label)| item(Pick::Run("note.transpose", json!({"semitones": semitones})), &format!("transpose.{id}"), label))
        .collect();
    moves.extend(dialog_item("transpose", ""));
    Menu::submenu_row_keyed(ui, "Transpose", "piano.menu.transpose", true, None, |ui, _| {
        if let Some(picked) = menu_rows(ui, &moves) {
            pick = Some(picked);
        }
    });
    let mut rest: Vec<MenuRow<Pick>> = ["length", "fine"].into_iter().filter_map(|id| dialog_item(id, "")).collect();
    rest.extend([
        keyed(Pick::Props, "props", "Properties…", "Alt+click a note"),
        MenuRow::Entry(Entry::separator()),
        keyed(Pick::SelectAll, "selectAll", "Select all", "Ctrl+A"),
        bound_item(Pick::SelectColor, "selectColor", "Select by color", "note.selectColor"),
        item(Pick::Stacked, "selectStacked", "Select stacked duplicates"),
        keyed(Pick::Invert, "invertSelection", "Invert selection", "Ctrl+I"),
    ]);
    menu_rows(ui, &rest).or(pick)
}

/// Preserve the target of Properties until the remaining clicks in this batch have
/// landed. Drawing appends notes, so it leaves the earlier indexes intact. Deleting
/// can pass an index to a different note, even an identical one in a stack.
struct Asked {
    project: Arc<Project>,
    pattern: usize,
    channel: u32,
    indexes: Vec<usize>,
}

impl Asked {
    fn settle(self, app: &mut LoopcraftApp, held: bool) {
        let session = &app.session;
        let Some(before) = shown(&self.project, self.pattern, self.channel) else { return };
        let same = session.pattern == self.pattern
            && session.project.channels.get(session.channel).is_some_and(|c| c.id == self.channel)
            && shown(&session.project, self.pattern, self.channel).is_some_and(|now| now.starts_with(before));
        if !same {
            pianotools::close_properties(app);
            return;
        }
        app.piano.select(self.indexes.clone(), &session.project);
        if held || app.input_waits() {
            app.piano.asked = Some(self);
        }
    }
}

/// On an edge, the release requests Properties. A further click from the
/// same batch can still draw before the form takes focus.
fn open_props(app: &mut LoopcraftApp, notes: &[Note]) {
    if app.input_waits()
        && !app.piano.selected.is_empty()
        && let Some(ch) = app.session.project.channels.get(app.session.channel)
    {
        app.piano.asked =
            Some(Asked { project: app.session.project.clone(), pattern: app.session.pattern, channel: ch.id, indexes: app.piano.selected.clone() });
    }
    if let Some(channel) = app.session.project.channels.get(app.session.channel).map(|ch| ch.id) {
        let pattern = app.session.pattern;
        open_selected_props(app, channel, pattern, notes);
    }
}

/// Opens the properties of the selection of `notes`, the notes of the channel (by id) `channel`
/// in `pattern`: one note's own values to set, or the amounts to change several notes (those in
/// the time selection, else every note, when none is selected) by. The dialog keeps to those notes
/// ([`Dialog::on`](loopcraft_engine::pianoroll::Dialog::on)).
fn open_selected_props(app: &mut LoopcraftApp, channel: u32, pattern: usize, notes: &[Note]) {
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

/// Runs what was picked from the note tools, by menu or by key, on the selected channel's notes.
fn run(app: &mut LoopcraftApp, pick: Pick) {
    let project = app.session.project.clone();
    let channel = app.session.channel;
    let Some(ch) = project.channels.get(channel) else { return };
    let notes = shown(&project, app.session.pattern, ch.id).map_or(&[][..], Vec::as_slice);
    let grid = tool_grid(app, &project);
    match pick {
        // With the handle focused the same horizontal keys stretch instead of moving the selection.
        Pick::Run("note.edit", _) if app.piano.stretch_focus => {}
        Pick::Run(command, params) => drop(app.note_tool(command, params)),
        Pick::Time(command, params) => {
            if app.exec(command, params).and_then(|r| r["removed"].as_u64()).unwrap_or(0) > 0 {
                app.piano.selected.clear();
            }
        }
        Pick::Rotate(by) => app.rotate_notes(by),
        Pick::ChangeColor => {
            app.note_tool("note.color", json!({"color": app.session.view.piano.color}));
        }
        Pick::SelectColor => {
            app.piano.selected = app.exec("note.selectColor", json!({"color": app.session.view.piano.color})).map(|r| indexes_of(&r)).unwrap_or_default();
        }
        Pick::Stacked => app.piano.selected = app.exec("note.stacked", json!({})).map(|r| indexes_of(&r)).unwrap_or_default(),
        // A dialog opens on the grid in use and on the level the lane shows, where its tool has those.
        Pick::Dialog(id) => {
            let given = json!({"grid": grid, "len": grid, "field": app.piano.lane.names().1});
            pianotools::open(app, id, &given);
        }
        Pick::Props => {
            let pattern = app.session.pattern;
            open_selected_props(app, ch.id, pattern, notes);
        }
        // With a time selection, all is all of it.
        Pick::SelectAll => app.piano.selected = app.session.view.piano.range.map_or_else(|| (0..notes.len()).collect(), |range| in_range(notes, range)),
        Pick::Invert => app.piano.selected = (0..notes.len()).filter(|i| !app.piano.selected.contains(i)).collect(),
        Pick::Erase => {
            let group = std::mem::take(&mut app.piano.selected);
            if !group.is_empty() {
                app.exec("note.removeMany", json!({"channel": channel, "indexes": group}));
            }
        }
        Pick::Lane(lane) => app.piano.lane = lane,
        Pick::ExportMidi => export::piano_score(app),
        // With no note selected, the time selection stays as it is.
        Pick::TimeOfNotes => drop(app.exec(TIME_OF_NOTES, json!({"channel": channel, "indexes": app.piano.selected}))),
    }
}

/// Shows the pattern, or the notes the tools act on, across the grid: the span of
/// `piano.rs`'s View menu, at least a step, and for the notes their keys, handed to the view and
/// the roll through [`View::fit`].
fn zoom(app: &mut LoopcraftApp, whole: bool) {
    let project = app.session.project.clone();
    let pattern = app.session.pattern;
    let Some(ch) = project.channels.get(app.session.channel) else { return };
    let notes = shown(&project, pattern, ch.id).map_or(&[][..], Vec::as_slice);
    // The selection is the notes the tools act on: its span in time, and in keys.
    let picked: Vec<&Note> = app.note_targets().map_or_else(|| notes.iter().collect(), |targets| targets.iter().filter_map(|i| notes.get(*i)).collect());
    let (from, to) = match (whole, app.session.view.piano.range.filter(|_| app.piano.selected.is_empty())) {
        (true, _) => (0, project.pattern_len(pattern)),
        (false, Some(range)) => range,
        (false, None) => time_of(picked.iter().copied()).unwrap_or_else(|| (0, project.pattern_len(pattern))),
    };
    let span = TimeRange::from_bounds(at(from), at(from.saturating_add(to.saturating_sub(from).max(STEP))));
    let keys = match (whole, picked.iter().map(|n| n.key).min(), picked.iter().map(|n| n.key).max()) {
        (false, Some(low), Some(high)) => Some(low..=high),
        _ => None,
    };
    if keys.is_some() {
        app.session.view.piano.keyboard_range = None;
    }
    app.piano.fit = Some(Fit { span, keys });
}

impl LoopcraftApp {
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

    /// Selecting an unlocked ghost makes it an ordinary note, so the
    /// original ghost part no longer exists to report its release. Check
    /// here even when the piano roll closed while the button was down.
    pub(crate) fn release_ghost(&mut self, ui: &Ui) {
        if self.piano.ghost_held && (!self.session.view.piano_roll || ui.input(|i| !i.focused || !i.pointer.primary_down())) {
            self.piano.ghost_held = false;
            self.preview(None, None);
        }
    }

    /// Sounds `note` (channel, key) at `vel` (the channel's own when left out) until another, or none, is asked for.
    pub(crate) fn preview(&mut self, note: Option<(usize, u8)>, vel: Option<f32>) {
        let channels = &self.session.project.channels;
        let sounding = note.and_then(|(channel, key)| Some((channels.get(channel)?.id, key)));
        if self.piano.previewing == sounding {
            return;
        }
        // A batched drag can report its audition one pass after the edit.
        // Keep the edit's notice unless the audition has news of its own.
        let notice = std::mem::take(&mut self.status);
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
        if self.status.is_empty() {
            self.status = notice;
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

/// The header holds the tools, the kind of note drawn, the grid's snap, the channel and the
/// scale's root; the rest is in the next row ([`strip`]), beside the editor tabs on a tiled desk.
/// `cx` is the header's instance of the roll's
/// command scope: what is fired at it with focus on a tool, this runs as the body does.
pub(crate) fn tools(app: &mut LoopcraftApp, ui: &mut Ui, cx: &mut BodyCx<'_>) {
    app.piano.color_header = Some((ui.layer_id(), ui.max_rect().intersect(ui.clip_rect())));
    let project = app.session.project.clone();
    let channel = app.session.channel;
    let (grid, step, bar) = (tool_grid(app, &project), snap_step(app, project.bar_ticks()), project.bar_ticks());
    let mut taken = Taken::default();
    roll_commands(cx, app.piano.on_grid, (step, bar, grid), &mut taken);
    let tools: Vec<Entry<Tool>> = TOOLS.iter().map(|(tool, name, hint)| Entry::new(*tool, *hint).icon(glyphs::tool_icon(*tool).id()).key(*name)).collect();
    let channels: Vec<Entry<usize>> = project.channels.iter().enumerate().map(|(i, c)| Entry::new(i, c.name.clone()).key(i.to_string())).collect();
    // PLAN: the sheet keeps `cycled` (click for the next root or scale, right-click for the one before); the root and the scale are `Select`s by decision, so it has no caller left and goes, as `caption_key` does.
    let roots: Vec<Entry<u8>> = NOTE_NAMES.iter().enumerate().map(|(i, name)| Entry::new(i as u8, *name).key(i.to_string())).collect();
    let mut chosen = channel;
    let mut snapped = None;
    let (main, set) = (app.session.view.snap, app.session.view.piano.clone());
    let piano = &mut app.session.view.piano;
    Bar::new("Piano roll tools", BarKind::Tool).pad_edges(PadEdges::Inline).show(ui, |ui, _| {
        let _ = Row::new()
            .theme(crate::theme::Part::Bright.scope(ui))
            .show(ui, |ui, _| Segmented::new("Tool", Bind::bound(&mut piano.tool), &tools).automation_key("piano.tool").show(ui));
        // The kind of note drawn: one of the two, or plain notes with both off.
        ToggleButton::new("Slide", Bind::bound(&mut piano.slide))
            .automation_key("piano.slide")
            .tooltip("Slide: the notes drawn and painted glide the notes sounding under them to their pitch, and start no sound")
            .show(ui);
        ToggleButton::new("Portamento", Bind::bound(&mut piano.porta))
            .painted("Porta")
            .automation_key("piano.porta")
            .tooltip("Portamento: the notes drawn and painted glide in from the note played before them, over the channel's Porta time")
            .show(ui);
        if let Some(ch) = project.channels.get(channel) {
            piano.color = color_button(ui, set.color, widgets::srgba_of(ch.color).into());
        }
        snapped = widgets::snap_picker(ui, "piano.snap", main, set.snap);
        widgets::fine().show(ui, |ui, _| {
            Select::new("Channel", Bind::bound(&mut chosen), &channels)
                .automation_key("piano.channel")
                .tooltip("The channel being edited: pick another to edit its notes without leaving the piano roll")
                .show(ui);
        });
        widgets::fine().show(ui, |ui, _| {
            Select::new("Scale root", Bind::bound(&mut piano.root), &roots)
                .automation_key("piano.scale.root")
                .tooltip("Scale root: pick the key the scale starts on")
                .show(ui);
        });
    });
    if let Some(snap) = snapped {
        app.exec("piano.snap", json!({"snap": snap}));
    }
    // Slide and portamento take over from each other: the one switched on turns the other off.
    let piano = &mut app.session.view.piano;
    if piano.slide && piano.porta {
        if set.slide {
            piano.slide = false;
        } else {
            piano.porta = false;
        }
    }
    if chosen != channel {
        app.exec("channel.select", json!({"channel": chosen}));
    }
    let pattern = app.session.pattern;
    taken.run_all(app, ui.ctx(), (channel, pattern), (step, bar));
}

/// The first group uses the channel. The remaining swatches have the same numbering in
/// the strip and the note names, and keep their colours across themes.
fn color_groups() -> &'static [(DataColor, String)] {
    static GROUPS: std::sync::LazyLock<Vec<(DataColor, String)>> = std::sync::LazyLock::new(|| {
        NOTE_GROUPS.iter().enumerate().map(|(i, &color)| (DataColor::new(Srgba::from(color).into()), format!("color {}", i + 2))).collect()
    });
    &GROUPS
}

fn color_button(ui: &mut Ui, group: u8, channel: Rgba) -> u8 {
    let color = group.checked_sub(1).and_then(|i| NOTE_GROUPS.get(usize::from(i))).copied().unwrap_or(channel);
    let number = u16::from(group) + 1;
    let swatch = Button::new("Note color")
        .automation_key("piano.color")
        .tooltip("Note color: the notes drawn, painted and stamped join this color group, which Change color and Select by color use. Click for the next, right-click for the one before")
        .painted(number.to_string())
        .value(format!("Color {number}"))
        .room_for(NOTE_COLORS.to_string())
        .tight()
        .tint(color)
        .show(ui);
    let step = if swatch.clicked() {
        1
    } else if swatch.context {
        NOTE_COLORS - 1
    } else {
        return group;
    };
    (group % NOTE_COLORS + step) % NOTE_COLORS
}

/// The second row holds the scale, the ghost controls, stamp, view and note tools.
fn strip(app: &mut LoopcraftApp, ui: &mut Ui, cx: &mut BodyCx<'_>) {
    let project = app.session.project.clone();
    let channel = app.session.channel;
    let grid = tool_grid(app, &project);
    if project.channels.get(channel).is_none() {
        return;
    }
    let set = app.session.view.piano.clone();
    // Off comes first, then the scales in their order.
    let kinds: Vec<Entry<String>> = std::iter::once(Entry::new(String::new(), "Scale: Off").key("0"))
        .chain(SCALES.iter().enumerate().map(|(i, scale)| Entry::new(scale.0.to_owned(), title(scale.0)).key((i + 1).to_string())))
        .collect();
    let stamp_name = |kind: &str| match kind {
        "" => "Stamp: Off".to_owned(),
        STAMP_RUN => "Stamp: Scale run".to_owned(),
        chord => format!("Stamp: {}", title(chord)),
    };
    let stamps: Vec<Entry<String>> = [""]
        .into_iter()
        .chain(CHORDS.iter().map(|c| c.0))
        .chain([STAMP_RUN])
        .enumerate()
        .map(|(n, kind)| Entry::new(kind.to_owned(), stamp_name(kind)).key(n.to_string()))
        .collect();
    let views = [
        MenuRow::Entry(Entry::new(ViewPick::Zoom(true), "Zoom to pattern").key("fit")),
        MenuRow::Entry(Entry::new(ViewPick::Zoom(false), "Zoom to selection").key("selection")),
        MenuRow::Shortcut(Entry::new(ViewPick::Keys(KEY_ZOOM), "Taller keys").key("taller"), "Ctrl+Alt+scroll".into()),
        MenuRow::Entry(Entry::new(ViewPick::Keys(1.0 / KEY_ZOOM), "Shorter keys").key("shorter")),
        MenuRow::Entry(Entry::new(ViewPick::Shade, "Velocity shading").key("shade").checked(set.velocity_shade)),
        MenuRow::Entry(Entry::new(ViewPick::ClearRange, "Clear the time selection").key("clearRange").enabled(set.range.is_some())),
    ];
    let scale = set.highlighted().map(|(kind, _)| (set.root, kind));
    let mut picks: Vec<Pick> = Vec::new();
    let mut viewed = None;
    let mut taken = Taken::default();
    let (on_grid, step, bar) = (app.piano.on_grid, snap_step(app, project.bar_ticks()), project.bar_ticks());
    let can_export = app.host.files().can_pick();
    let has_notes = !app.piano.selected.is_empty();
    let piano = &mut app.session.view.piano;
    // The row is in the body's instance of the roll's command scope, so the roll's keys act from its controls (L-213).
    roll_commands(cx, on_grid, (step, bar, grid), &mut taken);
    Bar::new("Piano roll options", BarKind::Tool).pad_edges(PadEdges::Inline).show(ui, |ui, _| {
        // A body may run twice in a pass: only the last run's picks count.
        picks.clear();
        widgets::fine().show(ui, |ui, _| {
            Select::new("Scale", Bind::bound(&mut piano.scale), &kinds)
                .automation_key("piano.scale.kind")
                .tooltip("Scale highlight: pick a scale. Its notes light up on the keys and rows")
                .show(ui);
        });
        let snap = ToggleButton::new("Snap", Bind::bound(&mut piano.snap_to_scale))
            .automation_key("piano.scale.snap")
            .tooltip("Scale snap: notes drawn and moved land on the highlighted scale")
            .show(ui);
        Menu::context("Input scale snap", &snap.response).show(ui, |ui, _| {
            for (id, label, on) in [("midi", "MIDI input", &mut piano.snap_midi), ("typing", "Typing keyboard", &mut piano.snap_typing)] {
                if craft::ui::menu::MenuItem::new(label).automation_key(format!("piano.scale.snap.{id}")).check(*on).show(ui).ran {
                    *on = !*on;
                }
            }
        });
        ToggleButton::new("Ghosts", Bind::bound(&mut piano.ghosts))
            .automation_key("piano.ghosts")
            .tooltip("Ghost notes: show the pattern's other channels faintly behind the grid")
            .show(ui);
        ToggleButton::new("Lock", Bind::bound(&mut piano.ghost_lock))
            .automation_key("piano.ghosts.lock")
            .tooltip("Ghost lock: ghost notes cannot be grabbed. Unlocked, a click on one edits its channel")
            .show(ui);
        widgets::fine().show(ui, |ui, _| {
            Select::new("Stamp", Bind::bound(&mut piano.stamp), &stamps)
                .automation_key("piano.stamp")
                .lists_every_option()
                .tooltip("Stamp: the draw tool lays down this chord, or a run up the highlighted scale, from the key you click")
                .show(ui);
        });
        let opener = Button::new("View")
            .automation_key("piano.view")
            .tooltip("View: zoom to the pattern or the selection, keyboard range, key height, velocity shading")
            .show(ui);
        viewed = Menu::new("View")
            .rows_key(Some("piano.view".into()))
            .opened_by(&opener.response, Trigger::Press)
            .show(ui, |ui, _| {
                let view = menu_rows(ui, &views);
                keyboard_range_menu(ui, set.keyboard_range).or(view)
            })
            .inner
            .flatten();
        let opener = Button::new("Tools")
            .automation_key("piano.tools")
            .tooltip("Note tools: they act on the selection, else the time selection, else every note")
            .show(ui);
        let shown = Menu::new("Note tools")
            .focus_mnemonics(true)
            .rows_key(Some("piano.menu".into()))
            .opened_by(&opener.response, Trigger::Press)
            .show(ui, |ui, _| tools_menu(ui, (set.range.is_some(), has_notes), grid, scale, can_export));
        picks.extend(shown.inner.flatten());
    });
    match viewed {
        Some(ViewPick::Zoom(whole)) => zoom(app, whole),
        Some(ViewPick::Keyboard(range)) => {
            app.session.view.piano.keyboard_range = range;
            if let Some((low, high)) = range
                && !(low..=high).contains(&app.piano.cursor.1)
            {
                app.piano.cursor.1 = app.piano.cursor.1.clamp(low, high);
                app.piano.anchor = None;
            }
        }
        Some(ViewPick::Keys(by)) => {
            let piano = &mut app.session.view.piano;
            piano.keyboard_range = None;
            piano.key_height = (piano.key_height.clamp(*KEY_HEIGHTS.start(), *KEY_HEIGHTS.end()) * by).clamp(*KEY_HEIGHTS.start(), *KEY_HEIGHTS.end());
        }
        Some(ViewPick::Shade) => app.session.view.piano.velocity_shade ^= true,
        Some(ViewPick::ClearRange) => app.session.view.piano.range = None,
        None => {}
    }
    for pick in picks {
        run(app, pick);
    }
    let pattern = app.session.pattern;
    taken.run_all(app, ui.ctx(), (channel, pattern), (step, bar));
}

/// What one instance of the roll's command scope took this pass.
#[derive(Default)]
struct Taken {
    /// The roll's own commands and the edit commands it answers, as picks.
    fired: Vec<Pick>,
    /// The cursor's editing commands.
    keyed: Vec<GridCommand>,
    /// The edit commands that are the app's (Undo, Redo and the rest).
    unhandled: Vec<craft::ui::runtime::commands::Fired>,
}

impl Taken {
    /// Runs the picks, then the app's commands; the caller runs `keyed`, where the cursor's edits belong in its pass.
    fn run(self, app: &mut LoopcraftApp) {
        for pick in self.fired {
            run(app, pick);
        }
        for fired in &self.unhandled {
            app.run_fired(fired);
        }
    }

    /// Runs the cursor's edits on the notes of `channel` in `pattern`, then the rest ([`Taken::run`]):
    /// for an instance outside the grid, where no pass of the grid's comes between.
    fn run_all(mut self, app: &mut LoopcraftApp, ctx: &egui::Context, (channel, pattern): (usize, usize), (step, bar): (u32, u32)) {
        for command in std::mem::take(&mut self.keyed) {
            grid_command(app, ctx, command, (channel, pattern), (step, bar));
        }
        self.run(app);
    }
}

/// Publishes the roll's commands on one instance of its scope and takes the ones fired at it: the
/// grid's commands are enabled while the grid has the keyboard.
fn roll_commands(cx: &mut impl Commands, on_grid: bool, (step, bar, grid): (u32, u32, u32), taken: &mut Taken) {
    for command in PianoCommand::ALL {
        cx.publish(command, CommandState::new().enabled(true));
    }
    for command in GridCommand::ALL {
        cx.publish(command, CommandState::new().enabled(on_grid));
    }
    cx.publish(EditCommands::SelectAll, CommandState::new().enabled(true));
    cx.publish(EditCommands::Delete, CommandState::new().enabled(true));
    // Each command is taken once, whichever run of the body takes it.
    while let Some((command, _)) = cx.take_command::<PianoCommand>() {
        taken.fired.push(command.pick(step, bar, grid));
    }
    while let Some((command, _)) = cx.take_command::<GridCommand>() {
        taken.keyed.push(command);
    }
    while let Some((command, fired)) = cx.take_command::<EditCommands>() {
        match command {
            EditCommands::SelectAll => taken.fired.push(Pick::SelectAll),
            EditCommands::Delete => taken.fired.push(Pick::Erase),
            _ => taken.unhandled.push(fired),
        }
    }
}

/// The browser's drop on the piano roll: what [`DragPayload::on_piano`] runs for the channel and
/// the pattern shown, its start on the grid line at or before the pointer (Alt places freely). The
/// target covers the whole roll, so what it turns down over the keys or the ruler reaches nothing
/// behind it.
struct PianoDrop<'a> {
    project: &'a Project,
    channel: usize,
    pattern: usize,
    /// Where a drop lands: the part of the roll under its ruler, from the time area's left edge.
    grid: Rect,
    /// The time axis the roll showed.
    axis: TimeAxis,
    targets: &'a SnapTargets,
}

impl DropTarget<DragPayload> for PianoDrop<'_> {
    /// The command, and the time it lands at.
    type Drop = ((&'static str, Value), Tick);

    fn accept(&self, payload: &DragPayload, at: Pos2, _: DropOperation) -> Option<Self::Drop> {
        if !self.grid.contains(at) {
            return None;
        }
        let t = snap_floor(self.targets, self.axis.tick_at(at.x, self.grid.left()));
        Some((payload.on_piano(self.project, self.channel, self.pattern, ticks(t))?, t))
    }

    /// The grid outlined, and the line the drop starts on.
    fn mark(&self, (_, t): &Self::Drop) -> DropMark {
        let x = self.axis.x_of(*t, self.grid.left());
        DropMark::region_at(self.grid, pos2(x, self.grid.top()), pos2(x, self.grid.bottom()))
    }
}

/// The rows of the lane-kind menu: what the lane edits, then the tools that work on its level.
fn lane_rows(lane: Lane) -> Vec<MenuRow<Pick>> {
    let mut rows: Vec<MenuRow<Pick>> = Lane::ALL
        .iter()
        .map(|l| {
            let (label, name) = l.names();
            MenuRow::Entry(Entry::new(Pick::Lane(*l), label).key(format!("lane.{name}")).checked(*l == lane))
        })
        .collect();
    rows.push(MenuRow::Entry(Entry::separator()));
    rows.extend(["lfo", "scaleLevels"].into_iter().filter_map(|id| dialog_item(id, "")));
    rows
}

/// The piano roll panel's body: the roll with its ruler on the pattern's time axis, in the roll's
/// command scope. `cx` is the body's instance of that scope, which the strip takes from.
pub(crate) fn show(app: &mut LoopcraftApp, ui: &mut Ui, cx: &mut BodyCx<'_>) {
    if app.session.project.channels.get(app.session.channel).is_none() {
        Text::new("Add a channel to edit its notes").show(ui);
        return;
    }
    app.piano.color_body = Some((ui.scope_id().with("note colors"), ui.layer_id(), ui.max_rect().intersect(ui.clip_rect())));
    // The strip's second row, over the roll. What its tools and menus run is in the notes the roll
    // reads after it, so the selection they keep is not taken for one made on other notes.
    strip(app, ui, cx);
    let project = app.session.project.clone();
    let (channel, pattern) = (app.session.channel, app.session.pattern);
    let Some(ch) = project.channels.get(channel) else { return };
    let notes = shown(&project, pattern, ch.id).map_or(&[][..], Vec::as_slice);
    if app.piano.held.stale(&project, |then, now| shown(then, pattern, ch.id) == shown(now, pattern, ch.id)) {
        app.piano.selected.clear();
    }
    if app.piano.selected_in != (channel, pattern) {
        // A Shift range on the cursor belongs to the notes it was made on: on others the next one
        // starts where the cursor is.
        (app.piano.selected, app.piano.anchor) = (Vec::new(), None);
        app.piano.selected_in = (channel, pattern);
    }
    app.piano.selected.retain(|i| *i < notes.len());
    let set = app.session.view.piano.clone();
    let bar = project.bar_ticks();
    let mode = roll_snap(app);
    let step = snap_step(app, bar);
    // A new grid sets the length until another note is drawn or resized. Free placement keeps it.
    if step > 1 && (mode, step) != app.piano.grid_len {
        app.piano.note_len = step;
    }
    app.piano.grid_len = (mode, step);
    let grid = if step == 1 { STEP } else { step };
    let highlighted = set.highlighted();
    let lane = app.piano.lane;
    let can_export = app.host.files().can_pick();
    let has_notes = !app.piano.selected.is_empty();

    let divisions: Arc<dyn TimeDivisions> = Arc::new(MusicGrid::piano(&project, mode, app.piano.px_per_tick()));
    let mut targets = SnapTargets::new();
    targets.grid(Arc::clone(&divisions));
    // Alt places freely.
    targets.suspend(SnapSuspend::Alt.is_held(craft::ui::runtime::pointer::mods(ui.ctx()), craft::keymap::egui::platform(ui.ctx())));
    let mut rolled: Vec<PianoNote> = notes
        .iter()
        .enumerate()
        .map(|(i, n)| {
            PianoNote::new(i as u64, at(n.start), at(n.len), n.key).level(lane.frac(n).clamp(0.0, 1.0)).velocity(n.vel).muted(n.muted).color_group(n.color)
        })
        .collect();
    if let Some(stretch) = &app.piano.stretching {
        stretch.preview(&mut rolled, notes, (ch.id, pattern));
    }
    // A press must select the right channel and audition the particular
    // note picked, even when that channel has several notes in view.
    let mut ghost_targets = Vec::new();
    let ghosts: Vec<PianoNote> = project
        .patterns
        .get(pattern)
        .filter(|_| set.ghosts)
        .into_iter()
        .flat_map(|pat| {
            project
                .channels
                .iter()
                .enumerate()
                .filter(|(i, _)| *i != channel)
                .flat_map(move |(i, c)| pat.notes.get(&c.id).into_iter().flatten().map(move |n| (i, n)))
        })
        .map(|(channel, n)| {
            let index = ghost_targets.len();
            ghost_targets.push((channel, n.key, n.vel));
            PianoNote::new(index as u64, at(n.start), at(n.len), n.key)
        })
        .collect();
    let selection: Vec<u64> = app.piano.selected.iter().map(|i| *i as u64).collect();
    let scale: Option<[bool; 12]> = highlighted.map(|(_, tones)| std::array::from_fn(|pc| in_scale(pc as u8, set.root, tones)));
    // A key of a kit is a pad, whatever its colour on a piano: it goes by the pad's name.
    let names = |key: u8| crate::pads::key_pad(&ch.plugin, key);
    // The cursor has no length and is told as where it stands in beats; a note by its place and length.
    let beat = project.beat_ticks();
    let places = |start: Tick, len: Tick| {
        if ticks(len) == 0 { readout::beat_place(ticks(start), beat, bar) } else { readout::place(ticks(start), ticks(len), bar) }
    };
    let held: Vec<u8> = app
        .piano
        .previewing
        .filter(|(on, _)| *on == ch.id)
        .map(|(_, key)| key)
        .into_iter()
        .chain(app.held.iter().filter(|held| held.1.id() == Some(ch.id)).map(|held| held.0))
        .collect();
    let levels = NoteLevels::new(lane.names().0, lane.bipolar()).prefer_selected_stem(true);
    let sweeps = [(Mods::NONE, RulerSpan::InOut)];
    // The pitch grid uses the full span. Only the ruler takes the last included tick as Out.
    let time_selection = set.range.map(|(from, to)| TimeRange::from_bounds(at(from), at(to)));
    let in_out = time_selection.map_or((None, None), |span| (Some(span.start), Some(span.end() - at(1))));
    if let Some(source) = app.piano.open_at.take() {
        app.piano.view.start = at(source);
        app.piano.open_held = app.transport.playing;
    }
    let pinned = app.piano.open_held
        || app.input_batched()
        || app.piano.placed.is_some()
        || app.piano.sweep.pins_view(ui)
        || app.piano.lane_sweep.pins_view(ui)
        || app.piano.stretching.is_some()
        || app.piano.stretch_focus;
    // Only a playing pattern has a guide here. Follow can be off while that clock is still running:
    // telling TimelineView it stopped would make each new tick a seek that reveals the playhead.
    let pattern_playing = !app.session.song_mode && app.transport.playing;
    let follow_playhead = app.session.record.auto_scroll && pattern_playing && !pinned;
    let follow =
        if app.session.record.smooth_scroll && Env::of(ui).motion.mode == craft::behavior::MotionMode::Full { FollowMode::Center } else { FollowMode::Page };
    let playhead = grid::tick(app.transport.tick as f32);
    // The timeline fills the pane, but the roll uses its first column for
    // piano keys. The visible page ends one keyboard width sooner.
    if app.piano.grid_width > 0.0
        && let Some(start) = app.piano.follow.update(follow, follow_playhead, &app.piano.view, app.piano.grid_width, playhead, Some(divisions.as_ref()))
    {
        app.piano.view.start = start;
    }
    let end = at(project.pattern_len(pattern));
    let fitted = set.keyboard_range.filter(|&(low, high)| low <= high && high <= 127);
    let (fit_span, fit_keys) = app.piano.fit.take().map_or((None, None), |fit| (Some(fit.span), fit.keys));
    let menu_scale = highlighted.map(|(kind, _)| (set.root, kind));
    // The pattern's end, and while step edit is on the step cursor, where it writes the next played note.
    let mut marks = vec![TimeMark::new("end", "Pattern end", end, TimeMarkLook::Flag)];
    if app.session.record.step_edit {
        marks.push(TimeMark::new("step", "Step edit position", at(app.session.live.step), TimeMarkLook::Line));
    }
    let lanes = lane_rows(lane);

    let overlay = Overlay::default();
    let mut report: Option<PianoRollOutput> = None;
    let mut axis: Option<TimeAxis> = None;
    let mut taken = Taken::default();
    let on_grid = app.piano.on_grid;
    let arrow_pressed = ui.input(|i| {
        i.events.iter().any(|e| {
            matches!(
                e,
                egui::Event::Key {
                    key: Key::ArrowUp | Key::ArrowDown | Key::ArrowLeft | Key::ArrowRight,
                    pressed: true,
                    modifiers,
                    ..
                } if !modifiers.alt
            )
        })
    });
    let View { view, top_key, cursor, anchor, .. } = &mut app.piano;
    let body = crate::widgets::built_apart(|| Stack::new().sizing(Sizing::Fill)).show(ui, |ui, _| {
        // The roll paints its own pitch rows and divisions starting after the key gutter.
        // A clip may start far past the pattern's notes. Give the timeline just enough extra
        // room to keep that view, without moving the pattern end flag or extending the pattern.
        let extent = end.max(view.time_at(ui.available_width(), 0.0) - craft::timeline::time::VIEW_EXTENT_PAST_END);
        let timeline = TimelineView::new("Piano roll", Bind::bound(&mut *view), grid::format(), extent)
            .automation_key("piano.timeline")
            .tooltip("Piano roll: drag the bottom scrollbar to move through the pattern")
            .plain()
            .bar()
            .divisions(Arc::clone(&divisions))
            .time_keys(TimeKeys::Cells)
            .follow(FollowMode::None, pattern_playing, pattern_playing.then_some(playhead))
            .overlay(&overlay)
            .marks(&marks[..]);
        let timeline = match fit_span {
            Some(range) => timeline.show_range(range),
            None => timeline,
        };
        let mut shown = timeline.show(ui, |ui, body| {
            // The music timeline floats its scroll bar over the bottom edge. Leave it clear of the level lane and its menu.
            let rail = StyleCx::of_env(ui.ctx(), &Env::of(ui)).scroll_bar().thickness;
            let room = body.rect.with_max_y((body.rect.bottom() - rail).max(body.rect.top()));
            // The grid's instance of the roll's scope sits inside the time view's own scope, which binds `=` and `-` to
            // zoom: the inner scope wins them, for Lengthen and Shorten. The panel's body and header are its other instances.
            crate::widgets::built_apart(|| Stack::new().sizing(Sizing::Fill).command_scope(<PianoCommand as CommandSet>::SCOPE))
                .show_at(ui, room, |ui, cx| {
            roll_commands(cx, on_grid, (step, bar, grid), &mut taken);
            let ruler = TimelineRuler::new("Ruler", Bind::given(playhead))
                .look(RulerLook::Music)
                .hide_playhead(!pattern_playing)
                .automation_key("piano.ruler")
                .tooltip("Ruler: click to place the step-edit cursor, drag to select a stretch of time for the note tools and Select all. The flag marks the pattern's end")
                .sweeps(&sweeps)
                .sweep_snap(SweepSnap::Nearest)
                .in_out(in_out)
                .snap(&targets);
            let (low, high) = fitted.unwrap_or((0, 127));
            let keys = PianoKeys::new("Keys", low..=high).names(&names).held(&held).automation_key("piano.keys").tooltip("Keyboard: press to hear a note");
            let corner = Button::new(lane.names().0).automation_key("piano.lane.kind").tooltip("What the lane's stems edit, and the tools that shape it: an LFO, scaling");
            // Grid: what the pointer does depends on the tool. The hint stays this short: a long tooltip opens over the cells
            // below the pointer and takes the clicks meant for them.
            let tool_hint = TOOLS.iter().find(|(tool, ..)| *tool == set.tool).map_or("", |(.., hint)| *hint);
            let roll = PianoRoll::new("Piano roll", &rolled[..], Bind::bound(&mut *top_key))
                .automation_key("piano")
                .tooltip(tool_hint)
                // Its editing keys are the grid's commands (`GridCommand`), rebound like any.
                .edit_keys(EditKeys::Commands)
                // The cursor keeps plain, Shift and bar moves. Cmd+Shift rotates
                // notes even with the keyboard on the grid.
                .cursor_mods(NudgeMods::STEPS.with(Mods::CMD).with(Mods {ctrl:true, ..Mods::NONE}).with(Mods {ctrl:true, ..Mods::CMD}))
                .sizing(Sizing::Fill)
                .ghosts(&ghosts[..])
                .ghosts_pickable(!set.ghost_lock)
                .selection(&selection[..])
                .tool(note_tool(set.tool))
                .grid_cursor(crate::glyphs::tool_cursor(set.tool))
                .key_height(set.key_height)
                .fit_keyboard(fitted.is_some())
                // Pattern grids use the base meter and a single snap step at the current zoom.
                .uniform_cells(true)
                .snap(&targets)
                .levels(levels.clone())
                .cursor(Bind::bound(&mut *cursor))
                .cursor_anchor(Bind::bound(&mut *anchor))
                .note_color(egui::Color32::from(widgets::srgba_of(ch.color)))
                .color_groups(color_groups())
                .shade_by_level(set.velocity_shade)
                .keys(keys)
                .ruler(ruler)
                .lane_corner(corner)
                .places(&places);
            let roll = match time_selection {
                Some(span) => roll.time_selection(span),
                None => roll,
            };
            let roll = match scale {
                Some(scale) => roll.scale(scale).scale_root(set.root),
                None => roll,
            };
            let roll = match fit_keys.clone() {
                Some(keys) => roll.show_keys(keys),
                None => roll,
            };
            let roll = roll.show(ui);
            // The ruler starts after the piano keys. Carry its marks down the notes to the level lane.
            if let Some(ruler) = &roll.ruler {
                let head = ruler.playhead.response.rect;
                let bottom = roll.lane_corner.as_ref().map_or(roll.response.rect.bottom(), |corner| corner.response.rect.top());
                overlay.panes(Rect::from_min_max(head.left_bottom(), pos2(head.right(), bottom)), head.left());
            }
            let env = Env::of(ui);
            Some((roll, time_axis(&env.view())))
                })
                .inner
                .flatten()
        });
        shown.settle(|_, out| (report, axis) = out.take().map_or((None, None), |(roll, shown_axis)| (Some(roll), shown_axis)));
        if let Some(corner) = report.as_ref().and_then(|roll| roll.lane_corner.as_ref()) {
            let menu = Menu::new("Lane").rows_key(Some("piano.menu".into())).opened_by(&corner.response, Trigger::Press).show(ui, |ui, _| menu_rows(ui, &lanes));
            taken.fired.extend(menu.inner.flatten());
        }
    });
    // A pattern or a MIDI file from the browser, dropped on the grid: under the ruler, from where
    // its time starts.
    if std::mem::take(&mut app.piano.keep_grid)
        && let Some(roll) = &report
        && app.session.view.piano.dialog.as_ref().is_some_and(|d| d.on.is_some())
        && !app.dialogs.shows_modal()
        && ui.input(|i| i.focused && !i.pointer.any_pressed() && !i.key_pressed(Key::Tab))
    {
        use craft::ui::runtime::focus::{FocusTarget, request};
        request(ui.ctx(), FocusTarget::Id(roll.response.id));
    }
    app.piano.on_grid = report.as_ref().is_some_and(|roll| craft::ui::runtime::focus::is_focused(ui.ctx(), roll.response.id));
    // When the grid keeps focus behind its modeless Properties form, the
    // form itself receives no Escape. Give it only the unclaimed window
    // Cancel, leaving any in-progress gesture, modal or menu in charge.
    if app.piano.on_grid
        && app.session.view.piano.dialog.as_ref().is_some_and(|d| d.on.is_some())
        && !ui.input(|i| i.pointer.any_down())
        && !app.dialogs.shows_modal()
        && craft::ui::runtime::overlay::open_popups(ui.ctx()).is_empty()
        && !craft::ui::runtime::overlay::any_open(ui.ctx(), craft::ui::runtime::overlay::OpenFilter::Modal)
        && craft::ui::runtime::keys::with_window_intents(ui.ctx(), false, |window| window.take(craft::ui::runtime::keys::Intent::Cancel))
    {
        app.session.view.piano.dialog = None;
    }
    let zone = body.output.rect.intersect(ui.clip_rect());
    let axis = axis.unwrap_or_else(|| TimeAxis::new(app.piano.view, grid::format(), end));
    let ruler = report.as_ref().and_then(|roll| roll.ruler.as_ref()).map(|ruler| ruler.playhead.response.rect);
    let landing = ruler.map_or(Rect::NOTHING, |ruler| Rect::from_min_max(pos2(axis.time_rect(ruler).left(), ruler.bottom()), zone.max).intersect(zone));
    app.piano.grid_width = ruler.map_or(0., |rect| rect.width());
    let target = PianoDrop { project: &project, channel, pattern, grid: landing, axis, targets: &targets };
    let dropped = drag::zone_target(ui, ui.scope_id().with("piano.drop"), DropZone::new(ui.layer_id(), zone), &target);
    if (app.piano.on_grid && arrow_pressed)
        || app.piano.trim_target.as_ref().is_some_and(|t| {
            !Arc::ptr_eq(&t.project, &app.session.project)
                || t.channel_id != ch.id
                || t.pattern != pattern
                || t.cursor != (ticks(app.piano.cursor.0), app.piano.cursor.1)
                || !app.piano.selected.is_empty()
                || !app.piano.on_grid
        })
    {
        app.piano.trim_target = None;
    }
    for command in std::mem::take(&mut taken.keyed) {
        grid_command(app, ui.ctx(), command, (channel, pattern), (step, bar));
    }

    let asked = app.piano.asked.take().filter(|_| set.dialog.as_ref().is_some_and(|d| matches!(d.tool.as_str(), PROPS | PROPS_MANY)));
    if let Some(mut out) = report {
        app.piano.grid_bounds = ruler.map(|ruler| {
            let bottom = out.lane_corner.as_ref().map_or(out.response.rect.bottom(), |corner| corner.response.rect.top());
            Rect::from_min_max(pos2(axis.time_rect(ruler).left(), ruler.bottom()), pos2(out.response.rect.right(), bottom))
        });
        app.piano.grid_clip = zone.intersect(out.response.interact_rect);
        // The middle button pans the view; with Ctrl it zooms the key rows, with Alt time (up zooms in).
        // Only a press on the grid itself starts it.
        if let Some(bounds) = app.piano.grid_bounds
            && let Some(drag) = widgets::middle_drag(ui, "piano.grid", bounds.intersect(app.piano.grid_clip), out.response.layer_id)
        {
            for step in drag.moves {
                match step {
                    // A new row height leaves a fitted keyboard range, as the wheel does.
                    widgets::MiddleMove::Height(dy) => {
                        let piano = &mut app.session.view.piano;
                        piano.keyboard_range = None;
                        piano.key_height = (piano.key_height * widgets::drag_zoom(dy)).clamp(*KEY_HEIGHTS.start(), *KEY_HEIGHTS.end());
                    }
                    widgets::MiddleMove::Time(dy) => {
                        let view = &mut app.piano.view;
                        view.zoom_about_within(f64::from(widgets::drag_zoom(dy)), view.start, bounds.width(), end);
                    }
                    widgets::MiddleMove::Pan(by) => {
                        if by.x != 0.0 {
                            app.piano.view.scroll_by(-by.x, end, bounds.width());
                        }
                        // The roll keeps the top key within the rows it has.
                        if by.y != 0.0 {
                            app.piano.top_key = (app.piano.top_key + by.y / app.session.view.piano.key_height).clamp(0.0, 127.0);
                            app.session.view.piano.keyboard_range = None;
                        }
                    }
                }
            }
        }
        let mut right_empty = false;
        if asked.is_some() {
            // The following Draw click still places its note. A click on a ghost or
            // a press held on another note cannot change the target of Apply.
            app.piano.claimed = true;
            out.ghost = None;
            out.open = None;
            out.select = None;
            out.edit = None;
        } else if let Some(ruler) = ruler {
            right_empty = pointers::apply(app, ui, &mut out, ruler, landing, &axis);
        }
        // Context openers see every secondary release. Use the eraser's
        // own verdict for a pointer, including when the click followed
        // another release in the same input batch. Keyboard requests and
        // an already open menu still go through the regular menu path.
        let pointer_menu = widgets::right_clicked(&out.response);
        if right_empty || !pointer_menu {
            let menu = Menu::context("Note tools", &out.response)
                .focus_mnemonics(true)
                .automation_key("piano.menu")
                .show(ui, |ui, _| tools_menu(ui, (set.range.is_some(), has_notes), grid, menu_scale, can_export));
            taken.fired.extend(menu.inner.flatten());
        }
        if let Some(ruler) = out.ruler.take() {
            let swept = ruler.in_out.as_ref().and_then(|event| event.value()).filter(|band| band.grab == RangeGrab::Sweep).map(|band| band.range);
            if let Some(range) = swept {
                let (a, b) = (ticks(range.start), ticks(range.end()));
                app.session.view.piano.range = (a != b).then_some((a.min(b), a.max(b)));
            }
            // A click on the ruler places the step cursor (where step edit writes the next played note).
            if let Some((RulerSpan::InOut, t)) = ruler.sweep_click {
                app.exec("options.stepEdit", json!({"at": ticks(t)}));
                app.session.view.piano.range = None;
            }
        }
        let ghost = out.ghost.and_then(|index| ghost_targets.get(index as usize)).copied();
        // Pointer edits above still need the rows that were painted this frame.
        if out.release_keyboard || fitted.is_some_and(|(lo, hi)| !(lo..=hi).contains(&app.piano.cursor.1)) {
            app.session.view.piano.keyboard_range = None;
        }
        applied(app, out, (channel, notes), &set, asked.as_ref(), ghost);
    }
    // A batch makes one colour pick, the last press. An earlier Change color must
    // not recolour the whole phrase when the batch ends with Select by color. Fitting the time
    // selection changes no note, so each of its presses counts.
    let mut last = None;
    for &(id, chord, ref pick) in &app.piano.color_keys {
        while let Some((_, place)) = keys::take_first_claimed_placed(ui.ctx(), id, &[chord]) {
            if matches!(pick, Pick::TimeOfNotes) {
                taken.fired.push(Pick::TimeOfNotes);
            } else if last.is_none_or(|(previous, _)| place > previous) {
                last = Some((place, pick));
            }
        }
    }
    if let Some((_, pick)) = last {
        taken.fired.push(pick.clone());
    }
    taken.run(app);
    if let Some(asked) = asked {
        asked.settle(app, ui.input(|i| i.focused && i.pointer.primary_down()));
    }
    if let Some(((command, params), _)) = dropped {
        app.exec(command, params);
    }
}

/// Runs what the roll reported on `notes` (as this pass showed them) of `channel`, through the
/// `note.*` commands.
fn applied(
    app: &mut LoopcraftApp,
    mut out: PianoRollOutput,
    (channel, notes): (usize, &[Note]),
    set: &loopcraft_engine::pianoroll::State,
    asked: Option<&Asked>,
    ghost: Option<(usize, u8, f32)>,
) {
    // A key drawn or dragged to: on the highlighted scale, when notes snap to it.
    let highlighted = set.highlighted();
    let in_key = |key: u8| match highlighted.filter(|_| set.snap_to_scale) {
        Some((_, tones)) => match set.keyboard_range {
            Some((low, high)) => (low..=high).filter(|&k| in_scale(k, set.root, tones)).min_by_key(|&k| k.abs_diff(key)).unwrap_or(key),
            None => nearest_in_scale(key, set.root, tones),
        },
        None => key,
    };
    pointers::carry_draw(app, &mut out, in_key);
    match out.select {
        Some(SelectionChange::Set(ids)) => app.piano.selected = ids.into_iter().map(|id| id as usize).collect(),
        Some(SelectionChange::Toggle(id)) => {
            let selected = &mut app.piano.selected;
            match selected.iter().position(|i| *i as u64 == id) {
                Some(at) => drop(selected.remove(at)),
                None => selected.push(id as usize),
            }
        }
        Some(SelectionChange::Clear) => app.piano.selected.clear(),
        _ => {}
    }
    if let Some(mut event) = out.edit {
        // The roll reports a total from the press. Snap that destination,
        // including its audition, leaving keyboard steps and Escape alone.
        if let (
            Some((id, origin)),
            EditEvent::Update { value: NoteEdit::Move { notes, dkey, .. }, .. } | EditEvent::Commit { after: NoteEdit::Move { notes, dkey, .. }, .. },
        ) = (app.piano.move_anchor, &mut event)
            && notes.contains(&id)
            && set.snap_to_scale
        {
            let pitch = in_key(i16::from(origin).saturating_add(*dkey).clamp(0, 127) as u8);
            *dkey = i16::from(pitch) - i16::from(origin);
            if let Some(Some((sounding, Some(held)))) = &mut out.audition
                && *held == id
            {
                *sounding = pitch;
            }
        }
        // The roll previews a resize while it is held; it lands once, when let go of intact.
        if let EditEvent::Commit { after: NoteEdit::Resize { notes, dlen, least, .. }, .. } = &event {
            resize(app, channel, notes, *dlen, *least);
        }
        let mut events = EditEvents::new();
        events.push(event);
        for (edit, key) in crate::gesture::steps(&events, "note") {
            edited(app, channel, edit, key);
        }
    }
    if let Some(event) = out.level {
        let mut events = EditEvents::new();
        events.push(event);
        let lane = app.piano.lane;
        for ((id, frac), key) in crate::gesture::steps(&events, lane.names().1) {
            // Near the centre line, pan and pitch settle on it.
            let frac = if lane.bipolar() && (frac - 0.5).abs() < 0.05 { 0.5 } else { frac };
            let (command, mut params) = lane.set(id as usize, frac);
            params["channel"] = json!(channel);
            if let Some(key) = key {
                params["drag"] = json!(key);
            }
            app.exec(command, params);
        }
    }
    let stamping = set.tool == Tool::Draw && !set.stamp.is_empty();
    let run_scale = highlighted.map_or("major", |(name, _)| name);
    for (t, key, press) in out.place {
        // Of the kind the draw mode says: plain, slide or portamento notes.
        let mut params = json!({"channel": channel, "start": ticks(t), "key": in_key(key), "len": app.piano.note_len, "slide": set.slide, "porta": set.porta, "color": set.color});
        let made = if stamping {
            // A stamp is one undo step, and stays selected so a drag moves all of it.
            (params["kind"], params["scale"]) = (json!(set.stamp), json!(run_scale));
            app.piano.selected = app.exec("note.stamp", params).map(|made| indexes_of(&made)).unwrap_or_default();
            app.piano.selected.clone()
        } else {
            // Every cell of one press, a paint stroke's first included, is one undo step.
            if set.tool != Tool::Paint {
                app.piano.selected.clear();
            }
            params["drag"] = json!(gesture::drag_key("place", press));
            // A Draw click queued with an edge Alt-click belongs to the grid
            // before Properties opens. Finish opening on the appended row
            // only if that precise click was the sole intervening edit.
            let pending = asked.filter(|_| {
                app.session.view.piano.dialog.as_ref().and_then(|d| d.on.as_ref()).is_some_and(|on| on.live(&app.session.project) == Some(channel))
            });
            let added = app.exec("note.add", params);
            if added.is_some()
                && let Some(asked) = pending
                && let Some(row) = shown(&app.session.project.clone(), asked.pattern, asked.channel)
                && row.len() > notes.len()
                && row.starts_with(notes)
            {
                app.piano.selected.clone_from(&asked.indexes);
                open_selected_props(app, asked.channel, asked.pattern, row);
            }
            added.and_then(|v| v["index"].as_u64()).map_or_else(Vec::new, |id| vec![id as usize])
        };
        if set.tool == Tool::Draw && !made.is_empty() {
            let target = pointers::NewNotes { channel, pattern: app.session.pattern, start: ticks(t), key: in_key(key), indexes: made };
            app.piano.held.keep(&app.session.project);
            app.piano.placed = gesture::Placement::begin(&out.response.ctx, app.session.revision, press, target);
        }
    }
    if let Some(id) = out.open {
        app.piano.selected = app.piano.group(id as usize);
        if let Some(id) = app.session.project.channels.get(channel).map(|ch| ch.id) {
            let pattern = app.session.pattern;
            open_selected_props(app, id, pattern, notes);
        }
    }
    if !out.erase.is_empty() {
        app.piano.selected.clear();
        let indexes: Vec<usize> = out.erase.iter().map(|id| *id as usize).collect();
        app.exec("note.removeMany", json!({"channel": channel, "indexes": indexes}));
    }
    // A selected note takes the selection with it.
    if let Some(id) = out.mute {
        app.exec("note.mute", json!({"channel": channel, "indexes": app.piano.group(id as usize)}));
    }
    // A click cuts the note it lands on, a drag up or down every note of the rows it spans: one step to undo. The roll
    // names the notes as this pass showed them, and a key in the same frame (Delete) may have taken some away since:
    // the cut goes to the notes still there, at their places now.
    if let Some((ids, t)) = out.slice {
        let project = &app.session.project;
        let live = project.channels.get(channel).and_then(|c| shown(project, app.session.pattern, c.id)).map_or(&[][..], Vec::as_slice);
        let mut indexes: Vec<usize> = Vec::with_capacity(ids.len());
        for note in ids.iter().filter_map(|id| notes.get(*id as usize)) {
            if let Some((i, _)) = live.iter().enumerate().find(|(i, n)| *n == note && !indexes.contains(i)) {
                indexes.push(i);
            }
        }
        if !indexes.is_empty() {
            app.exec("note.slice", json!({"channel": channel, "indexes": indexes, "tick": ticks(t)}));
        }
    }
    if let Some((other, key, velocity)) = ghost.filter(|_| !set.ghost_lock)
        && app.exec("channel.select", json!({"channel": other})).is_some()
    {
        app.preview(Some((other, key)), Some(velocity));
        app.piano.ghost_held = true;
    }
    // One note sounds at a time: a pressed note at its own velocity, a key of the gutter or the
    // grid at the channel's.
    match out.audition {
        Some(Some((key, note))) => app.preview(Some((channel, key)), note.and_then(|id| notes.get(id as usize)).map(|n| n.vel)),
        Some(None) => app.preview(None, None),
        None => {}
    }
    if let Some(height) = out.key_height {
        app.session.view.piano.key_height = height;
    }
}

/// Runs one step of a note edit; `key` is the drag's undo merge key, none for a step of its own.
fn edited(app: &mut LoopcraftApp, channel: usize, edit: NoteEdit, key: Option<String>) {
    // The roll reports the move since the press: under the drag's key the engine applies it to
    // the notes as the drag found them. A resize lands whole on its release ([`resize`]); its other
    // steps are the roll's preview.
    if let NoteEdit::Move { notes, dt, dkey } = edit {
        if notes.is_empty() {
            return;
        }
        let mut params = json!({"channel": channel, "indexes": notes, "dstart": delta(dt), "dkey": i64::from(dkey)});
        if let Some(key) = key {
            params["drag"] = json!(key);
        }
        app.exec("note.edit", params);
    }
}

/// Lands the resize the roll reports let go of: `dlen` more on each of `notes` (what it took hold
/// of: the selection when the grabbed note was in it, that note alone otherwise), as one command
/// and one undo step, none of them shorter than `least` (the grid cell at the grabbed note's
/// start). A note resized alone gives its new length to the notes placed next.
fn resize(app: &mut LoopcraftApp, channel: usize, notes: &[u64], dlen: Tick, least: Tick) {
    let dlen = delta(dlen);
    if notes.is_empty() || dlen == 0 {
        return;
    }
    let indexes: Vec<usize> = notes.iter().map(|id| *id as usize).collect();
    app.exec("note.edit", json!({"channel": channel, "indexes": indexes, "dlen": dlen, "shortest": delta(least).max(1)}));
    if let [note] = notes {
        let id = app.session.project.channels.get(channel).map(|ch| ch.id);
        let resized = id.and_then(|id| shown(&app.session.project, app.session.pattern, id)).and_then(|notes| notes.get(*note as usize)).map(|n| n.len);
        if let Some(len) = resized {
            app.piano.note_len = len;
        }
    }
    // The selection names the notes as the resize left them.
    app.piano.held.keep(&app.session.project);
}

#[cfg(test)]
mod tests {
    use egui::{Pos2, pos2};
    use loopcraft_engine::{Session, View};

    use super::*;
    use crate::rig::Rig;

    /// The piano roll alone on the desk, on the first channel of a new project. Alone, so that all
    /// of it stays on screen when another test makes the interface larger (the preferences are
    /// process-wide).
    fn rig() -> Rig {
        let mut session = Session::default();
        session.view = View { browser: false, channel_rack: false, mixer: false, playlist: false, piano_roll: true, ..View::default() };
        Rig::windows(session, 1.0 / 60.0, |app| app)
    }

    /// Where `key` at `tick` is on the grid: the key's row in the gutter, and the tick on the
    /// view's axis from the gutter's right edge, where the grid begins.
    fn cell(rig: &Rig, tick: u32, key: u8) -> Pos2 {
        let row = rig.rect(&format!("piano.keys.key{key}"));
        let view = &rig.app().piano;
        pos2(row.right() + (tick as f32 - view.scroll()) * view.px_per_tick(), row.center().y)
    }

    /// Where `tick` is on the ruler.
    fn on_ruler(rig: &Rig, tick: u32) -> Pos2 {
        let ruler = rig.rect("piano.ruler");
        let view = &rig.app().piano;
        pos2(ruler.left() + (tick as f32 - view.scroll()) * view.px_per_tick(), ruler.center().y)
    }

    /// A key pressed with `modifiers` held (`"shift"`, `"ctrl"`, `"alt"`).
    fn press(rig: &mut Rig, key: &str, modifiers: &[&str]) {
        let mut params = json!({"key": key});
        for held in modifiers {
            params[*held] = json!(true);
        }
        rig.send("ui.key", params);
    }

    /// The selected channel's notes, in stored order.
    fn notes(rig: &Rig) -> Vec<Note> {
        let session = &rig.app().session;
        let id = session.project.channels[session.channel].id;
        session.project.patterns[0].notes.get(&id).cloned().unwrap_or_default()
    }

    fn steps(rig: &Rig) -> usize {
        rig.app().session.history().0.len()
    }

    /// What a step of the number `field` of the note tool `tool` changes it by.
    fn step_of(tool: &str, field: &str) -> f64 {
        let fields = pianotools::tool(tool).map_or(&[][..], |tool| tool.fields);
        match fields.iter().find(|(key, ..)| *key == field).map(|(.., input)| *input) {
            Some(pianotools::Input::Number(.., step)) => step,
            _ => panic!("{tool} has no number {field}"),
        }
    }

    /// Types `value` over what the dialog's field `field` holds.
    fn type_into(rig: &mut Rig, field: &str, value: f64) {
        rig.click(&format!("piano.dialog.{field}"));
        press(rig, "A", &["ctrl"]);
        rig.text(&value.to_string());
        // Tab leaves the field with its value; Enter would also be the dialog's OK.
        rig.key("Tab");
    }

    /// Picks `option` (`keep`, `on`, `off`) of the dialog's choice `field`.
    fn choose(rig: &mut Rig, field: &str, option: &str) {
        rig.click(&format!("piano.dialog.{field}"));
        rig.click(&format!("piano.dialog.{field}.{option}"));
    }

    /// Drags with the middle button from `from` to `to` in a few moves, `modifiers` held.
    fn middle_drag(rig: &mut Rig, from: Pos2, to: Pos2, modifiers: egui::Modifiers) {
        let button = |pressed, pos| egui::Event::PointerButton { pos, button: egui::PointerButton::Middle, pressed, modifiers };
        rig.h.event(egui::Event::PointerMoved(from));
        rig.h.event_modifiers(button(true, from), modifiers);
        rig.frames(2);
        for step in 1..=4 {
            rig.h.event_modifiers(egui::Event::PointerMoved(from + (to - from) * (step as f32 / 4.0)), modifiers);
            rig.frames(1);
        }
        rig.h.event_modifiers(button(false, to), modifiers);
        rig.frames(2);
    }

    #[test]
    fn a_ctrl_middle_drag_leaves_a_fitted_keyboard_range() {
        let mut rig = rig();
        rig.h.state_mut().session.view.piano.keyboard_range = Some((21, 108));
        rig.frames(3);
        let from = rig.app().piano.grid_bounds.expect("the piano roll has a note grid").center();
        let row = |rig: &Rig| rig.rect("piano.keys.key80").height();
        let fitted = row(&rig);
        middle_drag(&mut rig, from, from + egui::vec2(0.0, -40.0), egui::Modifiers::CTRL);
        assert!(rig.app().session.view.piano.keyboard_range.is_none());
        assert!(row(&rig) > fitted, "the rows on screen got taller");
    }

    #[test]
    fn a_middle_drag_pans_before_the_zoom_that_follows_it_in_one_frame() {
        let run = |one_frame: bool| {
            let mut rig = rig();
            let from = rig.app().piano.grid_bounds.expect("the piano roll has a note grid").center();
            middle_drag(&mut rig, from, from + egui::vec2(0.0, -100.0), egui::Modifiers::ALT);
            let button = |pressed, pos| egui::Event::PointerButton { pos, button: egui::PointerButton::Middle, pressed, modifiers: egui::Modifiers::NONE };
            rig.h.event_modifiers(egui::Event::PointerMoved(from), egui::Modifiers::NONE);
            rig.h.event_modifiers(button(true, from), egui::Modifiers::NONE);
            rig.frames(2);
            let (panned, zoomed) = (from - egui::vec2(60.0, 0.0), from - egui::vec2(60.0, 40.0));
            rig.h.input_mut().events.push(egui::Event::PointerMoved(panned));
            if !one_frame {
                rig.frames(1);
            }
            rig.h.input_mut().events.extend([egui::Event::ModifiersChanged(egui::Modifiers::ALT), egui::Event::PointerMoved(zoomed)]);
            rig.frames(1);
            rig.h.event_modifiers(button(false, zoomed), egui::Modifiers::NONE);
            rig.frames(2);
            (rig.app().piano.view.start, rig.app().piano.view.points_per_second)
        };
        assert_eq!(run(true), run(false));
    }

    #[test]
    fn middle_button_drag_pans_and_zooms() {
        let mut rig = rig();
        let grid = rig.app().piano.grid_bounds.expect("the piano roll has a note grid");
        let from = grid.center();
        let view = |rig: &Rig| (rig.app().piano.scroll(), rig.app().piano.top_key, rig.app().piano.px_per_tick());
        let key_h = |rig: &Rig| rig.app().session.view.piano.key_height;
        let (scroll, top_key, _) = view(&rig);
        // Dragging the view left and down brings later time and higher keys in sight.
        middle_drag(&mut rig, from, from + egui::vec2(-80.0, 40.0), egui::Modifiers::NONE);
        assert!(view(&rig).0 > scroll, "panned along the pattern");
        assert!(view(&rig).1 > top_key, "panned up the keys");
        // Up zooms in, down zooms out: Alt in time, Ctrl in the height of the keys.
        let zoom = view(&rig).2;
        middle_drag(&mut rig, from, from + egui::vec2(0.0, -40.0), egui::Modifiers::ALT);
        assert!(view(&rig).2 > zoom);
        let height = key_h(&rig);
        let top_key = view(&rig).1;
        middle_drag(&mut rig, from, from + egui::vec2(0.0, 40.0), egui::Modifiers::CTRL);
        let shorter = key_h(&rig);
        assert!(shorter < height);
        assert_eq!(view(&rig).1, top_key, "Ctrl alone zooms and does not pan");
        middle_drag(&mut rig, from, from + egui::vec2(0.0, -40.0), egui::Modifiers::COMMAND);
        assert!(key_h(&rig) > shorter);
        // A press on the ruler is not on the grid, so it pans nothing; one on the grid goes on past its edge.
        let ruler = rig.rect("piano.ruler").center();
        let (scroll, top_key, _) = view(&rig);
        middle_drag(&mut rig, ruler, ruler + egui::vec2(-80.0, 40.0), egui::Modifiers::NONE);
        assert_eq!((view(&rig).0, view(&rig).1), (scroll, top_key), "the ruler does not start a pan");
        let edge = pos2(grid.right() - 20.0, from.y);
        middle_drag(&mut rig, edge, edge + egui::vec2(120.0, 0.0), egui::Modifiers::NONE);
        assert!(view(&rig).0 < scroll, "the drag went on past the edge of the grid");
    }

    #[test]
    fn pressing_the_piano_scroll_bar_below_a_stem_pages_without_editing_its_level() {
        let mut rig = rig();
        rig.run("note.add", json!({"start":96,"key":60,"len":96}));
        rig.frames(3);
        let before = notes(&rig);
        let start = rig.app().piano.scroll();
        let rail = rig.rect("piano.timeline.scrollBar");
        let lane = rig.rect("piano.lane");
        let corner = rig.rect("piano.lane.kind");
        assert!(lane.bottom() <= rail.top() && corner.bottom() <= rail.top(), "{lane:?} or {corner:?} covers {rail:?}");
        assert!(rail.top() - lane.bottom() < rail.height(), "the roll must fill the available height above the bar");
        // Use the pointer: activating the bar by key works even if a child covers it.
        let stem = rig.rect("piano.note0").left();
        rig.click_at(pos2(stem, rail.center().y), json!({}));
        assert!(rig.app().piano.scroll() > start);
        assert_eq!(notes(&rig), before);
    }

    #[test]
    fn clicked_bar_holds_against_playback_follow_until_the_next_run() {
        let mut rig = rig();
        let app = rig.h.state_mut();
        app.session.record.auto_scroll = true;
        app.session.song_mode = false;
        app.exec("transport.play", json!({}));
        let fifth = app.session.project.bar_ticks() * 4;
        app.piano.open_at = Some(fifth);
        for _ in 0..10 {
            rig.h.state_mut().session.with_renderer(|r| (0..4).for_each(|_| r.render(&mut [0.0; 1024])));
            rig.frames(1);
            assert_eq!(rig.app().piano.scroll(), fifth as f32);
        }
        // Played again, the view follows the playhead once more.
        rig.h.state_mut().exec("transport.stop", json!({}));
        rig.frames(1);
        rig.h.state_mut().exec("transport.play", json!({}));
        rig.frames(1);
        assert!(rig.app().piano.scroll() < fifth as f32);
    }

    #[test]
    fn song_playback_and_a_pattern_with_follow_off_keep_the_piano_view_and_focus() {
        for (mode, follow) in [("song", true), ("pattern", false)] {
            let mut rig = rig();
            let far = 12 * rig.app().session.project.bar_ticks();
            rig.run("note.add", json!({"start":far,"key":60,"len":96}));
            rig.run("transport.mode", json!({"mode":mode}));
            rig.run("options.autoScroll", json!({"on":follow}));
            rig.run("transport.play", json!({}));
            rig.send("ui.focus", json!({"id":"piano"}));
            rig.frames(3);
            let before = rig.app().piano.view;
            assert!(on_ruler(&rig, far).x > rig.rect("piano.ruler").right());
            rig.run("transport.seek", json!({"tick":far}));
            rig.frames(3);
            assert!(rig.app().transport.playing && rig.app().transport.tick >= f64::from(far));
            assert_eq!(rig.app().piano.view, before, "{mode}");
            assert_eq!(rig.focused().as_deref(), Some("piano"));
        }
    }

    #[test]
    fn the_stopped_piano_ruler_places_the_step_cursor_at_the_seek_position_and_still_fits_the_pattern() {
        let mut rig = rig();
        let beat = rig.app().session.project.beat_ticks();
        rig.run("note.add", json!({"start":beat * 32,"key":60,"len":96}));
        rig.run("transport.mode", json!({"mode":"pattern"}));
        rig.run("options.stepEdit", json!({"on":true}));
        rig.run("transport.seek", json!({"tick":beat}));
        rig.frames(3);
        let at = on_ruler(&rig, beat);
        assert!((rig.app().transport.tick - f64::from(beat)).abs() < 0.5);
        rig.click_at(at, json!({}));
        rig.frames(2);
        assert_eq!(rig.app().session.live.step, beat);
        assert!(rig.rect("piano.timeline.step").contains(at));
        assert!(!rig.app().transport.playing);
        let zoom = rig.app().piano.px_per_tick();
        rig.click("piano.view");
        rig.click("piano.view.fit");
        rig.frames(3);
        assert!(rig.app().piano.px_per_tick() < zoom);
        assert!(rig.rect("piano.timeline.step").contains(on_ruler(&rig, beat)));
    }

    #[test]
    fn piano_pattern_end_and_step_marks_cross_the_grid_at_their_ruler_positions() {
        let mut rig = rig();
        rig.frames(3);
        let session = &rig.app().session;
        let end = session.project.pattern_len(session.pattern);
        let step = end / 2;
        let flag = rig.rect("piano.timeline.end");
        assert!(flag.contains(on_ruler(&rig, end)));
        assert!(flag.contains(cell(&rig, end, 60)));
        assert!(!rig.has("piano.timeline.step"));

        rig.run("options.stepEdit", json!({"on":true}));
        rig.run("options.stepEdit", json!({"at":step}));
        rig.frames(3);
        let mark = rig.rect("piano.timeline.step");
        assert!(mark.contains(on_ruler(&rig, step)));
        assert!(mark.contains(cell(&rig, step, 60)));
        assert!(mark.right() < rig.rect("piano.timeline.end").left());
    }

    fn set_zoom(rig: &mut Rig, ppt: f32) {
        rig.h.state_mut().piano.view.points_per_second = f64::from(ppt) / at(1).seconds();
        rig.frames(3);
    }

    #[test]
    fn line_follows_the_zoom_and_a_new_grid_sets_the_length_of_new_notes() {
        let mut rig = rig();
        let draw = |rig: &mut Rig, ppt, tick, key| {
            set_zoom(rig, ppt);
            let mut at = cell(rig, tick, key);
            at.x += 1.0;
            rig.click_at(at, json!({}));
            notes(rig).last().map(|n| (n.start, n.len))
        };
        // The opening step grid retains the roll's initial two-step length.
        assert_eq!(draw(&mut rig, 1.0, 100, 60), Some((96, 48)));
        assert_eq!(draw(&mut rig, 2.0, 200, 62), Some((192, 12)));
        assert_eq!(draw(&mut rig, 0.25, 1000, 64), Some((960, 96)));
        rig.h.state_mut().session.view.snap = Snap::Bar;
        assert_eq!(draw(&mut rig, 0.25, 1600, 65), Some((1536, 384)));
        rig.h.state_mut().piano.note_len = 200;
        assert_eq!(draw(&mut rig, 0.25, 2000, 67), Some((1920, 200)));
        // Snap off places freely and keeps the length.
        rig.h.state_mut().session.view.snap = Snap::None;
        assert_eq!(draw(&mut rig, 1.0, 50, 69), Some((51, 200)));
    }

    #[test]
    fn picking_a_grid_as_wide_as_the_last_still_sets_the_length_of_new_notes() {
        let mut rig = rig();
        let draw = |rig: &mut Rig, snap, tick, key| {
            rig.h.state_mut().session.view.snap = snap;
            rig.frames(2);
            rig.click_at(cell(rig, tick, key), json!({}));
            notes(rig).last().map(|n| (n.start, n.len))
        };
        // Line, Step and a quarter beat all have the same width at this zoom.
        assert_eq!(draw(&mut rig, Snap::Step, 100, 60), Some((96, 24)));
        rig.h.state_mut().piano.note_len = 200;
        assert_eq!(draw(&mut rig, Snap::Step, 300, 62), Some((288, 200)));
        assert_eq!(draw(&mut rig, Snap::QuarterBeat, 700, 64), Some((696, 24)));
    }

    #[test]
    fn zoomed_out_to_two_bar_cells_every_other_bar_line_is_a_guide() {
        let mut rig = rig();
        // Leave the end marker beyond the lines we measure.
        rig.run("note.add", json!({"start":1920,"key":60,"len":96}));
        let lines = |rig: &mut Rig, ppt, positions: [u32; 4]| {
            set_zoom(rig, ppt);
            let app = rig.app();
            let divisions = MusicGrid::piano(&app.session.project, roll_snap(app), ppt);
            let range = TimeRange::from_bounds(at(0), at(1537));
            let mut levels: Vec<_> =
                divisions.lines(range, app.piano.view.points_per_second, 7.0, f32::INFINITY).into_iter().map(|line| (ticks(line.at), line.level)).collect();
            levels.sort_unstable();
            // Rules snap to physical pixels. Find the lines within a pixel of the notes' axis.
            let grid = app.piano.grid_bounds.unwrap();
            let painted = crate::painted_grid(rig.h.output(), grid.shrink(1.0));
            let colors = positions.map(|tick| {
                let x = cell(rig, tick, 60).x;
                painted.iter().find(|(at, _)| (at - x).abs() <= 1.0).unwrap_or_else(|| panic!("missing line at {tick}")).1
            });
            // The first bar shares an edge with the gutter. It must have the same ink as bar three.
            let left = cell(rig, 0, 60).x;
            assert!(painted.iter().any(|(x, color)| (x - left).abs() <= 1.0 && *color == colors[1]), "missing bar at the gutter at {ppt}");
            (levels, colors.map(|c| c.a()))
        };
        let bars = [384, 768, 1152, 1536];
        let (single, [a, b, c, d]) = lines(&mut rig, 0.06, bars);
        assert_eq!(single, [(0, 0), (384, 0), (768, 0), (1152, 0), (1536, 0)]);
        assert!(a > 0 && a == b && b == c && c == d);
        let (double, [a, b, c, d]) = lines(&mut rig, 0.05, bars);
        assert_eq!(double, [(0, 0), (384, 1), (768, 0), (1152, 1), (1536, 0)]);
        assert!(a > 0 && a == c && b == d && a < b);
        let (_, [step, bar, beat, next_step]) = lines(&mut rig, 1.0, [24, 768, 96, 120]);
        assert!(beat > 0 && beat < step && step == next_step && step < bar);
    }

    #[test]
    fn fine_snap_subdivisions_work_through_the_piano_picker() {
        let mut rig = rig();
        rig.set_size(egui::vec2(1600.0, 900.0));
        rig.frames(2);
        rig.click("piano.snap");
        rig.click("piano.snap.10");
        assert_eq!(rig.app().session.view.piano.snap, Some(Snap::HalfStep));
        rig.click_at(cell(&rig, 400, 60), json!({}));
        assert_eq!(notes(&rig).last().map(|n| n.start), Some(396));

        rig.click("piano.snap");
        rig.click("piano.snap.13");
        assert_eq!(rig.app().session.view.piano.snap, Some(Snap::ThirdBeat));
        rig.click_at(cell(&rig, 804, 64), json!({}));
        assert_eq!(notes(&rig).last().map(|n| n.start), Some(800));

        // A third of an eighth note is 16 ticks. With a quarter-note beat this would land at 1152.
        rig.run("pattern.timeSignature", json!({"name": "6/8"}));
        rig.click_at(cell(&rig, 1172, 67), json!({}));
        assert_eq!(notes(&rig).last().map(|n| n.start), Some(1168));
    }

    #[test]
    fn fitting_a_keyboard_keeps_the_end_keys_aligned_with_their_notes() {
        use egui::accesskit::{Role, Toggled};
        use egui::{Key, Modifiers, vec2};
        use egui_kittest::kittest::{NodeT, Queryable};

        let mut rig = rig();
        for (start, key) in [(0, 82), (96, 108), (192, 21)] {
            rig.run("note.add", json!({"start": start, "key": key, "len": 48}));
        }
        rig.frames(3);
        rig.h.state_mut().piano.selected = vec![0];
        let original = placed(&rig);
        let before = (rig.app().piano.top_key, rig.app().session.view.piano.key_height);
        let open = |rig: &mut Rig| {
            rig.click("piano.view");
            rig.click("piano.view.keyboard");
            let rows = rig.h.query_all_by_role(Role::MenuItemRadio);
            assert_eq!(rows.filter(|n| n.accesskit_node().toggled() == Some(Toggled::True)).count(), 1);
        };
        open(&mut rig);
        assert_eq!(rig.h.get_by_label("Free scrolling").accesskit_node().toggled(), Some(Toggled::True));
        let label = format!("61 keys ({}–{})", key_name(36), key_name(96));
        rig.h.get_by_role_and_label(Role::MenuItemRadio, &label).focus();
        rig.frames(3);
        rig.h.key_press_modifiers(Modifiers::NONE, Key::Enter);
        rig.frames(4);
        assert_eq!(rig.app().session.inspect()["view"]["piano"]["keyboard_range"], json!([36, 96]));
        open(&mut rig);
        assert_eq!(rig.h.get_by_label(&label).accesskit_node().toggled(), Some(Toggled::True));
        rig.click("piano.view.keyboard.88");
        rig.set_size(vec2(1024.0, 600.0));
        rig.frames(3);
        let grid = rig.app().piano.grid_bounds.expect("the piano roll has a note grid");
        let half_row = grid.height() / 88.0 / 2.0;
        for (id, pitch, y) in [("piano.note1", 108, grid.top() + half_row), ("piano.note2", 21, grid.bottom() - half_row)] {
            assert!(rig.rect(id).y_range().contains(y));
            let at = pos2(rig.rect("piano.keys").center().x, y);
            hold_through(&mut rig, &[at]);
            rig.frames(1);
            assert_eq!(rig.app().piano.previewing.map(|(_, key)| key), Some(pitch));
            rig.h.event(button(at, false));
            rig.frames(2);
        }
        open(&mut rig);
        rig.click("piano.view.keyboard.free");
        assert!(rig.app().session.inspect()["view"]["piano"]["keyboard_range"].is_null());
        assert!(rig.rect("piano.note0").contains(cell(&rig, 24, 82)));
        assert_eq!((rig.app().piano.top_key, rig.app().session.view.piano.key_height), before);
        assert_eq!(placed(&rig), original);
        assert_eq!(rig.app().piano.selected, [0]);

        // A box dragged into the lane must not pick up the next, hidden key.
        rig.run("note.add", json!({"start": 192, "key": 20, "len": 48}));
        open(&mut rig);
        rig.click("piano.view.keyboard.88");
        let last = rig.rect("piano.note2");
        let (from, to) = (last.left_top() - vec2(6.0, 5.0), last.right_bottom() + vec2(6.0, 14.0));
        rig.send("ui.drag", json!({"from": [from.x, from.y], "to": [to.x, to.y], "ctrl": true}));
        assert_eq!(rig.app().piano.selected, [2]);
        press(&mut rig, "Delete", &[]);
        assert_eq!(placed(&rig), [(0, 48, 82), (96, 48, 108), (192, 48, 20)]);

        // D major: the B below the lowest C is hidden, so snap up to C sharp.
        open(&mut rig);
        rig.click("piano.view.keyboard.25");
        rig.run("piano.scale", json!({"root": 2, "scale": "major", "draw": true}));
        let grid = rig.app().piano.grid_bounds.expect("the piano roll has a note grid");
        rig.click_at(pos2(grid.left() + 300.0, grid.bottom() - grid.height() / 50.0), json!({}));
        assert_eq!(placed(&rig).last().map(|n| n.2), Some(49));
    }

    #[test]
    fn the_stamp_draws_a_chord_as_one_step_and_drawn_notes_snap_to_the_scale() {
        let mut rig = rig();
        rig.click("piano.stamp");
        rig.click("piano.stamp.8");
        let (chord, intervals) = CHORDS[7];
        assert_eq!(rig.app().session.view.piano.stamp, chord);
        let before = steps(&rig);
        rig.click_at(cell(&rig, 100, 72), json!({}));
        let laid = notes(&rig);
        assert_eq!(laid.len(), intervals.len() + 1, "the whole chord at once");
        assert!(laid.iter().all(|n| n.start == laid[0].start && n.len == laid[0].len), "the chord's notes share a start and a length");
        assert!(laid[0].start <= 100, "the chord starts on the grid at or before the click");
        let keys: Vec<u8> = laid.iter().map(|n| n.key).collect();
        let wanted: Vec<u8> = [0].iter().chain(intervals).map(|i| 72 + i).collect();
        assert_eq!(keys, wanted, "the clicked key and the chord's intervals above it");
        assert_eq!(steps(&rig), before + 1, "one undo step");
        assert_eq!(rig.app().piano.selected, (0..laid.len()).collect::<Vec<_>>(), "and the chord stays selected");

        // The run goes up the highlighted scale; with Snap on, from the nearest key of it.
        rig.click("piano.stamp");
        rig.click(&format!("piano.stamp.{}", CHORDS.len() + 1));
        rig.click("piano.scale.kind");
        rig.click("piano.scale.kind.1");
        rig.click("piano.scale.snap");
        let piano = &rig.app().session.view.piano;
        assert!(piano.snap_to_scale && piano.scale == SCALES[0].0);
        let major = SCALES[0].1;
        let first = laid.len();
        rig.click_at(cell(&rig, 400, 73), json!({}));
        let run: Vec<u8> = notes(&rig)[first..].iter().map(|n| n.key).collect();
        assert!(run.len() > 1, "a run of notes");
        assert_eq!(run[0], nearest_in_scale(73, 0, major), "the run starts on the scale key nearest the click");
        assert!(run.windows(2).all(|pair| pair[0] < pair[1]), "the run climbs: {run:?}");
        assert!(run.iter().all(|key| in_scale(*key, 0, major)), "every key of the run is in C major: {run:?}");

        rig.click("piano.stamp");
        rig.click("piano.stamp.0");
        rig.click_at(cell(&rig, 800, 78), json!({}));
        assert_eq!(notes(&rig).last().map(|n| n.key), Some(77), "F# is not in C major: the note lands on F");
    }

    #[test]
    fn a_draw_drag_carries_a_new_note_or_the_whole_stamp_until_release() {
        for stamp in [false, true] {
            let mut rig = rig();
            if stamp {
                rig.click("piano.stamp");
                rig.click("piano.stamp.1");
            }
            let from = cell(&rig, 100, 72);
            let to = cell(&rig, 292, 76);
            rig.drag(from, to);
            let moved = notes(&rig);
            assert_eq!(moved.len() > 1, stamp);
            assert_eq!((moved[0].start, moved[0].key), (288, 76));
            assert!(rig.app().piano.previewing.is_none());
            rig.run("edit.undo", json!({}));
            let placed = notes(&rig);
            assert_eq!(placed.len(), moved.len());
            for (before, after) in placed.iter().zip(&moved) {
                assert_eq!((before.start, after.start, after.key), (96, 288, before.key + 4));
            }
            rig.run("edit.undo", json!({}));
            assert!(notes(&rig).is_empty());
        }
    }

    #[test]
    fn moving_a_selection_snaps_the_grabbed_pitch_and_preserves_the_intervals() {
        let mut rig = rig();
        for key in [72, 76] {
            rig.run("note.add", json!({"start":96,"len":96,"key":key}));
        }
        rig.run("piano.scale", json!({"scale":"major","root":0,"draw":true}));
        rig.h.state_mut().piano.selected = vec![0, 1];
        rig.frames(1);
        let before = notes(&rig);
        let from = rig.rect("piano.note1").center();
        // E to F sharp snaps to F in C major. The other note follows by
        // the same semitone even though taking it as the anchor would snap to D.
        rig.drag(from, pos2(from.x, cell(&rig, 144, 78).y));
        assert_eq!(notes(&rig).iter().map(|n| n.key).collect::<Vec<_>>(), [73, 77]);
        rig.run("edit.undo", json!({}));
        assert_eq!(notes(&rig), before);
        rig.run("piano.scale", json!({"draw":false}));
        rig.drag(from, pos2(from.x, cell(&rig, 144, 78).y));
        assert_eq!(notes(&rig)[1].key, 78);
    }

    #[test]
    fn a_lane_shift_click_edits_the_selected_chord_member_or_the_closest_handle() {
        let mut rig = rig();
        for (key, vel) in [(72, 0.2), (76, 0.9)] {
            rig.run("note.add", json!({"start":96,"key":key,"len":96,"vel":vel}));
        }
        let before = notes(&rig);
        let lane = rig.rect("piano.lane");
        let at = pos2(rig.rect("piano.note0").left() + 1.0, lane.top() + lane.height() * 0.25);
        for (selected, edited) in [(vec![], 1), (vec![0], 0)] {
            rig.h.state_mut().piano.selected = selected;
            rig.frames(1);
            rig.click_at(at, json!({"shift":true}));
            let after = notes(&rig);
            assert!((after[edited].vel - 0.75).abs() < 0.01, "{after:?}");
            assert_eq!(after[1 - edited], before[1 - edited]);
            rig.run("edit.undo", json!({}));
            assert_eq!(notes(&rig), before);
        }
    }

    #[test]
    fn the_delete_tool_click_takes_only_the_note_it_hits() {
        let mut rig = rig();
        for start in [0, 192] {
            rig.run("note.add", json!({"start":start,"key":72,"len":96}));
        }
        rig.click("piano.tool.delete");
        rig.h.state_mut().piano.selected = vec![0, 1];
        rig.frames(1);
        let before = notes(&rig);
        rig.click("piano.note0");
        assert_eq!(notes(&rig), before[1..]);
        rig.run("edit.undo", json!({}));
        assert_eq!(notes(&rig), before);
    }

    #[test]
    fn a_note_opens_its_properties_and_the_tools_keep_to_the_time_selection() {
        let mut rig = rig();
        for start in [0, 96, 192, 288] {
            rig.run("note.add", json!({"start": start, "key": 72, "len": 48}));
        }
        // Alt+click: the note's own values, to set.
        let own = notes(&rig)[1].clone();
        rig.click_at(rig.rect("piano.note1").center(), json!({"alt": true}));
        let dialog = rig.app().session.view.piano.dialog.clone().expect("the properties are open");
        assert_eq!((dialog.tool.as_str(), &dialog.params["start"], &dialog.params["muted"]), (PROPS, &json!(own.start), &json!(false)));
        let before = steps(&rig);
        type_into(&mut rig, "velocity", f64::from(own.vel) - step_of(PROPS, "velocity"));
        type_into(&mut rig, "len", f64::from(own.len) + step_of(PROPS, "len"));
        choose(&mut rig, "slide", "on");
        choose(&mut rig, "porta", "on");
        rig.click("piano.dialog.go");
        let changed = notes(&rig)[1].clone();
        assert!(changed.vel < own.vel && changed.len > own.len && changed.slide && changed.porta, "velocity lower, length longer, slide and portamento on");
        assert_eq!((rig.app().session.view.piano.dialog.is_none(), steps(&rig)), (true, before + 1), "as one undo step");

        // With a stretch of time selected on the ruler (and no notes), the tools and Select all
        // keep to it.
        rig.h.state_mut().piano.selected.clear();
        rig.drag(on_ruler(&rig, 80), on_ruler(&rig, 230));
        let range = rig.app().session.view.piano.range.expect("the drag selects time");
        let inside = in_range(&notes(&rig), range);
        assert_eq!(inside, [1, 2], "the time selection holds the notes at 96 and 192");
        assert_eq!(rig.app().note_targets(), Some(inside.clone()));
        // The Select tool's click on empty grid puts the focus in the roll without drawing.
        rig.click("piano.tool.select");
        rig.click_at(cell(&rig, 600, 80), json!({}));
        let starts: Vec<u32> = notes(&rig).iter().map(|n| n.start).collect();
        press(&mut rig, "ArrowRight", &["shift"]);
        let moved: Vec<u32> = notes(&rig).iter().map(|n| n.start).collect();
        assert!(moved[1] > starts[1] && moved[1] - starts[1] == moved[2] - starts[2], "the notes in the time selection move a grid step later");
        assert_eq!((moved[0], moved[3]), (starts[0], starts[3]), "the notes outside it stay");
        press(&mut rig, "A", &["ctrl"]);
        assert_eq!(rig.app().piano.selected, in_range(&notes(&rig), range), "Select all keeps to the selected time");

        // Several notes: amounts to change them by, from the menu.
        rig.h.state_mut().piano.selected = vec![0, 3];
        rig.click("piano.tools");
        rig.click("piano.menu.props");
        let opened = rig.app().session.view.piano.dialog.as_ref().map(|d| (d.tool.clone(), d.params["relative"].clone()));
        assert_eq!(opened, Some((PROPS_MANY.to_string(), json!(true))));
        let before = notes(&rig);
        type_into(&mut rig, "start", step_of(PROPS_MANY, "start"));
        choose(&mut rig, "muted", "on");
        press(&mut rig, "Enter", &[]);
        let after = notes(&rig);
        for i in [0, 3] {
            assert!(after[i].start > before[i].start && after[i].muted, "selected note {i} later and muted");
        }
        for i in [1, 2] {
            assert_eq!((after[i].start, after[i].muted), (before[i].start, before[i].muted), "note {i} unselected, unchanged");
        }
        // The quick tools and a tool's dialog, by key with the focus in the roll (a click on a
        // selected note keeps the selection) and from the menu.
        rig.click_at(rig.rect("piano.note0").center(), json!({}));
        let count = notes(&rig).len();
        press(&mut rig, "U", &["ctrl"]);
        assert_eq!(notes(&rig).len(), count + 2, "the two selected notes are chopped in two");
        press(&mut rig, "R", &["alt"]);
        assert_eq!(rig.app().session.view.piano.dialog.as_ref().map(|d| d.tool.as_str()), Some("randomize"));
        press(&mut rig, "Escape", &[]);
        rig.h.state_mut().piano.selected.clear();
        rig.h.state_mut().session.view.piano.range = None;
        let count = notes(&rig).len();
        rig.click("piano.tools");
        rig.click("piano.menu.dialog.thin");
        rig.click("piano.dialog.go");
        assert!(notes(&rig).len() < count && rig.app().session.view.piano.dialog.is_none(), "thinning took notes out");

        // The selection names notes by their place. When the notes change behind the roll (here
        // one goes and another comes, which leaves as many as before) it lets go of them.
        rig.h.state_mut().piano.selected = vec![0, 1];
        rig.frames(1);
        assert_eq!(rig.app().piano.selected, [0, 1]);
        let count = notes(&rig).len();
        rig.run("note.remove", json!({"index": 0}));
        rig.run("note.add", json!({"start": 960, "key": 84}));
        assert!(notes(&rig).len() == count && rig.app().piano.selected.is_empty());
    }

    /// Guards the draw mode's note kinds: with Porta (or Slide) on, the notes drawn and every note
    /// of a painted run are of that kind; off, plain again; the two switches take over from each
    /// other; and the note tools flip the selection's portamento as an undo step of its own.
    #[test]
    fn the_slide_and_porta_switches_draw_their_notes_and_the_tools_menu_flips_them() {
        let mut rig = rig();
        let kinds = |rig: &Rig| notes(rig).iter().map(|n| (n.slide, n.porta)).collect::<Vec<_>>();
        let porta = |rig: &Rig| kinds(rig).iter().map(|k| k.1).collect::<Vec<_>>();
        rig.click("piano.porta");
        assert!(rig.app().session.view.piano.porta);
        rig.click_at(cell(&rig, 100, 60), json!({}));
        // Painted notes too, every one of the run.
        rig.click("piano.tool.paint");
        rig.drag(cell(&rig, 200, 62), cell(&rig, 500, 62));
        let painted = porta(&rig);
        assert!(painted.len() > 2 && painted.iter().all(|on| *on), "{painted:?}");
        rig.click("piano.tool.draw");
        rig.click("piano.porta");
        rig.click_at(cell(&rig, 700, 64), json!({}));
        assert_eq!(porta(&rig).last(), Some(&false), "switched off, plain notes again");
        // The note tools flip the selection.
        rig.h.state_mut().piano.selected = vec![0];
        rig.click("piano.tools");
        rig.click("piano.menu.porta");
        assert_eq!(porta(&rig).first(), Some(&false));
        assert_eq!(rig.app().session.history().0.last(), Some(&"Portamento notes"));
        // Slide, next to Porta, draws slide notes; the two take over from each other.
        rig.h.state_mut().piano.selected.clear();
        rig.click("piano.porta");
        rig.click("piano.slide");
        let set = &rig.app().session.view.piano;
        assert!(set.slide && !set.porta, "one kind of note at a time");
        rig.click_at(cell(&rig, 900, 66), json!({}));
        assert_eq!(kinds(&rig).last(), Some(&(true, false)));
        rig.click("piano.porta");
        let set = &rig.app().session.view.piano;
        assert!(!set.slide && set.porta);
    }

    #[test]
    fn a_shift_arrow_moves_the_keyboard_cursor_while_it_shows_and_the_selection_otherwise() {
        let mut rig = rig();
        for start in [0, 96] {
            rig.run("note.add", json!({"start": start, "key": 60, "len": 48}));
        }
        rig.h.state_mut().piano.selected = vec![0, 1];
        // Tab brings the keyboard to the roll: its cursor shows, and Shift and an arrow are the
        // cursor's, which selects from where it stood.
        for _ in 0..40 {
            if rig.focused().as_deref() == Some("piano") {
                break;
            }
            rig.key("Tab");
        }
        assert_eq!(rig.focused().as_deref(), Some("piano"), "Tab reaches the roll");
        let (starts, cursor) = (notes(&rig).iter().map(|n| n.start).collect::<Vec<_>>(), rig.app().piano.cursor);
        press(&mut rig, "ArrowRight", &["shift"]);
        assert_eq!(notes(&rig).iter().map(|n| n.start).collect::<Vec<_>>(), starts, "no note moved");
        assert!(rig.app().piano.cursor.0 > cursor.0, "the cursor went a step later");
        assert_eq!(rig.app().piano.selected, [0], "and selects the note it swept over");
    }

    /// Guards how a resize lands: once, on release, as one `note.edit` on every note it took hold
    /// of (the whole selection, each by as much), one undo step, and never shorter than a grid cell.
    #[test]
    fn a_resize_lands_once_on_the_whole_selection_and_stops_at_a_grid_cell() {
        let mut rig = rig();
        for (start, key) in [(0, 60), (192, 64)] {
            rig.run("note.add", json!({"start": start, "key": key, "len": 96}));
        }
        rig.h.state_mut().piano.selected = vec![0, 1];
        rig.frames(1);
        // The first note's right edge, dragged out to the second note's start.
        let edge = |rig: &Rig| {
            let note = rig.rect("piano.note0");
            pos2(note.right() - 1.0, note.center().y)
        };
        let before = steps(&rig);
        rig.drag(edge(&rig), cell(&rig, 192, 60));
        let lens: Vec<u32> = notes(&rig).iter().map(|n| n.len).collect();
        assert!(lens[0] > 96 && lens[0] == lens[1], "both selected notes grew, by as much: {lens:?}");
        assert_eq!(steps(&rig), before + 1, "as one undo step");
        // Alone, and dragged back onto its start, the grabbed note keeps a grid cell.
        rig.h.state_mut().piano.selected.clear();
        rig.frames(1);
        rig.drag(edge(&rig), cell(&rig, 0, 60));
        let cell_len = snap_step(rig.app(), rig.app().session.project.bar_ticks()).max(1);
        assert_eq!(notes(&rig).iter().map(|n| n.len).collect::<Vec<_>>(), [cell_len, lens[1]], "the other note is left alone");
    }

    /// Guards the pointer over a note's right edge: the left-right arrow where a press resizes
    /// (Draw, Paint and Select, not with Ctrl), held through the resize, and not over the body.
    #[test]
    fn a_notes_right_edge_shows_the_resize_arrow() {
        let mut rig = rig();
        rig.run("note.add", json!({"start": 0, "key": 60, "len": 96}));
        rig.frames(1);
        let note = rig.rect("piano.note0");
        let (edge, body) = (pos2(note.right() - 1.0, note.center().y), note.center());
        let icon = |rig: &mut Rig, at: Pos2| {
            rig.h.event(egui::Event::PointerMoved(at));
            rig.frames(2);
            rig.h.output().platform_output.cursor_icon
        };
        let resize = egui::CursorIcon::ResizeHorizontal;
        for tool in [Tool::Draw, Tool::Paint, Tool::Select] {
            rig.h.state_mut().session.view.piano.tool = tool;
            assert_eq!(icon(&mut rig, edge), resize, "{tool:?} resizes from the edge");
            assert_ne!(icon(&mut rig, body), resize, "{tool:?} moves from the body");
        }
        rig.h.state_mut().session.view.piano.tool = Tool::Delete;
        assert_ne!(icon(&mut rig, edge), resize, "Delete resizes nothing");
        rig.h.state_mut().session.view.piano.tool = Tool::Draw;
        rig.h.event(egui::Event::ModifiersChanged(egui::Modifiers::COMMAND));
        assert_ne!(icon(&mut rig, edge), resize, "Ctrl selects from the edge");
        rig.h.event(egui::Event::ModifiersChanged(egui::Modifiers::NONE));
        // Held, the arrow stays while the pointer drags past the note's end.
        let past = cell(&rig, 192, 60);
        hold_through(&mut rig, &[edge, past]);
        assert_eq!(rig.h.output().platform_output.cursor_icon, resize, "the arrow stays through the resize");
        rig.h.event(button(past, false));
        rig.frames(2);
    }

    /// The selected channel's notes as (start, length, key), in stored order.
    fn placed(rig: &Rig) -> Vec<(u32, u32, u8)> {
        notes(rig).iter().map(|n| (n.start, n.len, n.key)).collect()
    }

    fn button(pos: Pos2, pressed: bool) -> egui::Event {
        egui::Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed, modifiers: egui::Modifiers::NONE }
    }

    /// A press at the first of `path`, then a move through the rest of it, a frame each, the button still down.
    fn hold_through(rig: &mut Rig, path: &[Pos2]) {
        for (n, at) in path.iter().enumerate() {
            rig.h.event(egui::Event::PointerMoved(*at));
            if n == 0 {
                rig.h.event(button(*at, true));
            }
            rig.frames(1);
        }
    }

    /// A note one beat long on the step grid. At this zoom a step is just 1.2 points
    /// wide, while Line would use a two-bar cell.
    fn zoomed_out_note(rig: &mut Rig) {
        rig.run("note.add", json!({"start": 0, "key": 60, "len": 96}));
        rig.h.state_mut().session.view.snap = Snap::Step;
        set_zoom(rig, 0.05);
    }

    #[test]
    fn zoomed_out_a_resize_by_one_grid_cell_still_lands() {
        let mut rig = rig();
        zoomed_out_note(&mut rig);
        // Far out and back to one step past the end.
        let path = [70, 1200, 120].map(|tick| cell(&rig, tick, 60));
        hold_through(&mut rig, &path);
        rig.h.event(button(path[2], false));
        rig.frames(3);
        let len = notes(&rig)[0].len;
        assert!(len > 96 && len <= 120, "one cell longer, not dropped: {len}");
        // A move smaller than the drag threshold, with the last move and release
        // first in separate frames and then in a single frame.
        for (len, together) in [(len, false), (len + 24, true)] {
            let from = cell(&rig, len - 26, 60);
            let to = cell(&rig, len + 24, 60);
            for event in [egui::Event::PointerMoved(from), button(from, true)] {
                rig.h.event(event);
                rig.frames(1);
            }
            if together {
                rig.h.input_mut().events.extend([egui::Event::PointerMoved(to), button(to, false)]);
            } else {
                rig.h.event(egui::Event::PointerMoved(to));
                rig.frames(1);
                rig.h.event(button(to, false));
            }
            rig.frames(3);
            assert_eq!(placed(&rig), [(0, len + 24, 60)], "one cell longer without drawing on release, together: {together}");
        }
    }

    #[test]
    fn escape_lets_go_of_a_short_resize_and_its_release_draws_nothing() {
        let mut rig = rig();
        zoomed_out_note(&mut rig);
        let (from, to) = (cell(&rig, 70, 60), cell(&rig, 120, 60));
        for event in [egui::Event::PointerMoved(from), button(from, true), egui::Event::PointerMoved(to)] {
            rig.h.event(event);
            rig.frames(1);
        }
        assert!(matches!(rig.app().piano.drag, Some(Drag::Resize)));
        rig.h.key_press(egui::Key::Escape);
        rig.frames(2);
        rig.h.event(button(to, false));
        rig.frames(3);
        assert_eq!(placed(&rig), [(0, 96, 60)], "no change, and no note drawn on release");
    }

    /// Guards the chord slice as the app runs it: what the roll reports is one `note.slice` of every note the cut
    /// crosses, one undo step; a click still cuts the one note it lands on.
    #[test]
    fn a_slice_dragged_across_a_chord_cuts_every_note_of_the_pitches_it_spans_in_one_step() {
        let mut rig = rig();
        // A chord, a note in its range that ends on the cut, and one above it.
        let chord = [(0, 192, 60), (0, 192, 64), (0, 192, 67), (0, 96, 62), (0, 192, 72)];
        for (start, len, key) in chord {
            rig.run("note.add", json!({"start": start, "key": key, "len": len}));
        }
        rig.click("piano.tool.slice");
        // Down from above the chord to below it, let go halfway along it (on the grid line nearest).
        rig.drag(cell(&rig, 100, 68), cell(&rig, 97, 59));
        let cut = [(0, 96, 60), (0, 96, 64), (0, 96, 67), (0, 96, 62), (0, 192, 72), (96, 96, 60), (96, 96, 64), (96, 96, 67)];
        assert_eq!(placed(&rig), cut);
        assert_eq!(rig.app().session.history().0.last(), Some(&"Slice notes"));
        rig.run("edit.undo", json!({}));
        assert_eq!(placed(&rig), chord, "one undo puts the chord back");
        // A click still cuts the one note it lands on.
        rig.click_at(cell(&rig, 48, 72), json!({}));
        assert_eq!(placed(&rig)[4..], [(0, 48, 72), (48, 144, 72)]);
    }

    /// Guards the rows a slice reaches: released in the level lane under the grid, it cuts the rows down to the
    /// lowest in sight, and a note on a row out of sight keeps its length.
    #[test]
    fn a_slice_released_in_the_lane_cuts_only_visible_pitch_rows() {
        let mut rig = rig();
        let gutter = rig.rect("piano.keys");
        let in_sight = |rig: &Rig, key: u8| {
            let id = format!("piano.keys.key{key}");
            rig.has(&id) && {
                let row = rig.rect(&id);
                row.top() < gutter.bottom() && row.bottom() > gutter.top()
            }
        };
        let low = (1..=125).find(|key| in_sight(&rig, *key)).expect("a row in sight");
        let (mid, high, hidden) = (low + 1, low + 2, low - 1);
        for key in [high, mid, low, hidden] {
            rig.run("note.add", json!({"start": 0, "key": key, "len": 192}));
        }
        rig.click("piano.tool.slice");
        let original = placed(&rig);
        let from = cell(&rig, 96, high + 1);
        let to = pos2(from.x, rig.rect("piano.lane").center().y);
        rig.drag(from, to);
        assert_eq!(placed(&rig), [(0, 96, high), (0, 96, mid), (0, 96, low), (0, 192, hidden), (96, 96, high), (96, 96, mid), (96, 96, low)]);
        rig.run("edit.undo", json!({}));
        assert_eq!(placed(&rig), original);
    }

    #[test]
    fn the_strips_on_off_keys_tell_a_screen_reader_their_state_both_ways() {
        use egui::accesskit::{Role, Toggled};
        use egui_kittest::kittest::{NodeT, Queryable};
        let mut rig = rig();
        let keys = [("Snap", "piano.scale.snap"), ("Ghosts", "piano.ghosts"), ("Lock", "piano.ghosts.lock"), ("Slide", "piano.slide")];
        // The Snap combo box selects grid spacing. The button toggles scale snap.
        let states = |rig: &Rig| keys.map(|(label, _)| rig.h.get_by_role_and_label(Role::Button, label).accesskit_node().toggled());
        let before = states(&rig);
        assert!(before.iter().all(Option::is_some), "{before:?}");
        for (_, id) in keys {
            rig.click(id);
        }
        let flipped = |state: Option<Toggled>| state.map(|on| if on == Toggled::True { Toggled::False } else { Toggled::True });
        assert_eq!(states(&rig), before.map(flipped));
    }

    #[test]
    fn the_scale_boxes_tell_the_root_and_scale_they_show() {
        use egui::accesskit::Role;
        use egui_kittest::kittest::Queryable;
        let mut rig = rig();
        let told = |rig: &Rig| ["Scale root", "Scale"].map(|name| rig.h.get_by_role_and_label(Role::ComboBox, name).value());
        assert_eq!(told(&rig), [Some("C".to_string()), Some("Scale: Off".to_string())]);
        for key in ["piano.scale.root", "piano.scale.kind"] {
            rig.click(key);
            rig.click(&format!("{key}.1"));
        }
        assert_eq!(told(&rig), [Some("C#".to_string()), Some("Major".to_string())]);
    }

    #[test]
    fn the_lowest_key_scrolls_into_sight_at_every_key_height() {
        for row in [*KEY_HEIGHTS.start(), 13.0, *KEY_HEIGHTS.end()] {
            let mut rig = rig();
            rig.run("note.add", json!({"start": 0, "key": 0, "len": 96}));
            rig.h.state_mut().session.view.piano.key_height = row;
            rig.h.state_mut().piano.top_key = 0.0;
            let grid = rig.app().piano.grid_bounds.unwrap();
            rig.h.event(egui::Event::PointerMoved(grid.center()));
            rig.frames(3);
            let note = rig.rect("piano.note0");
            let key = rig.rect("piano.keys.key0");
            assert!(key.height() >= row - 1.0 && (key.bottom() - grid.bottom()).abs() <= 0.5, "{key:?} in {grid:?}");
            assert!(note.height() >= row - 1.0 && grid.contains_rect(note), "key 0 at rows {row} high: {note:?} in {grid:?}");
            rig.click_at(pos2(grid.left() + 200.0, grid.bottom() - 2.0), json!({}));
            assert_eq!(notes(&rig).iter().map(|n| n.key).collect::<Vec<_>>(), [0, 0], "the bottom row is key 0 at rows {row} high");
        }
    }

    #[test]
    fn key_0_can_be_scrolled_into_sight_and_edited() {
        let mut rig = rig();
        rig.run("note.add", json!({"start": 0, "key": 0, "len": 96}));
        // Fit a half row above the full rows. It must not become a blank strip below key 0.
        let grid = rig.app().piano.grid_bounds.unwrap();
        let rows = (grid.height() / rig.app().session.view.piano.key_height).floor() + 0.5;
        rig.h.state_mut().session.view.piano.key_height = grid.height() / rows;
        rig.frames(2);
        let in_sight = |rig: &Rig| {
            let grid = rig.app().piano.grid_bounds.unwrap();
            let note = rig.rect("piano.note0");
            let row = rig.rect("piano.keys.key0");
            (row.bottom() - grid.bottom()).abs() <= 0.5
                && (row.height() - rig.app().session.view.piano.key_height).abs() <= 0.5
                && note.top() >= grid.top()
                && note.bottom() <= grid.bottom() + 0.5
                && note.height() > 0.0
                && note.y_range().contains(row.center().y)
        };
        // Wheel to the end, then write a second note just above the level lane.
        rig.send("ui.scroll", json!({"x":grid.center().x, "y":grid.center().y, "dy":-100_000.0}));
        assert!(in_sight(&rig), "the note on key 0 shows at the bottom");
        rig.click_at(pos2(grid.left() + 200.0, grid.bottom() - 2.0), json!({}));
        assert_eq!(notes(&rig).get(1).map(|n| n.key), Some(0), "the bottom row is key 0");
        rig.run("edit.undo", json!({}));
        assert_eq!(placed(&rig), [(0, 96, 0)]);

        // Selection fitting and cursor movement must each recover the row from above.
        rig.h.state_mut().piano.top_key = 84.0;
        rig.h.state_mut().piano.selected = vec![0];
        rig.frames(2);
        rig.click("piano.view");
        rig.click("piano.view.selection");
        assert!(in_sight(&rig), "zoom to selection shows key 0");

        rig.h.state_mut().piano.top_key = 84.0;
        rig.h.state_mut().piano.selected.clear();
        rig.send("ui.focus", json!({"id":"piano"}));
        rig.h.state_mut().piano.cursor = (Tick::ZERO, 1);
        rig.key("ArrowDown");
        assert_eq!(rig.app().piano.cursor.1, 0);
        assert!(in_sight(&rig), "the cursor on key 0 keeps it in sight");
    }

    /// Guards the indexes a slice cuts at: a Delete in the frame of the release takes a note out first, and the cut
    /// goes to the chord's notes at their places after it.
    #[test]
    fn a_slice_released_with_delete_cuts_the_surviving_chord_at_its_live_indexes() {
        let mut rig = rig();
        for key in [55, 60, 64, 67, 72] {
            rig.run("note.add", json!({"start": 0, "key": key, "len": 192}));
        }
        rig.click("piano.tool.slice");
        rig.h.state_mut().piano.selected = vec![0];
        let path = [cell(&rig, 96, 68), cell(&rig, 96, 59)];
        hold_through(&mut rig, &path);
        let delete = egui::Event::Key { key: egui::Key::Delete, physical_key: None, pressed: true, repeat: false, modifiers: egui::Modifiers::NONE };
        rig.h.event(delete);
        rig.h.event(button(path[1], false));
        rig.frames(2);
        assert_eq!(placed(&rig), [(0, 96, 60), (0, 96, 64), (0, 96, 67), (0, 192, 72), (96, 96, 60), (96, 96, 64), (96, 96, 67)]);
    }

    /// Guards the roll's own snap: it follows the toolbar's until a grid of its own is picked, and again once Main is.
    #[test]
    fn the_piano_roll_snaps_to_its_own_grid_or_follows_the_toolbar() {
        let mut rig = rig();
        rig.h.state_mut().session.view.snap = Snap::Bar;
        rig.frames(2);
        rig.click_at(cell(&rig, 411, 60), json!({}));
        assert_eq!(notes(&rig).last().map(|n| n.start), Some(384), "following the toolbar: on the bar");
        // Its own grid: a step after the bar line, while the toolbar stays on bars.
        rig.click("piano.snap");
        rig.click("piano.snap.2");
        assert_eq!((rig.app().session.view.piano.snap, rig.app().session.view.snap), (Some(Snap::Step), Snap::Bar));
        rig.click_at(cell(&rig, 411, 64), json!({}));
        assert_eq!(notes(&rig).last().map(|n| n.start), Some(408));
        // Back on Main, the toolbar's later changes reach it.
        rig.click("piano.snap");
        rig.click("piano.snap.0");
        rig.h.state_mut().session.view.snap = Snap::Beat;
        rig.frames(2);
        assert_eq!(rig.app().session.view.piano.snap, None);
        rig.click_at(cell(&rig, 900, 67), json!({}));
        assert_eq!(notes(&rig).last().map(|n| n.start), Some(864));
    }

    #[test]
    fn tiled_roll_keeps_both_ghost_switches_in_reach_without_scrolling_the_tools() {
        let mut rig = Rig::with(Session::default(), 1.0 / 60.0);
        rig.set_size(vec2(1600.0, 900.0));
        rig.run("view.pianoRoll", json!({"open": true}));
        let draw = rig.rect("piano.tool.draw");
        let menu = rig.rect("panel.pianoRoll.menu");
        let settings = |rig: &Rig| {
            let piano = &rig.app().session.view.piano;
            (piano.ghosts, piano.ghost_lock)
        };
        let (ghosts, locked) = settings(&rig);
        for (key, expected) in [("piano.ghosts.lock", (ghosts, !locked)), ("piano.ghosts", (!ghosts, !locked))] {
            let button = rig.rect(key);
            assert!(!button.intersects(menu), "{key} overlaps the panel menu");
            // Use screen coordinates. Addressing a hidden tool by its id can scroll it into view.
            rig.click_at(button.center(), json!({}));
            assert_eq!(settings(&rig), expected, "{key}");
            assert_eq!(rig.rect("piano.tool.draw"), draw);
        }
    }

    #[test]
    fn a_long_channel_in_the_active_tab_keeps_the_piano_picker_in_reach() {
        let mut rig = Rig::with(Session::default(), 1.0 / 60.0);
        rig.set_size(egui::vec2(1600.0, 900.0));
        rig.run("channel.set", json!({"channel": 0, "name": "A long channel name extending past the piano selector"}));
        rig.run("channel.select", json!({"channel": 0}));
        rig.run("view.pianoRoll", json!({"open": true}));

        let picker = rig.rect("piano.channel");
        assert!(picker.right() <= rig.rect("panel.pianoRoll.menu").left());
        // A long name must leave the final control on the same line reachable too.
        let snap = rig.app().session.view.piano.snap_to_scale;
        rig.click_at(rig.rect("piano.scale.snap").center(), json!({}));
        assert_ne!(rig.app().session.view.piano.snap_to_scale, snap);
        rig.click("piano.channel");
        rig.click("piano.channel.1");
        assert_eq!(rig.app().session.channel, 1);
    }

    #[test]
    fn score_export_is_hidden_without_a_file_picker() {
        let mut rig = rig();
        rig.h.state_mut().attach_files(Arc::new(craft::host::NoPickFiles::default()));
        rig.frames(1);
        rig.click("piano.tools");
        assert!(rig.has("piano.menu.quantize"));
        assert!(!rig.has("piano.menu.exportMidi"));
    }

    /// Guards what the score export writes: the displayed channel's notes of the displayed pattern, whatever is
    /// selected, with the rest before its first note, and nothing of the project changed.
    #[test]
    fn the_tools_menu_exports_the_displayed_score_with_its_leading_rest() {
        let mut rig = rig();
        let app = rig.h.state_mut();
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
        rig.files().queue(craft::host::Picked::Paths(vec![path.clone()]));
        rig.frames(2);
        rig.click("piano.channel");
        rig.click(&format!("piano.channel.{melody}"));
        rig.h.state_mut().piano.selected = vec![1];
        rig.click("piano.tools");
        rig.click("piano.menu.exportMidi");
        rig.frames(3);

        let path = path.with_extension("mid");
        let app = rig.h.state_mut();
        app.exec("pattern.add", json!({})).unwrap();
        app.exec("file.importMidi", json!({"path": path, "mode": "intoPattern", "channel": melody})).unwrap();
        let imported = &app.session.project.patterns[app.session.pattern].notes;
        let id = app.session.project.channels[melody].id;
        assert_eq!(imported.len(), 1);
        assert_eq!(imported[&id], source.notes[&id]);
        assert_eq!(app.session.project.patterns[pattern], source);
        std::fs::remove_file(path).unwrap();
    }

    /// Guards the score export's report: what it leaves out is named in the hint bar, and an export with nothing to
    /// write leaves the file there as it was.
    #[test]
    fn score_export_reports_omissions_and_preserves_the_file_when_no_notes_can_be_written() {
        let mut rig = rig();
        let path = std::env::temp_dir().join(format!("loopcraft-score-omissions-{}.mid", std::process::id()));
        let app = rig.h.state_mut();
        app.exec("note.add", json!({"start": 0, "key": 60})).unwrap();
        app.exec("note.add", json!({"start": 48, "key": 62})).unwrap();
        app.exec("note.mute", json!({"indexes": [1]})).unwrap();
        app.exec("note.add", json!({"start": 96, "key": 64, "slide": true})).unwrap();

        rig.files().queue(craft::host::Picked::Paths(vec![path.clone()]));
        rig.click("piano.tools");
        rig.click("piano.menu.exportMidi");
        rig.frames(3);
        let hint = &rig.app().status;
        assert!(hint.contains("muted notes (1)") && hint.contains("slide notes (1)"), "{hint}");
        assert_eq!(rig.h.state_mut().exec("file.midiInfo", json!({"path": path})).unwrap()["notes"], 1);
        let saved = std::fs::read(&path).unwrap();

        rig.h.state_mut().exec("note.mute", json!({"indexes": [0]})).unwrap();
        rig.files().queue(craft::host::Picked::Paths(vec![path.clone()]));
        rig.click("piano.tools");
        rig.click("piano.menu.exportMidi");
        rig.frames(3);
        let hint = &rig.app().status;
        assert!(hint.contains("No exportable notes") && hint.contains("muted notes (2)") && hint.contains("slide notes (1)"), "{hint}");
        assert_eq!(std::fs::read(&path).unwrap(), saved);
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn the_ruler_selection_fits_the_selected_notes_and_keeps_without_any() {
        let mut rig = rig();
        for (start, len, key) in [(24, 120, 60), (72, 24, 64), (300, 24, 62)] {
            rig.run("note.add", json!({"start": start, "len": len, "key": key}));
        }
        rig.h.state_mut().session.view.piano.range = Some((0, 12));
        rig.frames(2);
        let zoom = |rig: &Rig| (rig.app().piano.px_per_tick(), rig.app().piano.scroll());
        let before = zoom(&rig);
        rig.h.state_mut().piano.selected = vec![0, 1];
        rig.click("piano.tools");
        rig.click("piano.menu.timeOfNotes");
        assert_eq!(rig.app().session.view.piano.range, Some((24, 144)));
        assert_eq!((rig.app().piano.selected.clone(), zoom(&rig)), (vec![0, 1], before), "the same notes stay selected at the same zoom");
        // Ctrl+Enter does the same while the pointer is over the roll.
        let over = cell(&rig, 600, 70);
        rig.send("ui.move", json!({"x": over.x, "y": over.y}));
        rig.h.state_mut().piano.selected = vec![1, 2];
        press(&mut rig, "Enter", &["ctrl"]);
        assert_eq!(rig.app().session.view.piano.range, Some((72, 324)));
        // Rebound, the new keys fit and the old ones do not; the menu shows the binding.
        rig.h.state_mut().piano.selected = vec![0, 1];
        rig.run("options.shortcut", json!({"command": TIME_OF_NOTES, "shortcut": "Ctrl+Alt+K"}));
        press(&mut rig, "Enter", &["ctrl"]);
        assert_eq!(rig.app().session.view.piano.range, Some((72, 324)));
        press(&mut rig, "K", &["ctrl", "alt"]);
        assert_eq!(rig.app().session.view.piano.range, Some((24, 144)));
        rig.click("piano.tools");
        egui_kittest::kittest::Queryable::get_by_label(&*rig.h, "Time selection from the selected notes (Ctrl+Alt+K)");
        rig.key("Escape");
        rig.run("options.shortcut", json!({"command": TIME_OF_NOTES}));
        // Nothing selected: the time selection stays, and no undo step is made either way.
        let history = steps(&rig);
        rig.h.state_mut().piano.selected.clear();
        rig.h.state_mut().session.view.piano.range = Some((0, 12));
        rig.send("ui.move", json!({"x": over.x, "y": over.y}));
        press(&mut rig, "Enter", &["ctrl"]);
        assert_eq!(rig.app().session.view.piano.range, Some((0, 12)));
        assert_eq!((steps(&rig), zoom(&rig)), (history, before));
    }

    #[test]
    fn a_shared_shortcut_fits_the_ruler_over_the_roll_before_quantizing_the_focused_playlist() {
        let mut session = Session::default();
        session.view = View { browser: false, channel_rack: false, mixer: false, playlist: true, piano_roll: true, ..View::default() };
        session.view.floating.piano_roll = true;
        let mut rig = Rig::windows(session, 1.0 / 60.0, |app| app);
        rig.run("note.add", json!({"start": 24, "len": 120, "key": 72}));
        rig.run("playlist.addClip", json!({"track": 0, "start": 22}));
        rig.run("playlist.snap", json!({"snap": "step"}));
        rig.run("options.shortcut", json!({"command": crate::playlist::QUANTIZE, "shortcut": "Shift+Q"}));
        rig.run("options.shortcut", json!({"command": TIME_OF_NOTES, "shortcut": "Shift+Q"}));
        rig.send("ui.focus", json!({"id": "playlist.tracks"}));
        let over = rig.rect("piano").center();
        rig.send("ui.move", json!({"x": over.x, "y": over.y}));
        (rig.h.state_mut().piano.selected, rig.h.state_mut().playlist.selected) = (vec![0], vec![0]);
        let before = rig.app().session.project.clips[0].start;
        press(&mut rig, "Q", &["shift"]);
        assert_eq!(rig.app().session.view.piano.range, Some((24, 144)));
        assert_eq!(rig.app().session.project.clips[0].start, before);
        assert_eq!(rig.focused().as_deref(), Some("playlist.tracks"));

        // The focused playlist takes the same chord as soon as the pointer leaves the roll.
        rig.h.state_mut().session.view.piano.range = None;
        rig.send("ui.move", json!({"x": 1.0, "y": 1.0}));
        press(&mut rig, "Q", &["shift"]);
        assert_eq!(rig.app().session.view.piano.range, None);
        assert_ne!(rig.app().session.project.clips[0].start, before);
        rig.run("options.shortcut", json!({"command": crate::playlist::QUANTIZE}));
        rig.run("options.shortcut", json!({"command": TIME_OF_NOTES}));
    }
}

#[cfg(test)]
mod gesture_tests;
