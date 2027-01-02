//! The playlist: the pattern picker, the song's tracks with their headers and clip lanes, the bar
//! ruler, the marker and tempo lanes and the overview, on one time axis. The tool strip in the
//! panel's header ([`tools`]) picks what the pointer does in the lanes; the panel's own keys (the
//! clipboard, duplicate, crossfade, split, the cell cursor's moves) work while the focus is in it.
//!
//! Ctrl+drag on the ruler sets the loop region and Shift+drag selects time (a click with either
//! clears it); a right-click on the selected time opens its menu, anywhere else on the ruler it
//! adds a marker. An audio clip stretches with STR or Shift on either edge and slides what it plays under it
//! with Ctrl+Alt in its body.

use std::cell::{Cell, LazyCell, RefCell};
use std::sync::Arc;

use craft::behavior::geometry::SnapSuspend;
use craft::behavior::{ColumnWidth, DisplayOrder, GestureId, ScrollPos};
use craft::keymap::{Chord, Keymap, Mods};
use craft::time::{Tick, TimeRange};
use craft::timeline::ui::stack::{LANE, TrackSizes, Tracks};
use craft::timeline::ui::{
    AltWheel, ClipLane, ClipMenu, DivisionLook, DropHover, DropPreview, FadeSnap, HeaderColumns, HeaderLayout, Overlay, RangeGrab, RulerLook, RulerSpan,
    SweepSnap, SwitchFaces, TimeBand, TimeBandLook, TimeKeys, TimelineDropLayer, TimelineRow, TimelineRuler, TimelineRulerResponse, TimelineTool, TimelineView,
    TimelineWords, TopStrip, TrackGroup, TrackNameRole, TrackRow, TrackStack, ValueTool,
};
use craft::timeline::{ClipId, FollowMode, SnapTargets, TimeDivisions, TimeView, TrackId, TrackInfo, TrackKind, snap_floor};
use craft::ui::contract::overlay::Anchor;
use craft::ui::contract::{
    Bind, CollectionEvent, CollectionResponse, CommandSet, Commands as _, Entry, Gap, LeastWidth, Props as _, Show as _, ShowCollection as _,
    ShowContainer as _, Sizing,
};
use craft::ui::layout_components::{Row, Stack};
use craft::ui::menu::{Menu, MenuRow, menu_rows};
use craft::ui::runtime::commands::{CommandScope, CommandState, EditCommands};
use craft::ui::runtime::derived::derived;
use craft::ui::runtime::env::{Env, with_env};
use craft::ui::runtime::{focus, keys};
use craft::ui::style::{StyleCx, TypeRole};
use egui::{Pos2, Rect, Response, Ui, Vec2};
use loopcraft_engine::views::Snap;
use loopcraft_engine::{Held, prefs};
use loopcraft_project::{AudioProps, Channel, ClipSource, MAX_TICK, Project};
use serde_json::{Value, json};

use crate::grid::{self, MusicGrid, at};
use crate::widgets::built_apart;
use crate::{DragPayload, LoopcraftApp, Panel, markerlane, overview, rack, tempolane};

pub(crate) use loopcraft_engine::views::Tool;

mod clips;
mod pointers;
mod strip;
mod tracks;
use crate::{autocurve, widgets};
use std::collections::BTreeMap;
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

/// The playlist panel's command scope: its own chords and the standard edit keys go to it while
/// the focus is inside it.
pub(crate) const SCOPE: CommandScope = CommandScope::new("playlist");

/// Quantize has an engine binding, but only the playlist can supply its clip selection and zoom.
pub(crate) const QUANTIZE: &str = "playlist.quantizeClips";

/// Reserve both the colour strip and an inset beside the four controls (Lock,
/// More, Arm and Mute), even before the first track is locked.
const HEADER_CONTROLS: f32 = 4.5;

/// The points a tick of song is drawn across in a new playlist.
const ZOOM_AT_START: f64 = 0.165;

/// The ruler's sweeps: Ctrl (the platform's command key) drags the loop region, Shift the time
/// selection.
const SWEEPS: [(Mods, RulerSpan); 2] = [(Mods::CMD, RulerSpan::WorkArea), (Mods::SHIFT, RulerSpan::InOut)];

/// The selected time's menu: its rows' labels and the commands they run through
/// [`LoopcraftApp::time_command`]; an empty label is a separator.
const TIME_MENU: [(&str, &str); 13] = [
    ("Cut", "playlist.cutTime"),
    ("Copy", "playlist.copyTime"),
    ("Paste", "playlist.pasteTime"),
    ("Delete", "playlist.deleteTime"),
    ("", ""),
    ("Insert silence", "playlist.insertSilence"),
    ("Insert time", "playlist.insertTime"),
    ("Add markers", "playlist.markTime"),
    ("Loop", "playlist.loopSelection"),
    ("Select clips", "playlist.selectClipsInTime"),
    ("Zoom", "playlist.zoomSelection"),
    ("", ""),
    ("Deselect", "playlist.selectTime"),
];

/// The playlist's own chords, taken in [`SCOPE`]. Ctrl is the platform's command key. The grid
/// cursor's commands are the engine's of the same id ([`loopcraft_engine::PLAYLIST_GRID`], in
/// `clipcursor`), run at the cursor: on the selection when there is one, else on the clips under
/// the cursor. Their keys work only in the playlist, and they are rebound like every command (the
/// preferences keep a binding under the engine's id). The moves with Ctrl go a bar.
#[derive(Clone, Copy, Debug, PartialEq, Eq, CommandSet)]
#[command(prefix = "playlist", scope = "playlist")]
enum PlaylistCommand {
    #[command(id = "playlist.quantizeClips", label = "Quantize start times")]
    QuantizeSelected,
    #[command(label = "Select clip span", default = "Cmd+Enter")]
    SelectSpan,
    #[command(label = "Duplicate selected clips", default = "Cmd+D", default = "Cmd+B")]
    DuplicateSelected,
    #[command(label = "Crossfade selected clips", default = "Cmd+F")]
    CrossfadeSelected,
    #[command(label = "Split selected clips at the playhead", default = "Cmd+E")]
    SplitSelected,
    #[command(label = "Paste time at the playhead", default = "Cmd+Shift+V")]
    PasteTimeHere,
    #[command(id = "playlist.cursorPlace", label = "Place or select clip at cursor", default = "Enter", default = "Insert")]
    Place,
    #[command(id = "playlist.cursorDelete", label = "Delete clips at cursor", default = "Delete", default = "Backspace")]
    Delete,
    #[command(id = "playlist.cursorEarlier", label = "Move clips a step earlier", default = "Alt+Left")]
    Earlier,
    #[command(id = "playlist.cursorLater", label = "Move clips a step later", default = "Alt+Right")]
    Later,
    #[command(label = "Move clips a bar earlier", default = "Cmd+Alt+Left")]
    BarEarlier,
    #[command(label = "Move clips a bar later", default = "Cmd+Alt+Right")]
    BarLater,
    #[command(id = "playlist.cursorUp", label = "Move clips a track up", default = "Alt+Up")]
    Up,
    #[command(id = "playlist.cursorDown", label = "Move clips a track down", default = "Alt+Down")]
    Down,
    #[command(id = "playlist.cursorEndLater", label = "Lengthen clips at the end", default = "+", default = "=")]
    EndLater,
    #[command(id = "playlist.cursorEndEarlier", label = "Shorten clips at the end", default = "-")]
    EndEarlier,
    #[command(id = "playlist.cursorStartEarlier", label = "Lengthen clips at the start", default = "Alt++", default = "Alt+=")]
    StartEarlier,
    #[command(id = "playlist.cursorStartLater", label = "Shorten clips at the start", default = "Alt+-")]
    StartLater,
}

impl PlaylistCommand {
    const ALL: [PlaylistCommand; 18] = [
        PlaylistCommand::QuantizeSelected,
        PlaylistCommand::SelectSpan,
        PlaylistCommand::DuplicateSelected,
        PlaylistCommand::CrossfadeSelected,
        PlaylistCommand::SplitSelected,
        PlaylistCommand::PasteTimeHere,
        PlaylistCommand::Place,
        PlaylistCommand::Delete,
        PlaylistCommand::Earlier,
        PlaylistCommand::Later,
        PlaylistCommand::BarEarlier,
        PlaylistCommand::BarLater,
        PlaylistCommand::Up,
        PlaylistCommand::Down,
        PlaylistCommand::EndLater,
        PlaylistCommand::EndEarlier,
        PlaylistCommand::StartEarlier,
        PlaylistCommand::StartLater,
    ];

    /// The engine's grid command it runs at the cursor, and whether it goes a bar instead of a grid
    /// step; `None` for the selection's own chords.
    fn on_grid(self) -> Option<(&'static str, bool)> {
        Some(match self {
            PlaylistCommand::Place => ("playlist.cursorPlace", false),
            PlaylistCommand::Delete => ("playlist.cursorDelete", false),
            PlaylistCommand::Earlier => ("playlist.cursorEarlier", false),
            PlaylistCommand::Later => ("playlist.cursorLater", false),
            PlaylistCommand::BarEarlier => ("playlist.cursorEarlier", true),
            PlaylistCommand::BarLater => ("playlist.cursorLater", true),
            PlaylistCommand::Up => ("playlist.cursorUp", false),
            PlaylistCommand::Down => ("playlist.cursorDown", false),
            PlaylistCommand::EndLater => ("playlist.cursorEndLater", false),
            PlaylistCommand::EndEarlier => ("playlist.cursorEndEarlier", false),
            PlaylistCommand::StartEarlier => ("playlist.cursorStartEarlier", false),
            PlaylistCommand::StartLater => ("playlist.cursorStartLater", false),
            PlaylistCommand::QuantizeSelected
            | PlaylistCommand::SelectSpan
            | PlaylistCommand::DuplicateSelected
            | PlaylistCommand::CrossfadeSelected
            | PlaylistCommand::SplitSelected
            | PlaylistCommand::PasteTimeHere => {
                return None;
            }
        })
    }
}

/// The standard edit commands the panel takes for its clips.
const EDITS: [EditCommands; 5] = [EditCommands::Cut, EditCommands::Copy, EditCommands::Paste, EditCommands::SelectAll, EditCommands::Delete];

/// Route the picker's shortcuts to the same clip selection as the track stack.
/// Each scope consumes only commands fired while it owns focus.
fn take_playlist_commands(cx: &mut craft::ui::contract::BodyCx<'_>, fired: &mut Vec<Fired>) {
    for command in PlaylistCommand::ALL {
        cx.publish(command, CommandState::new().enabled(true));
    }
    for command in EDITS {
        cx.publish(command, CommandState::new().enabled(true));
    }
    while let Some((command, _)) = cx.take_command::<PlaylistCommand>() {
        fired.push(Fired::Own(command));
    }
    while let Some((command, taken)) = cx.take_command::<EditCommands>() {
        fired.push(if EDITS.contains(&command) { Fired::Edit(command) } else { Fired::App(taken) });
    }
}

/// A command the panel's scope took this pass.
#[derive(Clone)]
enum Fired {
    Edit(EditCommands),
    Own(PlaylistCommand),
    /// An edit command the panel does not handle (Undo, Redo): the app's, as fired.
    App(craft::ui::runtime::commands::Fired),
}

/// The track menu while it is open: the track, where it hangs, and whether it opened from the
/// colour strip.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct TrackMenu {
    /// The track's index.
    pub track: usize,
    /// Where the menu hangs.
    pub at: Rect,
    /// It opened from the colour strip.
    pub colour: bool,
}

/// The menu of a group's header row while it is open: the group, and where it hangs.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct GroupMenu {
    /// The group's id.
    pub group: u32,
    /// Where the menu hangs.
    pub at: Rect,
}

/// A Paint stroke: the copies it lays go end to end from the first, one a copy's length apart, as
/// far as the lane's places reach.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Painting {
    /// The stroke's gesture.
    gesture: GestureId,
    /// The first copy's start (ticks).
    origin: u32,
    /// A copy's length (ticks).
    step: u32,
    /// How many copies from the first the stroke has laid up to, back (negative) or forward.
    last: i64,
}

/// The clip menu while it is open: the clip, the song position it was opened at and where it hangs.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct ClipMenuAt {
    /// The clip's index.
    pub clip: usize,
    /// The song position the menu was opened at.
    pub at: Tick,
    /// Where the menu hangs.
    pub rect: Rect,
}

/// The last clip edit sent for a gesture, measured from the press.
struct ClipDrag {
    key: String,
    ticks: i64,
    tracks: i64,
    /// The targets of a live body move, valid only at this project revision.
    moving: Vec<usize>,
    revision: u64,
    /// A speed limit can keep a stretched clip longer than the request.
    stretch_from: Option<u32>,
    reversed_from: Option<ReversedDrag>,
}

/// What the trims and slips of a reversed clip are worked out from.
#[derive(Clone)]
struct ReversedDrag {
    /// The clip at the press, or as another command placed it during the drag.
    whole: loopcraft_project::Clip,
    /// How far the drag had come by `whole`.
    done: i64,
    /// Where the press was, while `whole` is the clip as it was there.
    pressed: Option<PointerSpot>,
    /// Where the drag last left the clip: anywhere else, another command placed it.
    left: ClipPlace,
}

/// A clip's start, length and offset, and the whole play it is a part of.
type ClipPlace = (u32, u32, u32, Option<loopcraft_project::Untrimmed>);

/// How far across the screen the pointer is, and the time the view starts at.
type PointerSpot = (f32, craft::time::Tick);

/// Clips held by the body of one of them: they follow the pointer over time and tracks.
struct Carried {
    clips: Vec<usize>,
    /// The clip under the press, where it stood, and how far into it the press was.
    clip: usize,
    from: (u32, usize),
    grab: f32,
    /// The last place asked for, so a track that refuses the clips is asked once.
    asked: Cell<(u32, usize)>,
    /// The project as the drag last left it, to find the clips again after an edit from elsewhere.
    left: RefCell<Arc<Project>>,
}

impl Carried {
    /// The same clips in `now`, by their place in it. `None` when that edit changed or removed one of them, or changed
    /// how many tracks there are: where the drag began is then no place to go back to.
    fn found(mut self, now: &Arc<Project>) -> Option<Self> {
        let then = self.left.replace(Arc::clone(now));
        let find = |i: usize| {
            let clip = then.clips.get(i)?;
            if now.clips.get(i) == Some(clip) {
                return Some(i);
            }
            let mut alike = now.clips.iter().enumerate().filter(|(_, other)| *other == clip);
            alike.next().filter(|_| alike.next().is_none()).map(|(i, _)| i)
        };
        self.clip = find(self.clip)?;
        self.clips = self.clips.into_iter().map(find).collect::<Option<_>>()?;
        (then.tracks.len() == now.tracks.len()).then_some(self)
    }
}

/// What the playlist keeps between passes.
pub(crate) struct View {
    sweep: widgets::Sweep,
    knife: widgets::Sweep,
    /// Mute paints the first crossed clip's new state across lanes, under one undo key.
    muting: widgets::Sweep,
    mute_to: Option<(String, bool)>,
    /// A Ctrl press on a clip owns its release, even if Ctrl goes up first.
    ctrl_cut: bool,
    stroke: StepStroke,
    held_drag: Option<pointers::Drag>,
    placed: Option<crate::gesture::Placement<(usize, u32)>>,
    carried: Option<crate::gesture::Placement<Carried>>,
    /// The lane's gesture `carried` took over: what the lane still reports of it is not applied.
    taken: Option<craft::behavior::GestureId>,
    gesture: u64,
    focus_selection: bool,
    /// The track stack and visible clip lanes for the next frame's input.
    quantize_grid: Option<(egui::Id, egui::LayerId, Rect)>,
    quantize_key: Option<(egui::Id, Chord)>,
    span: (u32, u32),
    /// The time axis, bound to the timeline and its overview.
    pub view: TimeView,
    /// The keyboard's cell cursor: a time and a track (`TrackId` is the track's index).
    pub cursor: (Tick, TrackId),
    /// How far the tracks are scrolled down (`TrackStack::scroll`).
    pub track_scroll: ScrollPos,
    /// The automation clip a click on the grid places, instead of the selected pattern.
    pub source: Option<usize>,
    /// The project whose pattern indexes the open transpose dialog targets.
    pub(crate) transpose_project: std::sync::Weak<Project>,
    /// The patterns picked together stay picked until they change outside this picker.
    pub(crate) picks_held: Held,
    /// Selected clip indexes, valid for the clips of the project `held` keeps.
    pub selected: Vec<usize>,
    dragged: Option<ClipDrag>,
    /// The drag a fade handle is held in, by its merge key, the clip as that drag found it, and
    /// the time under the pointer where its press began.
    fade_drag: Option<(String, AudioProps, Option<Tick>)>,
    /// The key of the Alt+wheel turn over a track header in progress, and the pointed track's height when it began.
    pub turn: Option<(String, f32)>,
    /// The Paint stroke in progress: where it lays its copies.
    painting: Option<Painting>,
    /// The project whose clips the selection names: kept by the commands that leave the clips in
    /// their places ([`LoopcraftApp::clip_command`]), so that anything else that changes the
    /// clips (a delete, an undo, a command from elsewhere) lets the selection go.
    held: Held,
    /// Where a selection made with Shift and the cell cursor began (a tick and a track).
    anchor: Option<(u32, usize)>,
    /// The open track menu.
    pub track_menu: Option<TrackMenu>,
    /// The open menu of a group's header row.
    pub group_menu: Option<GroupMenu>,
    /// The open clip menu.
    pub clip_menu: Option<ClipMenuAt>,
    /// Where the selected time's menu hangs while it is open.
    time_menu: Option<Pos2>,
}

impl Default for View {
    fn default() -> Self {
        View {
            view: TimeView::new(Tick::ZERO, ZOOM_AT_START / grid::tick(1.0).seconds()),
            sweep: widgets::Sweep::default(),
            knife: widgets::Sweep::default(),
            muting: widgets::Sweep::default(),
            mute_to: None,
            ctrl_cut: false,
            stroke: StepStroke::default(),
            held_drag: None,
            placed: None,
            carried: None,
            taken: None,
            gesture: 0,
            focus_selection: false,
            quantize_grid: None,
            quantize_key: None,
            span: (0, 0),
            cursor: (Tick::ZERO, TrackId(0)),
            track_scroll: ScrollPos::default(),
            source: None,
            transpose_project: Default::default(),
            picks_held: Held::default(),
            selected: Vec::new(),
            dragged: None,
            fade_drag: None,
            turn: None,
            painting: None,
            held: Held::default(),
            anchor: None,
            track_menu: None,
            group_menu: None,
            clip_menu: None,
            time_menu: None,
        }
    }
}

impl View {
    /// Claim the selected clips' key before pane navigation (e.g. F6) and cursor moves.
    /// Craft routes both native and automated presses to the same owner. The claim and
    /// the grid lapse each frame, including when another tab hides the playlist.
    pub(super) fn capture_quantize(&mut self, ctx: &egui::Context, keymap: &Keymap) {
        self.quantize_key = None;
        let Some((id, layer, grid)) = self.quantize_grid.take() else { return };
        if self.selected.is_empty() || ctx.text_edit_focused() || widgets::menu_or_modal_open(ctx) {
            return;
        }
        let Some(chord) = keymap.shown_chord(&PlaylistCommand::QuantizeSelected.into()) else { return };
        if !focus::is_focused(ctx, id) && (!ctx.rect_contains_pointer(layer, grid) || keys::focus_holds(ctx, chord)) {
            return;
        }
        keys::capture(ctx, id, chord);
        self.quantize_key = Some((id, chord));
    }

    /// Keep the painted and spoken cursor on the track a grid command will use. After a fold
    /// or deletion, take the next track in sight, or the nearest above if there is none below.
    fn visible_cursor_track(&mut self, project: &Project) -> Option<usize> {
        let len = project.tracks.len();
        let from = usize::try_from(self.cursor.1.0).unwrap_or(len).min(len);
        let track = (from..len).chain((0..from).rev()).find(|track| tracks::in_sight(project, *track))?;
        self.cursor.1 = TrackId(track as u64);
        Some(track)
    }

    /// Points a tick.
    pub fn px_per_tick(&self) -> f32 {
        (self.view.points_per_second * grid::tick(1.0).seconds()) as f32
    }
}

impl LoopcraftApp {
    /// Runs a command that leaves the clips in place or adds some, keeping the selection: on the
    /// clips the command reports having made, else where it was.
    pub(crate) fn clip_command(&mut self, command: &str, params: Value) -> Option<Value> {
        let moving = (command == "playlist.moveClips" && params["drag"].is_string()).then(|| (Arc::clone(&self.session.project), self.session.revision));
        let result = self.exec(command, params)?;
        if let Some((before, revision)) = moving
            && ["dstart", "dtrack"].iter().any(|&key| result[key].as_i64().is_some_and(|by| by != 0))
        {
            self.desk.moved_clips(&before, revision, &self.session);
        }
        self.playlist.held.keep(&self.session.project);
        // (A slice names the parts it made, but leaves the selection where it was.)
        if let Some(made) = result["clips"].as_array().filter(|_| command != "playlist.sliceClip") {
            self.playlist.selected = made.iter().filter_map(Value::as_u64).map(|i| i as usize).collect();
        } else if let Some(split) = result["splitAfter"].as_array() {
            // Each new automation half shifts the clips after its original.
            for index in &mut self.playlist.selected {
                let before = split.partition_point(|i| i.as_u64().is_some_and(|at| at < *index as u64));
                *index = index.saturating_add(before);
            }
            self.playlist.clip_menu = None;
        }
        Some(result)
    }

    /// Places the picker's choice (the selected pattern, or an automation clip) on a track.
    pub(crate) fn place_clip(&mut self, track: usize, start: u32, drag: Option<&str>) -> Option<usize> {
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
    pub(crate) fn time_command(&mut self, command: &str) {
        if matches!(command, "playlist.cutTime" | "playlist.deleteTime") {
            self.playlist.selected.clear();
        }
        // (A paste lands nothing on a folded group's tracks.)
        self.clip_command(command, json!({"inSight": true}));
    }

    /// Runs the grid command `id` at the cursor, a grid step being `step`: on the selection, if
    /// there is one, else on what is under the cursor. What it selects (or moves) is the selection
    /// after it, and the cursor goes where it says (with the clip it trims, or the clips it moves).
    fn grid_command(&mut self, id: &str, step: u32) {
        let Some(track) = self.playlist.visible_cursor_track(&self.session.project) else { return };
        let tick = ticks(self.playlist.cursor.0);
        let mut params = json!({"tick": tick, "track": track, "step": step, "inSight": true});
        match id {
            "playlist.cursorPlace" => {
                // On a clip it is selected; else the picker's choice is placed, and nothing is selected.
                self.playlist.selected.clear();
                if let Some(automation) = self.playlist.source {
                    params["automation"] = json!(automation);
                }
            }
            _ if !self.playlist.selected.is_empty() => params["clips"] = json!(self.playlist.selected),
            _ => {}
        }
        if id == "playlist.cursorDelete" {
            self.playlist.selected.clear();
            self.exec(id, params);
            return;
        }
        // (Clips that cannot go where they are asked stay, and the cursor with them.)
        let cursor = self.clip_command(id, params).map(|done| done["cursor"].clone());
        if let Some([tick, track]) = cursor.as_ref().and_then(Value::as_array).map(Vec::as_slice)
            && let (Some(tick), Some(track)) = (tick.as_u64(), track.as_u64())
        {
            self.playlist.cursor = (at(u32::try_from(tick).unwrap_or(MAX_TICK)), TrackId(track));
        }
    }
}

/// What `playlist.crossfade` is asked to cross over: one clip with its neighbours, or several with each other.
pub(super) fn crossing(clips: &[usize]) -> Value {
    if let [one] = clips { json!({"clip": one}) } else { json!({"clips": clips, "inSight": true}) }
}

pub(crate) fn clip_name(project: &Project, source: &ClipSource) -> (String, [u8; 3]) {
    match source {
        ClipSource::Pattern { index } => project.patterns.get(*index).map_or(("?".into(), [90, 90, 90]), |p| (p.name.clone(), p.color)),
        ClipSource::Audio { channel } => project.channels.iter().find(|c| c.id == *channel).map_or(("?".into(), [90, 90, 90]), |c| (c.name.clone(), c.color)),
        ClipSource::Automation { index } => project.automation.get(*index).map_or(("?".into(), [90, 90, 90]), |a| (a.name.clone(), a.color)),
    }
}

/// Opens a pattern for editing and brings its editor forward: what a double-click on a pattern clip
/// or a picker row (or Enter on one, or the row's open key) does. One with notes the channel rack
/// cannot edit as steps (melodic notes, or steps past the last button a row has) opens in the piano
/// roll, on the first channel that has such notes; one the rack can edit opens there, unless the
/// user always wants the piano roll (then on the first channel with notes). Without notes on any
/// channel the selected one stays. A rack whose group filter hides every channel with notes in the
/// pattern shows them all.
/// A clip requests its source bar in the piano roll. The picker leaves the roll where it was.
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
        app.show_window(Panel::PianoRoll);
        return;
    }
    if !played.is_empty() && !rack::shown(&app.session).iter().any(|i| played.contains(i)) {
        app.exec("channel.filter", json!({}));
    }
    app.show_window(Panel::Rack);
}

/// The song position of framework time `t`, held to the ticks a clip can have.
fn ticks(t: Tick) -> u32 {
    grid::app_tick(t).round().clamp(0.0, MAX_TICK as f32) as u32
}

/// The active cell in a section. Line follows the zoom, including at meter changes.
fn playlist_cell(snap: Snap, ppt: f32, section: &loopcraft_project::Section) -> u32 {
    snap.cell(Snap::playlist_line(ppt, section), section.beat, section.len)
}

/// The grid point nearest a gesture or clip menu, counting from the local signature.
fn nearest_line(bars: &loopcraft_project::Bars, snap: Snap, ppt: f32, tick: f32) -> u32 {
    let (lo, hi) = bars.grid_lines(tick as u32, |section| playlist_cell(snap, ppt, section));
    if tick - (lo as f32) < hi as f32 - tick { lo } else { hi }
}

/// Slip's chord, Ctrl+Alt (Ctrl is the platform's command key): held over a clip's body, it slides
/// what the clip plays under it.
const SLIP: Mods = Mods { cmd: true, alt: true, ..Mods::NONE };

/// The lane for the strip's `tool`: the slicer cuts; Draw places on empty space and Paint lays
/// copies along its drag; Delete and Mute take the clips they cross; Select picks and moves.
/// Stretch (STR or Shift on an edge) and Slip ([`SLIP`] in the body) are modifiers of Draw and Select, and
/// tools of the lane, which takes them at its own press; Slip's chord is the more specific, so it
/// goes first.
fn with_tool<'a>(lane: ClipLane<'a>, tool: Tool) -> ClipLane<'a> {
    let lane = lane.backdrop_cursor(crate::glyphs::tool_cursor(tool));
    let moving =
        |lane: ClipLane<'a>, tool: TimelineTool| lane.tool(tool).modifier_tool(SLIP, TimelineTool::Slip).modifier_tool(Mods::SHIFT, TimelineTool::RateStretch);
    match tool {
        Tool::Slice => lane.tool(TimelineTool::Razor).sweep_handles(true),
        // The pencil on a curve's clip: a click on it adds a point, a drag draws.
        Tool::Draw => moving(lane, TimelineTool::Draw).line_tool(ValueTool::Draw),
        Tool::Paint => lane.tool(TimelineTool::Paint),
        Tool::Delete => lane.tool(TimelineTool::Delete).sweep_handles(true),
        Tool::Mute => lane.tool(TimelineTool::Mute).sweep_handles(true),
        Tool::Select => moving(lane, TimelineTool::Selection),
    }
    // Ctrl-drag on an empty lane boxes clips with every tool. The more
    // specific Ctrl+Alt slip binding above still owns a clip body.
    .modifier_tool(Mods::CMD, TimelineTool::Selection)
}

/// Whether clip `clip` is in sight: not on a folded group's track, nor hidden behind a frozen one's audio.
fn clip_in_sight(project: &Project, clip: usize) -> bool {
    project.clips.get(clip).is_some_and(|c| !c.frozen_original() && tracks::in_sight(project, c.track))
}

/// The playlist panel's header controls: the tool strip and the pattern picker's switches.
pub(crate) fn tools(app: &mut LoopcraftApp, ui: &mut Ui) {
    strip::tools(app, ui);
}

/// The playlist panel's body: the picker beside the overview, the ruler, the marker and tempo
/// lanes and the tracks, in the panel's command scope.
pub(crate) fn show(app: &mut LoopcraftApp, ui: &mut Ui) {
    let project = app.session.project.clone();
    let revision = app.session.revision;
    // The selection names clips by index: it holds only while no clip left or changed place.
    if app.playlist.held.stale(&project, |then, now| then.clips == now.clips) {
        app.playlist.selected.clear();
        app.playlist.clip_menu = None;
    }
    // Patterns ▸ Select in playlist: the engine names the clips, the selection is kept here.
    if let Some(clips) = app.session.view.composer.select.take() {
        app.playlist.selected = clips;
    }
    app.playlist.source = app.playlist.source.filter(|i| *i < project.automation.len());
    // A clip on a folded track is out of reach: it leaves the selection as its group folds.
    app.playlist.selected.retain(|clip| clip_in_sight(&project, *clip));

    let bar = project.bar_ticks();
    // The playlist's own snap, or the toolbar's while it follows that.
    let snap = app.session.view.arrange.snap.unwrap_or(app.session.view.snap);
    let ppt = app.playlist.px_per_tick();
    let divisions: Arc<dyn TimeDivisions> = Arc::new(MusicGrid::song(&project, snap, ppt));
    let platform = craft::keymap::egui::platform(ui.ctx());
    let mods = craft::ui::runtime::pointer::mods(ui.ctx());
    let mut targets = SnapTargets::new();
    targets.grid(Arc::clone(&divisions));
    // Alt takes edits off the grid.
    let unsnapped = SnapSuspend::Alt.is_held(mods, platform);
    targets.suspend(unsnapped);
    let bars = project.bars();
    let stretch_min = if unsnapped { 1 } else { playlist_cell(snap, ppt, &bars.base) };
    let stretch_mode = app.session.view.arrange.stretch_mode;
    let stretch_edges = |id: ClipId| stretch_mode && project.clips.get(id.0 as usize).is_some_and(|clip| matches!(clip.source, ClipSource::Audio { .. }));
    let tool = app.session.view.arrange.tool;
    // What the tool does on the grid: the hint of the tracks, and of each part of a clip without its own.
    let tool_hint = strip::TOOLS.iter().find(|(t, ..)| *t == tool).map_or("", |(.., hint)| *hint);

    // In pattern mode the playlist shows no playhead.
    let song_mode = app.session.song_mode;
    let song_tick = app.transport.tick as u32;
    let playhead = song_mode.then(|| at(song_tick));
    let pinned = app.input_batched()
        || app.playlist.placed.is_some()
        || app.playlist.carried.is_some()
        || app.playlist.sweep.pins_view(ui)
        || app.playlist.knife.pins_view(ui)
        || app.playlist.muting.pins_view(ui);
    let follow = if !song_mode || !app.session.record.auto_scroll || pinned {
        FollowMode::None
    } else if app.session.record.smooth_scroll && Env::of(ui).motion.mode == craft::behavior::MotionMode::Full {
        FollowMode::Center
    } else {
        FollowMode::Page
    };
    let playing = app.transport.playing;
    let end = at(project.song_len().saturating_add(bar.saturating_mul(8)));
    let show_range = app.session.view.arrange.show.take().map(|(from, to)| TimeRange::from_bounds(at(from), at(to.max(from.saturating_add(1)))));
    let lane_on = app.session.view.arrange.tempo_lane;
    let marks = markerlane::shown(&project, lane_on);
    let time = app.session.view.arrange.time;
    let in_out = time.map_or((None, None), |(from, to)| (Some(at(from)), Some(at(to) - at(1))));
    let loop_range = app.session.loop_range.map(|(from, to)| TimeRange::from_bounds(at(from), at(to)));
    // The loop and the time selection shade the lanes under the ruler's own bands.
    let bands: Vec<TimeBand> = loop_range
        .map(|range| TimeBand::new(range, TimeBandLook::Loop))
        .into_iter()
        .chain(time.map(|(from, to)| TimeBand::new(TimeRange::from_bounds(at(from), at(to)), TimeBandLook::Selection)))
        .collect();
    let selection: Vec<ClipId> = app.playlist.selected.iter().map(|i| ClipId(*i as u64)).collect();
    // The desk notices a replacement project even at the same revision. Arming a track
    // changes its header without touching the project or the lanes' clip membership.
    let song = (app.desk.project_generation(), revision);
    let armed = app.session.view.arrange.armed;
    let track_rows = derived(ui.ctx(), egui::Id::unique("playlist.trackRows"), &(song, armed), || tracks::rows(&project, armed));
    let clip_indices = derived(ui.ctx(), egui::Id::unique("playlist.clipIndices"), &song, || clips::by_track(&project, project.tracks.len()));
    let infos: Vec<TrackInfo<'_>> = track_rows.infos();
    let groups = track_rows.groups();
    // Resolve a hidden row before reading keys so a fold alone never extends the selection.
    let has_cursor_track = app.playlist.visible_cursor_track(&project).is_some();
    let cursor_before = app.playlist.cursor;

    // Where a drop would land: the grid line under the pointer over a lane, else (over a header)
    // the playhead in song mode or the song's start.
    let landing: Cell<Option<(usize, u32, Option<usize>)>> = Cell::new(None);
    let rule = |hover: &DropHover<'_, DragPayload>| -> Option<DropPreview> {
        let track = hover.track?;
        let start = if hover.in_lane {
            ticks(hover.at)
        } else if song_mode {
            ticks(snap_floor(&targets, at(song_tick)))
        } else {
            0
        };
        let linked = if !hover.in_lane && hover.payload.on_playlist(track.0 as usize, start).is_none() {
            let insert = project.tracks.get(track.0 as usize)?.insert?;
            hover.payload.on_mixer(insert)?;
            Some(insert)
        } else {
            hover.payload.on_playlist(track.0 as usize, start)?;
            None
        };
        landing.set(Some((track.0 as usize, start, linked)));
        Some(DropPreview::outline(track, TimeRange::from_bounds(at(start), at(start.saturating_add(bar)))))
    };

    let mut fired: Vec<Fired> = Vec::new();
    let mut stack_out: Option<CollectionResponse<TrackId, craft::timeline::ui::stack::TrackEvent>> = None;
    let mut ruler_out: Option<TimelineRulerResponse> = None;
    let mut rows = Vec::new();
    let mut dropped: Option<craft::timeline::ui::TimelineDrop<DragPayload>> = None;
    let mut view = app.playlist.view;
    let mut cursor = app.playlist.cursor;
    let mut scroll = app.playlist.track_scroll;
    let overlay = Overlay::default();

    with_env(
        ui,
        |overrides| {
            overrides
                .values
                .set(HeaderLayout::NameAbove)
                .set(TrackNameRole::new(TypeRole::Body))
                .set(SwitchFaces::AudibleLamp)
                .set(craft::ui::buttons::SwitchTones::RecordOnly);
        },
        |ui| {
            let words = Env::of(ui).words::<TimelineWords>();
            // Keep the header stable as names change. In a tiny tile leave at least half
            // the row for the picker and grid when the track switches fit in the other half.
            let normal = HEADER_CONTROLS * Env::of(ui).tokens.size.control.md;
            let width = normal.min(ui.available_width() * 0.5);
            // Keep the track menu under the start of the name, away from Arm and Mute.
            let header = HeaderColumns::measure(ui, &infos, Some(ColumnWidth::Fixed(width)), 0.0).first_action_at_start();
            built_apart(|| Stack::new().sizing(Sizing::Fill)).show(ui, |ui, _| {
                // On a very narrow tile the lock column can leave less than a control
                // width for the picker. Give it the gap so a click still reaches the row.
                let share = 0.4;
                let budget = (ui.available_width() - header.extent()) * share;
                let gap = if budget < Env::of(ui).tokens.size.control.md { Gap::None } else { Gap::Row };
                built_apart(|| Row::new().sizing(Sizing::Fill).gap(gap)).show(ui, |ui, _| {
                    // Reserve the track headers first. In a narrow tile keep at least half the remaining
                    // space for the editable lanes, even when the pattern names are long.
                    let tokens = &Env::of(ui).tokens;
                    let room = (ui.available_width() - header.extent()).max(0.0);
                    // Keep the first drum entrance in view on laptop displays. As on the original
                    // desk, shrink the picker before taking space from a short stretch of music.
                    let rail = tokens.size.rail.width;
                    let preferred = (room - 10.0 * rail).max(LeastWidth::Popup.points(tokens)).min(4.0 * rail);
                    // Count the row's gap inside the picker allowance, leaving the grid its share.
                    let picker_width = (preferred.min(room * share) - gap.points(ui)).max(0.0);
                    let picker = LeastWidth::Points(picker_width as u16);
                    // Roomy rows in the main view. Keep compact padding in a narrow tile
                    // so the name and pencil still fit together.
                    let roomy = picker_width >= 4.0 * tokens.size.control.md;
                    built_apart(|| {
                        let column = Stack::new().sizing(Sizing::RoleWidth(picker)).command_scope(SCOPE);
                        if roomy { column.theme(craft::ui::contract::ThemeScope::new().density(craft::theme::Size::Comfortable)) } else { column }
                    }).show(ui, |ui, cx| {
                        strip::picker(app, ui, &project);
                        take_playlist_commands(cx, &mut fired);
                    });
                    // The overview and the ruler meet at the same time axis.
                    built_apart(|| Stack::new().sizing(Sizing::Fill).gap(Gap::None)).show(ui, |ui, _| {
                        // Over the time area only, as the ruler: its window lines up with the lanes under it.
                        let shown_width = (ui.available_width() - header.extent()).max(0.0);
                        TopStrip::new(header.extent()).show(ui, |ui, _| {
                            Stack::new().show(ui, |_, _| {});
                            Stack::new().fill_width().show(ui, |ui, _| overview::show(app, ui, &project, shown_width));
                        });
                        // The overview may have moved the view: the timeline starts from where it left it.
                        (view, cursor, scroll) = (app.playlist.view, app.playlist.cursor, app.playlist.track_scroll);
                        let timeline = built_apart(|| {
                            let timeline = TimelineView::new("Playlist", Bind::bound(&mut view), grid::format(), end)
                                .gap(Gap::None)
                                .lanes()
                                .header_extent(header.extent())
                                .divisions(Arc::clone(&divisions))
                                .division_look(DivisionLook::Phrases)
                                .bands(&bands)
                                .alt_wheel(AltWheel::Pane)
                                .time_keys(TimeKeys::Cells)
                                .follow(follow, playing, playhead)
                                .overlay(&overlay)
                                .track_key("playlist.grid");
                            match show_range {
                                Some(range) => timeline.show_range(range),
                                None => timeline,
                            }
                        });
                        timeline.show(ui, |ui, _| {
                            TopStrip::new(header.extent()).show(ui, |ui, _| {
                                Stack::new().show(ui, |_, _| {});
                                Stack::new().fill_width().gap(Gap::None).show(ui, |ui, _| {
                                    // The phrase numbers use the larger label face. Give this ruler its taller
                                    // caption line so a complete phrase label fits alongside ordinary bar numbers.
                                    let ruler_theme = craft::ui::contract::ThemeScope::new().density(craft::theme::Size::Comfortable);
                                    Stack::new().fill_width().theme(ruler_theme).show(ui, |ui, _| {
                                        let mut ruler = TimelineRuler::new("Song position", Bind::given(playhead.unwrap_or(Tick::ZERO)))
                                            .look(RulerLook::Music)
                                            .hide_playhead(playhead.is_none())
                                            .automation_key("playlist.ruler")
                                            .tooltip("Song position: click or drag (Alt: off the grid). Ctrl+drag sets the loop region, Shift+drag selects time (right-click it to cut, copy, paste or delete it); Ctrl+click and Shift+click clear them. Right-click adds a time marker")
                                            .sweeps(&SWEEPS)
                                            .sweep_snap(SweepSnap::Nearest)
                                            .snap(&targets)
                                            .in_out(in_out);
                                        if let Some(range) = loop_range {
                                            ruler = ruler.work_area(range);
                                        }
                                        ruler_out = Some(ruler.show(ui));
                                    });
                                    if !marks.is_empty() {
                                        markerlane::show(app, ui, &project, &marks, &targets);
                                    }
                                });
                            });
                            // The tempo lane is a row of its own: its read-out in the header column, its
                            // flags and tempo line over the time area.
                            if lane_on {
                                TopStrip::new(header.extent()).show(ui, |ui, _| {
                                    Stack::new().show(ui, |ui, _| tempolane::readout(app, ui, &project));
                                    Stack::new().fill_width().show(ui, |ui, _| tempolane::show(app, ui, &project));
                                });
                            }
                            // The scope stands inside the view, whose own takes − and = as zoom: the keys the
                            // tracks' focus holds are the playlist's first.
                            built_apart(|| Stack::new().sizing(Sizing::Fill).command_scope(SCOPE)).show(ui, |ui, cx| {
                            // Let TrackStack choose the rows to build, including any it needs for
                            // focus or measurement. Keep each lane only for this run of the stack
                            // so edits, previews and scrolling always use the current project.
                            let (session, project) = (&app.session, project.as_ref());
                            let datas: Vec<_> = clip_indices.iter().enumerate().map(|(track, indices)| {
                                LazyCell::new(move || clips::lane_data(session, project, revision, track, indices))
                            }).collect();
                            let lanes: Vec<_> = datas.iter().map(|data| LazyCell::new(move || (data.clips(), data.content(), data.has_lines()))).collect();
                            // Closures of a concrete type (no drop code), so the rows can borrow them for the data's own borrow.
                            let lines: Vec<_> = datas.iter().map(|data| move |id| data.line_of(id)).collect();
                            let hints: Vec<_> = datas.iter().map(|data| move |id| data.hint_of(id)).collect();
                            let source = Tracks::new(&infos).groups(&groups);
                            let columns = header.for_tracks(&infos);
                            // The place in the bars and beats of the signature in force there.
                            let spoken = |at: Tick, track: TrackId| {
                                let (tick, section) = (ticks(at), bars.at(ticks(at)));
                                let place = section.bar_of(tick).saturating_mul(section.len).saturating_add(section.offset(tick));
                                format!("track {}, {}", track.0 + 1, crate::readout::beat_place(place, section.beat, section.len))
                            };
                            let stack = built_apart(|| {
                                TrackStack::new("Tracks", &columns, &words)
                                    .fixed_header()
                                    // Keep the vertical scrollbar outside the editable clip lanes.
                                    .docked_bar()
                                    .tracks(&infos)
                                    .groups(&groups)
                                    .scroll(Bind::bound(&mut scroll))
                                    .cursor(Bind::bound(&mut cursor))
                                    .tooltip(tool_hint)
                                    .automation_key("playlist.tracks")
                            });
                            let stack = if has_cursor_track { stack.cursor_words(&spoken) } else { stack };
                            let stack = if std::mem::take(&mut app.playlist.focus_selection) {
                                stack.request_focus(craft::ui::runtime::focus::FocusRequest::Take)
                            } else {
                                stack
                            };
                            let out = stack.show_items(ui, &source, &mut |key, icx| {
                                if let Some(group) = TrackGroup::find(&groups, *key) {
                                    let id = tracks::group_at(&groups, *key).unwrap_or_default();
                                    return TrackRow::group(group, icx.cells().to_vec()).automation_key(format!("playlist.group{id}"));
                                }
                                let row = infos.iter().position(|track| track.id == *key).unwrap_or(0);
                                let (clips, content, has_lines) = &*lanes[row];
                                let lane = with_tool(ClipLane::new(clips), tool)
                                    .track(*key)
                                    .stretch_edges(&stretch_edges)
                                    .snap(Some(&targets))
                                    .selection(&selection)
                                    .panel_key(Some("playlist"))
                                    .clip_menu(ClipMenu::NameBand)
                                    // A fade's end follows the pointer, on a frame, not the grid (production's fades).
                                    .fade_snap(FadeSnap::Frames)
                                    .content(content.clone())
                                    .hints(&hints[row]);
                                // Keep the extreme levels of an automation curve clear of the next track.
                                let lane = if *has_lines { lane.lines(&lines[row], None).inset_lines(true) } else { lane };
                                // The lane's parts are the row's (the row draws the lane), so the row
                                // carries the tool's hint: a clip's menu arrow and handles say it too.
                                TrackRow::new(&infos[row], icx.cells().to_vec(), lane, false, false)
                                    .live_moves(true)
                                    .automation_key(format!("playlist.track{row}"))
                                    .tooltip(tool_hint)
                            });
                            // The tracks' rows as they were laid out, for the drop layer and the view's overlay:
                            // a group's header row takes no drop.
                            let area = out.response.rect;
                            let shown: Vec<TimelineRow> = out
                                .shown
                                .iter()
                                .filter(|row| TrackGroup::find(&groups, row.key).is_none())
                                .filter_map(|row| {
                                    let lane = row.cells.iter().find(|(column, _)| *column == LANE)?.1;
                                    let kind = infos.iter().find(|track| track.id == row.key).map_or(TrackKind::Audio, |track| track.kind);
                                    Some(TimelineRow::new(row.key, kind, row.rect, row.visible_rect, lane.left()))
                                })
                                .collect();
                            overlay.panes(area, shown.first().map_or(area.left() + header.extent(), |row| row.lane_left));
                            for event in &out.events {
                                if let CollectionEvent::Item(_, row) = event
                                    && let Some(band) = &row.marquee
                                {
                                    overlay.marquee((!row.marquee_ended).then(|| band.rect()));
                                }
                            }
                            // The layer lies over the panes: its drop target is its own rect.
                            let layer = TimelineDropLayer::new(&rule, area, &shown, &targets, &overlay).show_at(ui, area);
                            // A release goes to one run of the body.
                            if layer.drop.is_some() {
                                dropped = layer.drop;
                            }
                            rows=shown;
                            stack_out = Some(out);
                            // Taken once whichever run of the body takes it, after the tracks showed, so a paste
                            // reads the row under the pointer of this pass.
                            take_playlist_commands(cx, &mut fired);
                            });
                        });
                        app.playlist.view = view;
                    });
                });
            });
        },
    );
    (app.playlist.view, app.playlist.cursor, app.playlist.track_scroll) = (view, cursor, scroll);

    let grid = stack_out.as_ref().and_then(|out| {
        let row = out.shown.first()?;
        let lane = row.cells.iter().find(|(column, _)| *column == LANE)?.1;
        // Pointer shortcuts and cursor reveal use the lanes that can actually be reached.
        // A docked bar only takes space when the collection has enough rows to scroll.
        Some(out.response.rect.with_min_x(lane.left().max(row.visible_rect.left())).with_max_x(lane.right().min(row.visible_rect.right())))
    });
    let hovered = stack_out.as_ref().and_then(|out| out.hovered).filter(|key| TrackGroup::find(&groups, *key).is_none()).map(|track| track.0 as usize);
    let stack_response = stack_out.as_ref().map(|out| out.response.clone());
    app.playlist.quantize_grid = grid.zip(stack_response.as_ref()).map(|(rect, stack)| (stack.id, stack.layer_id, rect.intersect(ui.clip_rect())));
    // The playlist scope also routes its default chord to a hovered panel. A pointer
    // over the docked scrollbar may scroll the stack, but cannot target a clip lane.
    if let Some((id, layer, lanes)) = app.playlist.quantize_grid
        && !focus::is_focused(ui.ctx(), id)
        && stack_response.as_ref().is_some_and(|stack| ui.ctx().rect_contains_pointer(layer, stack.rect))
        && !ui.ctx().rect_contains_pointer(layer, lanes)
    {
        fired.retain(|action| !matches!(action, Fired::Own(PlaylistCommand::QuantizeSelected)));
    }
    if let Some((id, chord)) = app.playlist.quantize_key
        && keys::take_claimed(ui.ctx(), id, chord)
    {
        fired.push(Fired::Own(PlaylistCommand::QuantizeSelected));
    }
    if let Some(out) = stack_out {
        let handled = pointers::apply(app, ui, &project, &rows, &out);
        lane_events(app, &project, &groups, &rows, out, stretch_min, handled);
        pointers::carry(app, ui.ctx(), &rows);
    }
    if cursor_before != app.playlist.cursor {
        cursor_moved(app, &project, cursor_before, &*divisions, mods);
    }
    let ruler_response = ruler_out.as_ref().map(|ruler| ruler.playhead.response.clone());
    if let Some(ruler) = ruler_out {
        ruler_events(app, ui, ruler, &targets);
    }
    for command in fired {
        run(app, &project, command, hovered, &*divisions);
    }
    if app.playlist.cursor != cursor_before
        && let Some(grid) = grid
    {
        reveal_cell(&mut app.playlist, ui, grid, &*divisions, &Tracks::new(&infos).groups(&groups));
    }
    if let (Some(drop), Some((track, start, linked))) = (dropped, landing.get())
        && let Some((command, params)) = linked.map_or_else(|| drop.payload.on_playlist(track, start), |insert| drop.payload.on_mixer(insert))
    {
        app.exec(command, params);
    }
    if let Some((grid, stack)) = grid.zip(stack_response.as_ref()) {
        middle_drag(app, ui, &project, &rows, grid, stack.layer_id, end);
    }
    menus(app, ui, &project, stack_response.as_ref(), ruler_response.as_ref());
}

/// The middle button over the lanes pans the view; with Ctrl it makes the track it pressed on taller
/// or shorter, with Alt it zooms time (up zooms in). Only a press on the lanes themselves starts it.
fn middle_drag(app: &mut LoopcraftApp, ui: &Ui, project: &Project, rows: &[TimelineRow], grid: Rect, layer: egui::LayerId, end: Tick) {
    let Some(drag) = widgets::middle_drag(ui, "playlist.grid", grid.intersect(ui.clip_rect()), layer) else { return };
    let grabbed = egui::Id::unique("playlist.middle.track");
    if drag.started {
        // The track and its height where the press landed, and how far it was dragged with Ctrl held.
        let row = rows.iter().find(|row| row.visible.y_range().contains(drag.origin.y));
        let start = row.and_then(|row| project.tracks.get(row.track.0 as usize).map(|track| (row.track.0 as usize, track.height, 0.0_f32)));
        ui.ctx().data_mut(|d| d.insert_temp(grabbed, start));
    }
    let mut resize = 0.0_f32;
    for step in drag.moves {
        match step {
            widgets::MiddleMove::Height(dy) => resize += dy,
            widgets::MiddleMove::Time(dy) => {
                let view = &mut app.playlist.view;
                view.zoom_about_within(f64::from(widgets::drag_zoom(dy)), view.start, grid.width(), end);
            }
            widgets::MiddleMove::Pan(by) => {
                app.playlist.view.scroll_by(-by.x, end, grid.width());
                app.playlist.track_scroll.y = (app.playlist.track_scroll.y - f64::from(by.y)).max(0.0);
            }
        }
    }
    if resize != 0.0
        && let Some((track, from, dragged)) = ui.ctx().data(|d| d.get_temp::<Option<(usize, f32, f32)>>(grabbed)).flatten()
    {
        let dragged = dragged + resize;
        ui.ctx().data_mut(|d| d.insert_temp(grabbed, Some((track, from, dragged))));
        let params = json!({"track": track, "height": from * widgets::drag_zoom(dragged), "drag": format!("trackHeight.middle#{}", drag.key)});
        app.exec("playlist.trackHeight", params);
    }
}

/// Hands each track's event to the header and lane hosts and each group header row's to the
/// group's, and takes the stack's menu requests. The cell cursor's keys are the grid's commands
/// ([`PlaylistCommand`]).
fn lane_events(
    app: &mut LoopcraftApp,
    project: &Project,
    groups: &[TrackGroup<'_>],
    rows: &[TimelineRow],
    out: CollectionResponse<TrackId, craft::timeline::ui::stack::TrackEvent>,
    stretch_min: u32,
    handled: bool,
) {
    for event in out.events {
        match event {
            CollectionEvent::Item(key, event) => match tracks::group_at(groups, key) {
                Some(group) => {
                    if let Some(action) = event.group {
                        tracks::group_event(app, project, group, action);
                    }
                }
                None => {
                    let row = key.0 as usize;
                    tracks::events(app, project, &event, row);
                    if !handled {
                        clips::events(app, project, &event, row, stretch_min, rows, &out.response.ctx);
                    }
                }
            },
            CollectionEvent::Toggle(edit) => tracks::toggled(app, project, groups, &edit),
            CollectionEvent::ContextMenu(request) => {
                let at = request.pointer.unwrap_or(request.at);
                if let Some(group) = tracks::group_at(groups, request.key) {
                    app.playlist.group_menu = Some(GroupMenu { group, at: Rect::from_min_size(at, Vec2::ZERO) });
                    continue;
                }
                app.playlist.track_menu = Some(TrackMenu { track: request.key.0 as usize, at: Rect::from_min_size(at, Vec2::ZERO), colour: false });
            }
            _ => {}
        }
    }
}

/// Follow keyboard navigation just far enough to show the whole cell. Use the stack's
/// display order and sizes so folded groups and variable track heights count as drawn.
fn reveal_cell(list: &mut View, ui: &Ui, grid: Rect, divisions: &dyn TimeDivisions, rows: &Tracks<'_>) {
    if !grid.is_positive() {
        return;
    }
    let env = Env::of(ui);
    let (tick, track) = list.cursor;
    let span = list.view.time_at(grid.width(), 0.0) - list.view.start;
    let end = tick + divisions.cell_at(tick).duration;
    list.view.start = list.view.start.max(end - span).min(tick).max(Tick::ZERO);
    let sizes = TrackSizes::of(&env.tokens);
    let mut top = 0.0;
    for i in 0..rows.len() {
        let key = rows.key(i);
        let height = rows.tracks.get(key.0 as usize).filter(|row| row.id == key).map_or(sizes.least, |row| sizes.height_of(row));
        if key == track {
            list.track_scroll.y = list.track_scroll.y.max(f64::from(top + height - grid.height())).min(f64::from(top));
            break;
        }
        top += height;
    }
    ui.ctx().request_repaint();
}

/// The cell cursor moved from `before` by a key: with Shift it selects the clips between where the
/// selection began and where it stands; without, a selection made that way lets go.
fn cursor_moved(app: &mut LoopcraftApp, project: &Project, before: (Tick, TrackId), divisions: &dyn TimeDivisions, mods: Mods) {
    let (tick, track) = (ticks(app.playlist.cursor.0), app.playlist.cursor.1.0 as usize);
    if mods.shift {
        let from = *app.playlist.anchor.get_or_insert((ticks(before.0), before.1.0 as usize));
        let cell = ticks(divisions.cell_at(app.playlist.cursor.0).duration).max(1);
        let (first, last, rows) = (from.0.min(tick), from.0.max(tick).saturating_add(cell), from.1.min(track)..=from.1.max(track));
        // (Only what is in sight: a folded group's clips stay out of it.)
        let inside = project
            .clips
            .iter()
            .enumerate()
            .filter(|(_, c)| !c.frozen_original() && rows.contains(&c.track) && tracks::in_sight(project, c.track) && c.start < last && c.end() > first);
        app.playlist.selected = loopcraft_engine::workspace::grouped(project, inside.map(|(i, _)| i).collect(), true);
    } else if app.playlist.anchor.take().is_some() {
        app.playlist.selected.clear();
    }
}

/// The ruler's sweeps, clicks, scrub and right-click.
fn ruler_events(app: &mut LoopcraftApp, ui: &Ui, ruler: TimelineRulerResponse, targets: &SnapTargets) {
    // A plain press scrubs, to the grid line at or before the pointer.
    if let Some(t) = ruler.playhead.events.value() {
        app.exec("transport.seek", json!({"tick": ticks(snap_floor(targets, *t))}));
    }
    if let Some(range) = ruler.work_area.as_ref().and_then(|event| event.value()) {
        let (from, to) = (ticks(range.start), ticks(range.end()));
        // A sweep that has not left its start sets nothing.
        if from != to {
            app.exec("transport.loop", json!({"start": from.min(to), "end": from.max(to)}));
        }
    }
    let swept = ruler.in_out.as_ref().and_then(|event| event.value()).filter(|band| band.grab == RangeGrab::Sweep).map(|band| band.range);
    if let Some(range) = swept {
        let (from, to) = (ticks(range.start), ticks(range.end()));
        if from != to {
            app.exec("playlist.selectTime", json!({"start": from.min(to), "end": from.max(to)}));
        }
    }
    match ruler.sweep_click {
        Some((RulerSpan::WorkArea, _)) => drop(app.exec("transport.clearLoop", json!({}))),
        Some((RulerSpan::InOut, _)) => drop(app.exec("playlist.selectTime", json!({}))),
        _ => {}
    }
    // A right-click on the selected time opens its menu; anywhere else it drops a marker.
    if let Some(t) = ruler.context {
        let tick = ticks(t);
        let on_time = app.session.view.arrange.time.is_some_and(|(from, to)| tick >= from && tick < to);
        if on_time {
            let rect = ruler.playhead.response.rect;
            app.playlist.time_menu = Some(craft::ui::runtime::pointer::hover_point_in(ui.ctx(), rect).unwrap_or(rect.center()));
        } else {
            app.exec("marker.add", json!({"tick": ticks(snap_floor(targets, t))}));
        }
    }
}

/// Runs a command the panel's scope took. `hovered` is the row under the pointer; a grid step is
/// the cell of `divisions` at the cursor.
fn run(app: &mut LoopcraftApp, project: &Project, command: Fired, hovered: Option<usize>, divisions: &dyn TimeDivisions) {
    let group = app.playlist.selected.clone();
    let has_time = app.session.view.arrange.time.is_some();
    let cursor_track = app.playlist.cursor.1.0 as usize;
    let playhead = app.transport.tick as u32;
    match command {
        // Only what is in sight: a folded group's clips stay out of the selection.
        Fired::Edit(EditCommands::SelectAll) => app.playlist.selected = (0..project.clips.len()).filter(|clip| clip_in_sight(project, *clip)).collect(),
        // (The Delete key on the grid is the grid's own, `playlist.cursorDelete`.)
        Fired::Edit(EditCommands::Delete) => {
            app.playlist.selected.clear();
            if !group.is_empty() {
                app.exec("playlist.removeClips", json!({"clips": group, "inSight": true}));
            } else if has_time {
                app.time_command("playlist.deleteTime");
            }
        }
        Fired::Edit(edit @ (EditCommands::Cut | EditCommands::Copy)) => {
            let (clips, of_time) = if edit == EditCommands::Cut { ("cut", "cut") } else { ("copy", "copy") };
            if !group.is_empty() {
                app.exec(&format!("playlist.{clips}Clips"), json!({"clips": group, "inSight": true}));
            } else if has_time {
                app.time_command(&format!("playlist.{of_time}Time"));
            }
        }
        // The clips land at the playhead, the topmost of them on the topmost selected clip's track,
        // else on the one under the pointer, else the cursor's.
        Fired::Edit(EditCommands::Paste) => {
            let top = group.iter().filter_map(|i| project.clips.get(*i)).map(|c| c.track).min();
            let track = top.or(hovered).unwrap_or(cursor_track);
            app.clip_command("playlist.pasteClips", json!({"at": app.transport.tick, "track": track, "inSight": true}));
        }
        Fired::Edit(_) => {}
        Fired::App(taken) => app.run_fired(&taken),
        // The copies follow the span the selection covers, and take the selection.
        Fired::Own(PlaylistCommand::SelectSpan) => {
            let (start, end) = app.playlist.span;
            app.exec("playlist.selectSpan", json!({"clips":group,"start":start,"end":end,"inSight":true}));
        }
        Fired::Own(PlaylistCommand::QuantizeSelected) if !group.is_empty() => {
            app.clip_command(QUANTIZE, json!({"clips":group,"zoom":app.playlist.px_per_tick()}));
        }
        Fired::Own(PlaylistCommand::DuplicateSelected) if !group.is_empty() => {
            drop(app.clip_command("playlist.duplicateClips", json!({"clips": group, "inSight": true})));
        }
        Fired::Own(PlaylistCommand::CrossfadeSelected) if !group.is_empty() => drop(app.clip_command("playlist.crossfade", crossing(&group))),
        Fired::Own(PlaylistCommand::SplitSelected) if !group.is_empty() => {
            drop(app.clip_command("playlist.split", json!({"clips": group, "tick": playhead, "inSight": true})));
        }
        Fired::Own(PlaylistCommand::PasteTimeHere) => app.time_command("playlist.pasteTime"),
        Fired::Own(own) => {
            let Some((id, by_bar)) = own.on_grid() else { return };
            // A grid step is the cell at the cursor, in the signature in force there; a grid of
            // single ticks (snap off) steps by the beat there.
            let bars = project.bars();
            let section = bars.at(ticks(app.playlist.cursor.0));
            let step = match ticks(divisions.cell_at(app.playlist.cursor.0).duration) {
                0 | 1 => section.beat,
                cell => cell,
            };
            app.grid_command(id, if by_bar { section.len } else { step });
        }
    }
}

/// The open track, group, clip and time menus, each hung from what it opened over and let go of
/// when it closes.
fn menus(app: &mut LoopcraftApp, ui: &mut Ui, project: &Project, stack: Option<&Response>, ruler: Option<&Response>) {
    if let (Some(menu), Some(opener)) = (app.playlist.track_menu, stack) {
        let mut open = true;
        let shown = Menu::context("Track", opener)
            .automation_key(format!("playlist.track{}.menu", menu.track))
            .anchor(Anchor::Rect(menu.at))
            .open(Bind::bound(&mut open))
            .show(ui, |ui, _| tracks::menu(app, ui, project, menu.track));
        if !open || shown.output.closed.is_some() {
            app.playlist.track_menu = None;
        }
    }
    if let (Some(menu), Some(opener)) = (app.playlist.group_menu, stack) {
        let mut open = true;
        let shown = Menu::context("Track group", opener)
            .automation_key(format!("playlist.group{}.menu", menu.group))
            .anchor(Anchor::Rect(menu.at))
            .open(Bind::bound(&mut open))
            .show(ui, |ui, _| tracks::group_menu(app, ui, project, menu.group));
        if !open || shown.output.closed.is_some() {
            app.playlist.group_menu = None;
        }
    }
    if let (Some(menu), Some(opener)) = (app.playlist.clip_menu, stack) {
        let mut open = true;
        let shown = Menu::context("Clip", opener)
            .automation_key("playlist.menu")
            .anchor(Anchor::Rect(menu.rect))
            .open(Bind::bound(&mut open))
            .show(ui, |ui, _| clips::menu(app, ui, project, menu.clip, menu.at));
        if !open || shown.output.closed.is_some() {
            app.playlist.clip_menu = None;
        }
    }
    if let (Some(point), Some(opener)) = (app.playlist.time_menu, ruler) {
        let rows: Vec<MenuRow<&'static str>> = TIME_MENU
            .iter()
            .map(|(label, command)| match *label {
                "" => MenuRow::Entry(Entry::separator()),
                label => MenuRow::Entry(Entry::new(*command, label).key(crate::widgets::menu_id(label))),
            })
            .collect();
        let mut open = true;
        let shown = Menu::context("Selected time", opener)
            .automation_key("playlist.ruler.menu")
            .anchor(Anchor::Point(point))
            .open(Bind::bound(&mut open))
            .show(ui, |ui, _| menu_rows(ui, &rows));
        if !open || shown.output.closed.is_some() {
            app.playlist.time_menu = None;
        }
        if let Some(command) = shown.inner.flatten() {
            app.playlist.time_menu = None;
            app.time_command(command);
        }
    }
}

#[cfg(test)]
mod tests {
    use egui::{Modifiers, Pos2, vec2};
    use loopcraft_engine::Session;
    use loopcraft_project::FadeCurve;

    use super::*;
    use crate::rig::Rig;

    /// The automation key of clip `i`: the lane keys a clip `<panel>.clip.<id>` under its
    /// `panel_key`, and the clip's id is its index.
    fn clip_key(i: usize) -> String {
        format!("playlist.clip.{i}")
    }

    /// A key pressed with `modifiers` held (`"shift"`, `"ctrl"`, `"alt"`).
    fn press(rig: &mut Rig, key: &str, modifiers: &[&str]) {
        let mut params = json!({"key": key});
        for held in modifiers {
            params[*held] = json!(true);
        }
        rig.send("ui.key", params);
    }

    /// A drag from `from` by `by` with `modifiers` held.
    fn drag_with(rig: &mut Rig, from: Pos2, by: Vec2, modifiers: &[&str]) {
        let mut params = json!({"from": [from.x, from.y], "to": [from.x + by.x, from.y + by.y]});
        for held in modifiers {
            params[*held] = json!(true);
        }
        rig.send("ui.drag", params);
    }

    /// Types `value` into the hosted dialog's number field `field`.
    fn type_into(rig: &mut Rig, field: &str, value: f64) {
        let key = format!("piano.dialog.{field}");
        assert!(rig.has(&key), "no '{key}' in the dialog: {:?}", rig.keys("piano.dialog"));
        rig.click(&key);
        press(rig, "A", &["ctrl"]);
        rig.text(&value.to_string());
        // Tab leaves the field with its value; Enter would also be the dialog's OK.
        rig.key("Tab");
    }

    /// The control `key`, which must be on screen.
    fn on_screen(rig: &Rig, key: &str) -> Rect {
        assert!(rig.has(key), "no '{key}' on screen: {:?}", rig.keys("playlist."));
        rig.rect(key)
    }

    fn clips(rig: &Rig) -> Vec<(usize, u32, u32, u32)> {
        rig.app().session.project.clips.iter().map(|c| (c.track, c.start, c.len, c.offset)).collect()
    }

    /// Clicks the first track's lane at song position `tick` (the Draw tool places there), and
    /// gives where the last clip starts.
    fn draw_at(rig: &mut Rig, tick: f32) -> Option<u32> {
        let (grid, y) = (on_screen(rig, "playlist.grid"), on_screen(rig, "playlist.track0.name").center().y);
        let from = ticks(rig.app().playlist.view.start) as f32;
        rig.click_at(Pos2::new(grid.left() + (tick - from) * rig.app().playlist.px_per_tick() + 1.0, y), json!({}));
        rig.app().session.project.clips.last().map(|c| c.start)
    }

    /// An eight-bar tune placed twice, the second time trimmed by two bars on the left: a double-click
    /// on its third bar opens the piano roll at the tune's fifth bar, or at its first with the
    /// preference off. Neither clip changes and nothing is added to undo.
    #[test]
    fn a_double_clicked_pattern_clip_opens_the_piano_roll_at_the_bar_clicked() {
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
            let (clip, bar_px) = (rig.rect(&clip_key(1)), rig.app().playlist.px_per_tick() * bar as f32);
            rig.click_at(Pos2::new(clip.left() + 2.5 * bar_px, clip.center().y), json!({"double": true}));
            assert!(rig.app().session.view.piano_roll, "{}", rig.app().status);
            rig.app().piano.scroll()
        };
        assert_eq!(open(&mut rig, true), (4 * bar) as f32, "the fifth bar of the tune");
        // A row of the picker opens the piano roll where it already is.
        crate::tests_journeys::panel_row(&mut rig, "pianoRoll", "close");
        rig.double_click("playlist.pattern0");
        assert_eq!(rig.app().piano.scroll(), (4 * bar) as f32);
        crate::tests_journeys::panel_row(&mut rig, "pianoRoll", "close");
        assert_eq!(open(&mut rig, false), 0.0, "the first bar");
        let app = rig.app();
        assert_eq!((&app.session.project.clips, app.session.history().0.len()), (&clips, undo));
    }

    /// Opened while the pattern plays near its start, the clicked bar stays in view as it goes on.
    #[test]
    fn the_clicked_bar_stays_in_view_while_the_pattern_plays() {
        let mut rig = Rig::with(Session::default(), 0.1);
        let bar = rig.app().session.project.bar_ticks();
        rig.run("note.add", json!({"start": 7 * bar, "len": bar / 2, "key": 64}));
        rig.run("playlist.addClip", json!({"pattern": 0, "track": 0, "start": 0, "len": 6 * bar}));
        rig.run("playlist.setClip", json!({"clip": 0, "offset": 2 * bar}));
        rig.run("options.set", json!({"piano_roll_at_click": true, "always_piano_roll": true}));
        let app = rig.h.state_mut();
        (app.session.song_mode, app.session.record.auto_scroll) = (false, true);
        app.exec("transport.play", json!({}));
        let (clip, bar_px) = (rig.rect(&clip_key(0)), rig.app().playlist.px_per_tick() * bar as f32);
        rig.click_at(Pos2::new(clip.left() + 2.5 * bar_px, clip.center().y), json!({"double": true}));
        for _ in 0..10 {
            rig.h.state_mut().session.with_renderer(|r| (0..4).for_each(|_| r.render(&mut vec![0.0; 1024])));
            rig.frames(1);
        }
        let app = rig.app();
        assert!(app.transport.playing && app.transport.tick > 0.0, "{}", app.transport.tick);
        assert_eq!(app.piano.scroll(), (4 * bar) as f32, "the fifth bar of the pattern");
        // Stopped and played again with the editor closed, it follows the new playhead once reopened.
        crate::tests_journeys::panel_row(&mut rig, "pianoRoll", "close");
        rig.run("transport.stop", json!({}));
        rig.frames(1);
        rig.run("transport.play", json!({}));
        rig.frames(1);
        rig.double_click("playlist.pattern0");
        rig.frames(2);
        assert!(rig.app().session.view.piano_roll && rig.app().piano.scroll() < bar as f32, "{}", rig.app().piano.scroll());
    }

    #[test]
    fn clicked_bar_at_extreme_clip_offset_stays_within_the_ruler() {
        let mut rig = Rig::with(Session::default(), 0.1);
        rig.run("note.add", json!({"start": 0, "len": 96, "key": 64}));
        rig.run("playlist.addClip", json!({"pattern": 0, "track": 0, "start": 0, "len": MAX_TICK}));
        rig.run("playlist.setClip", json!({"clip": 0, "offset": MAX_TICK}));
        rig.run("options.set", json!({"piano_roll_at_click": true, "always_piano_roll": true}));
        rig.h.state_mut().playlist.view.start = at(MAX_TICK - 2048);
        rig.frames(2);
        let visible = rig.rect(&clip_key(0)).intersect(rig.rect("playlist.grid"));
        assert!(visible.is_positive());
        rig.click_at(visible.center(), json!({"double": true}));
        assert!(rig.has("piano"));
        let bar = rig.app().session.project.bar_ticks();
        assert_eq!(rig.app().piano.scroll(), (MAX_TICK / bar * bar) as f32);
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
        type_into(&mut rig, "semitones", 2.0);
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
        type_into(&mut rig, "semitones", 1.0);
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
        type_into(&mut rig, "semitones", 1.0);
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
            press(&mut rig, "A", &["ctrl"]);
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
            type_into(&mut rig, "semitones", 1.0);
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
            type_into(&mut rig, "semitones", 1.0);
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
            rig.h.get_by_role_and_label(Role::ListItem, name).accesskit_node().description().is_some_and(|d| d.starts_with("Placed"))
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

    #[test]
    fn the_playlist_grid_shows_the_active_tools_pointer() {
        let mut rig = Rig::with(Session::default(), 1.0 / 60.0);
        let mut hover = |tool: &str| {
            rig.click(&format!("playlist.tool.{tool}"));
            rig.send("ui.move", json!({"id": "playlist.grid"}));
            rig.h.output().platform_output.cursor_image.clone()
        };
        let draw = hover("draw").expect("the pencil reaches the window");
        let paint = hover("paint").expect("the brush reaches the window");
        assert_ne!(draw.rgba, paint.rgba, "the pointer changes with the tool");
        assert!(hover("select").is_none(), "Select clears the tool glyph");
        assert_eq!(rig.h.output().platform_output.cursor_icon, egui::CursorIcon::Crosshair);
    }

    /// The track menu mutes and unmutes every clip on its track in one undo step, apart from the
    /// track's own mute, other tracks' clips and the originals a freeze keeps muted.
    #[test]
    fn the_track_menu_mutes_and_unmutes_all_its_clips() {
        let mut rig = crate::rig::Rig::with(Session::default(), 1.0 / 60.0);
        for (track, start) in [(1, 0), (1, 384), (0, 0), (1, 768), (1, 1152), (3, 0)] {
            rig.run("playlist.addClip", json!({"track": track, "start": start}));
        }
        rig.run("playlist.muteClips", json!({"clips": [1, 2, 3], "muted": true}));
        // A clip group reaching other tracks (and, once frozen, a hidden original) gives the menu no reach past its track.
        rig.run("playlist.group", json!({"clips": [1, 2, 3, 5]}));
        assert!(loopcraft_engine::workspace::groups_on());
        let muted = |rig: &crate::rig::Rig| rig.app().session.project.clips.iter().map(|c| c.muted).collect::<Vec<_>>();
        let pick = |rig: &mut crate::rig::Rig, track: usize, item: &str| {
            let name = rig.rect(&format!("playlist.track{track}.name")).center();
            rig.pick(name, &format!("playlist.track{track}.menu"), item);
        };
        let mixed = muted(&rig);
        let steps = rig.app().session.history().0.len();
        pick(&mut rig, 1, "unmuteClips");
        assert_eq!(muted(&rig), [false, false, true, false, false, false], "the other tracks' clips keep their mutes");
        assert!(!rig.app().session.project.tracks[1].muted, "the track's own mute stays off");
        pick(&mut rig, 1, "muteClips");
        assert_eq!(muted(&rig), [true, true, true, true, true, false]);
        assert_eq!(rig.app().session.history().0.len(), steps + 2, "one undo step each");
        rig.run("edit.undo", json!({}));
        rig.run("edit.undo", json!({}));
        assert_eq!(muted(&rig), mixed);

        // An empty track offers neither.
        let empty = rig.rect("playlist.track2.name").center();
        rig.click_at(empty, json!({"button":"secondary"}));
        for item in ["muteClips", "unmuteClips"] {
            let tree = rig.tree();
            let id = format!("playlist.track2.menu.{item}");
            assert!(tree.find_key(&id).into_iter().any(|node| tree.is_disabled_key(node)), "{id} should be disabled");
        }
        let disabled = rig.rect("playlist.track2.menu.unmuteClips").center();
        rig.click_at(disabled, json!({}));
        assert_eq!(rig.app().session.history().0.len(), steps, "{}", rig.app().status);
        if rig.has("playlist.track2.menu.unmuteClips") {
            rig.key("Escape");
        }

        // Frozen: the originals stay muted behind the render until Unfreeze brings them back.
        for clip in [0, 1] {
            std::sync::Arc::make_mut(&mut rig.h.state_mut().session.project).clips[clip].audio.frozen = 99;
        }
        pick(&mut rig, 1, "unmuteClips");
        assert_eq!(muted(&rig), [false, true, true, false, false, false], "the original grouped with a shown clip stays muted");
        pick(&mut rig, 1, "muteClips");
        assert_eq!(muted(&rig), [false, true, true, true, true, false]);
        pick(&mut rig, 1, "unfreeze");
        let clips = &rig.app().session.project.clips;
        assert!(clips[..2].iter().all(|c| !c.muted && c.audio.frozen == 0), "{}", rig.app().status);
    }

    /// The originals behind a frozen track are out of Select all's reach and under no pointer.
    #[test]
    fn select_all_and_a_right_click_pass_a_frozen_tracks_originals_by() {
        let mut rig = Rig::with(Session::default(), 1.0 / 60.0);
        for track in [0, 1] {
            rig.run("playlist.addClip", json!({"track": track, "start": 0}));
        }
        let hidden = rig.rect("playlist.clip.0").center();
        let original = &mut std::sync::Arc::make_mut(&mut rig.h.state_mut().session.project).clips[0];
        (original.muted, original.audio.frozen) = (true, 99);
        rig.send("ui.move", json!({"x": hidden.x, "y": hidden.y}));
        assert!(!rig.has("playlist.clip.0"));
        rig.h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::A);
        rig.frames(2);
        assert_eq!(rig.app().playlist.selected, [1]);
        rig.h.state_mut().playlist.selected.clear();
        rig.click_at(hidden, json!({"button": "secondary"}));
        assert_eq!(rig.app().session.project.clips.len(), 2, "nothing is shown there to delete");
    }

    #[test]
    fn playlist_headers_and_clip_lanes_follow_changes_without_a_new_revision() {
        let mut session = Session::default();
        session.execute("playlist.addClip", &json!({"track": 0, "start": 0, "len": 384})).unwrap();
        let mut rig = Rig::with(session, 1.0 / 60.0);
        let revision = rig.app().session.revision;
        let arm = "playlist.track1.arm";
        let armed = |rig: &Rig| {
            let tree = rig.tree();
            tree.find_key(arm).into_iter().find_map(|node| tree.toggled_of(node))
        };
        let in_lane = |rig: &Rig, track| on_screen(rig, &format!("playlist.track{track}")).contains(on_screen(rig, "playlist.clip.0").center());
        assert!(in_lane(&rig, 0));
        assert_eq!(armed(&rig), Some(craft::behavior::Mixed::Same(false)));
        rig.click(arm);
        assert_eq!(armed(&rig), Some(craft::behavior::Mixed::Same(true)));

        // A replacement with the same edit counter can have different names and clip locations.
        let project = Arc::make_mut(&mut rig.h.state_mut().session.project);
        project.tracks[1].name = "Strings".into();
        project.clips[0].track = 1;
        rig.frames(3);
        assert_eq!(rig.app().session.revision, revision);
        let tree = rig.tree();
        assert!(tree.find_key("playlist.track1.name").into_iter().any(|node| tree.name_of(node) == Some("Strings")));
        assert!(in_lane(&rig, 1));
    }

    #[test]
    fn newly_visible_lanes_follow_edits_and_preserve_clip_selection() {
        let mut session = Session::default();
        session.view.arrange.tool = Tool::Select;
        let last = session.project.tracks.len() - 1;
        for track in [0, last] {
            session.execute("playlist.addClip", &json!({"track": track, "start": 0, "len": 384})).unwrap();
        }
        let mut rig = Rig::with(session, 1.0 / 60.0);
        let scroll = |rig: &mut Rig, y| {
            rig.h.state_mut().playlist.track_scroll.y = y;
            rig.frames(3);
        };
        let first = on_screen(&rig, "playlist.clip.0");
        assert!(!rig.has("playlist.clip.1"));
        scroll(&mut rig, 1_000_000.0);
        assert!(on_screen(&rig, "playlist.grid").contains(on_screen(&rig, "playlist.clip.1").center()));
        rig.click("playlist.clip.1");
        assert_eq!(rig.app().playlist.selected, [1]);
        scroll(&mut rig, 0.0);
        assert_eq!(rig.app().playlist.selected, [1]);
        rig.run("playlist.setClip", json!({"clip": 1, "len": 192}));
        scroll(&mut rig, 1_000_000.0);
        assert!(on_screen(&rig, "playlist.clip.1").width() < first.width());
    }

    #[test]
    fn paging_the_playlist_keeps_focus_on_the_cursor_that_places_the_clip() {
        let mut rig = Rig::with(Session::default(), 1.0 / 60.0);
        rig.run("file.newFromTemplate", json!({"template": "basic"}));
        rig.run("view.playlist", json!({"open": true}));
        rig.send("ui.focus", json!({"id": "playlist.tracks"}));
        let before = clips(&rig);
        let start = rig.app().playlist.cursor;
        let spoken = rig.value("playlist.tracks").unwrap();
        for key in ["PageDown", "PageDown", "ArrowDown"] {
            rig.key(key);
            assert_eq!(rig.focused().as_deref(), Some("playlist.tracks"), "{key} leaves the cursor's spoken position in focus");
        }
        let (at, track) = rig.app().playlist.cursor;
        assert_eq!(at, start.0);
        assert!(track.0 > start.1.0 + 1, "paging goes beyond a single row");
        assert_ne!(rig.value("playlist.tracks").unwrap(), spoken);
        assert_eq!(clips(&rig), before, "navigation alone leaves the song untouched");
        rig.key("Enter");
        let placed = clips(&rig);
        assert_eq!(placed.len(), before.len() + 1);
        assert_eq!(placed.last().map(|clip| (clip.0, clip.1)), Some((track.0 as usize, ticks(at))));
        rig.run("edit.undo", json!({}));
        assert_eq!(clips(&rig), before);
    }

    #[test]
    fn scrolling_the_track_rail_with_draw_active_leaves_clips_untouched() {
        let mut rig = Rig::with(Session::default(), 1.0 / 60.0);
        rig.click("playlist.tool.draw");
        let before = clips(&rig);
        let tracks = on_screen(&rig, "playlist.tracks");
        let rail = |fraction: f32| Pos2::new(tracks.right() - 1.0, tracks.top() + tracks.height() * fraction);
        let start = rig.app().playlist.track_scroll.y;
        rig.drag(rail(0.25), rail(0.75));
        let down = rig.app().playlist.track_scroll.y;
        assert!(down > start, "dragging the thumb should reveal lower tracks");
        assert_eq!(clips(&rig), before);
        rig.click_at(rail(0.1), json!({}));
        assert!(rig.app().playlist.track_scroll.y < down, "pressing the rail above the thumb should page up");
        assert_eq!(clips(&rig), before);
    }

    /// Guards the playlist's grid being its own snap while it has one, and the toolbar's (as that
    /// changes) while it follows Main; the piano roll's own snap is not the playlist's.
    #[test]
    fn the_playlist_snaps_to_its_own_grid_or_follows_the_toolbar() {
        let mut session = Session::default();
        session.view.browser = false;
        (session.view.snap, session.view.piano.snap) = (Snap::Bar, Some(Snap::Step));
        let mut rig = Rig::with(session, 1.0 / 60.0);
        // (Positions where the nearest grid line and the one before agree.)
        assert_eq!(draw_at(&mut rig, 411.0), Some(384));
        // A grid of its own (the picker and its command share an id), then Main, which follows the toolbar.
        on_screen(&rig, "playlist.snap");
        rig.run("playlist.snap", json!({"snap": "beat"}));
        assert_eq!(rig.app().session.view.arrange.snap, Some(Snap::Beat));
        assert_eq!(draw_at(&mut rig, 1640.0), Some(1632));
        rig.run("playlist.snap", json!({"snap": null}));
        rig.h.state_mut().session.view.snap = Snap::Step;
        rig.frames(2);
        assert_eq!((rig.app().session.view.arrange.snap, draw_at(&mut rig, 2330.0)), (None, Some(2328)));
        rig.h.state_mut().session.view.snap = Snap::Auto;
        // Line starts on beats, expands to bars and narrows to half steps.
        for (ppt, tick, start) in [(0.165, 3000, 2976), (0.05, 4000, 3840), (1.0, 5010, 5004)] {
            rig.h.state_mut().playlist.view = TimeView::new(at(tick - 200), ppt / grid::tick(1.0).seconds());
            rig.frames(3);
            assert_eq!(draw_at(&mut rig, tick as f32), Some(start), "at {ppt} points a tick");
        }
    }

    #[test]
    fn the_clip_menu_makes_only_the_chosen_automation_clip_unique() {
        let mut session = Session::default();
        session.view.browser = false;
        let curve = json!({"target": {"type": "insert-volume", "insert": 1}, "place": true, "points": [[0, 0.0], [384, 1.0]]});
        session.execute("automation.add", &curve).unwrap();
        let track = session.project.clips[0].track;
        session.execute("playlist.addClip", &json!({"automation": 0, "track": track, "start": 768, "len": 384})).unwrap();
        let mut rig = Rig::with(session, 1.0 / 60.0);
        let before = rig.app().session.project.clone();
        rig.click("playlist.clip.1.menu");
        rig.click("playlist.menu.unique");
        let after = &rig.app().session.project;
        assert_eq!(after.clips[0], before.clips[0]);
        assert_ne!(after.clips[1].source, before.clips[1].source);
        let ClipSource::Automation { index } = after.clips[1].source else { panic!("the copy must still play a curve") };
        assert_eq!(after.automation[index].points, before.automation[0].points);
        rig.run("edit.undo", json!({}));
        assert_eq!(rig.app().session.project, before);
    }

    #[test]
    fn the_clip_menu_remembers_the_off_grid_slice_and_quantizes_on_the_zoomed_grid() {
        let mut session = Session::default();
        session.view.browser = false;
        session.view.snap = Snap::Bar;
        session.view.arrange.snap = Some(Snap::Auto);
        let mut rig = Rig::with(session, 1.0 / 60.0);
        rig.run("playlist.addClip", json!({"track": 0, "start": 17, "len": 384}));
        rig.h.state_mut().playlist.view = TimeView::new(Tick::ZERO, 1.0 / grid::tick(1.0).seconds());
        rig.frames(3);
        let point = Pos2::new(rig.rect("playlist.grid").left() + 79.0, rig.rect("playlist.clip.0").center().y);
        let before = rig.app().session.project.clone();
        rig.click_at(point, json!({"button": "secondary", "alt": true}));
        rig.click("playlist.menu.slice");
        let mut spans: Vec<_> = rig.app().session.project.clips.iter().map(|clip| (clip.start, clip.len)).collect();
        spans.sort_unstable();
        assert_eq!(spans, [(17, 62), (79, 322)]);
        rig.run("edit.undo", json!({}));
        assert_eq!(rig.app().session.project, before);
        // Quantize uses the playlist's Line grid at the current zoom, even when
        // the toolbar is set to bars and Alt opened the menu.
        rig.click_at(point, json!({"button": "secondary", "alt": true}));
        rig.click("playlist.menu.quantize");
        assert_eq!(rig.app().session.project.clips[0].start, 12);
    }

    #[test]
    fn quantize_follows_its_bound_key_on_the_focused_grid_and_under_the_pointer() {
        use egui::Key;
        let mut rig = Rig::with(Session::default(), 1.0 / 60.0);
        for (track, start) in [(0, 22), (1, 50)] {
            rig.run("playlist.addClip", json!({"track": track, "start": start}));
        }
        rig.run("playlist.snap", json!({"snap": "step"}));
        rig.run("options.shortcut", json!({"command": QUANTIZE, "shortcut": "Q"}));
        rig.send("ui.focus", json!({"id": "playlist.tracks"}));
        rig.frames(3);
        rig.send("ui.move", json!({"x": 1.0, "y": 1.0}));
        assert_eq!(rig.focused().as_deref(), Some("playlist.tracks"));
        assert!(!rig.rect("playlist.grid").contains(rig.h.ctx.pointer_hover_pos().unwrap()));
        let chord = |rig: &mut Rig, modifiers, key| {
            rig.h.key_press_modifiers(modifiers, key);
            rig.frames(8);
        };
        let starts = |rig: &Rig| rig.app().session.project.clips.iter().map(|c| c.start).collect::<Vec<_>>();
        for key in [Key::ArrowRight, Key::ArrowRight, Key::ArrowDown] {
            chord(&mut rig, Modifiers::SHIFT, key);
        }
        assert_eq!(rig.app().playlist.selected, [0, 1]);
        chord(&mut rig, Modifiers::SHIFT, Key::Q);
        assert_eq!(starts(&rig), [22, 50], "Shift+Q is no longer quantize's");
        for (binding, modifiers, key) in [("Q", Modifiers::NONE, Key::Q), ("Alt+Right", Modifiers::ALT, Key::ArrowRight), ("F6", Modifiers::NONE, Key::F6)] {
            rig.run("options.shortcut", json!({"command": QUANTIZE, "shortcut": binding}));
            chord(&mut rig, modifiers, key);
            assert_eq!(starts(&rig), [24, 48], "{binding} on the focused grid");
            rig.run("edit.undo", json!({}));
            rig.h.state_mut().playlist.selected = vec![0, 1];
        }
        // Under the pointer too, and the default comes back with a reset.
        rig.send("ui.focus", json!({"id": "transport.play"}));
        let over = rig.rect("playlist.grid").center();
        rig.send("ui.move", json!({"x": over.x, "y": over.y}));
        assert_eq!(rig.focused().as_deref(), Some("transport.play"));
        assert!(rig.rect("playlist.grid").contains(rig.h.ctx.pointer_hover_pos().unwrap()));
        rig.key("F6");
        assert_eq!(starts(&rig), [24, 48]);
        rig.run("edit.undo", json!({}));
        rig.run("options.resetShortcuts", json!({}));
        rig.h.state_mut().playlist.selected = vec![0, 1];
        rig.send("ui.key", json!({"key": "Q", "shift": true}));
        assert_eq!(starts(&rig), [24, 48]);
    }

    #[test]
    fn hovering_the_track_scrollbar_does_not_claim_the_lanes_quantize_shortcut() {
        let mut rig = Rig::with(Session::default(), 1.0 / 60.0);
        rig.run("playlist.addClip", json!({"track": 0, "start": 22}));
        rig.run("playlist.snap", json!({"snap": "step"}));
        rig.h.state_mut().playlist.selected = vec![0];
        rig.send("ui.focus", json!({"id": "transport.play"}));
        let tracks = rig.rect("playlist.tracks");
        let y = rig.rect("playlist.track0.name").center().y;
        let shortcut_at = |rig: &mut Rig, x| {
            rig.send("ui.move", json!({"x": x, "y": y}));
            rig.send("ui.key", json!({"key": "Q", "shift": true}));
            rig.app().session.project.clips[0].start
        };
        assert_eq!(shortcut_at(&mut rig, tracks.right() - 1.0), 22);
        let lane = rig.rect("playlist.grid").center().x;
        assert_eq!(shortcut_at(&mut rig, lane), 24);
    }

    #[test]
    fn quantize_and_the_grid_commands_take_a_key_from_each_other() {
        use egui::Key;
        let mut rig = Rig::with(Session::default(), 1.0 / 60.0);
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
        rig.send("ui.focus", json!({"id": "playlist.tracks"}));
        rig.frames(3);
        rig.h.state_mut().playlist.selected = vec![0, 1];
        rig.h.key_press_modifiers(Modifiers::ALT, Key::ArrowRight);
        rig.frames(8);
        let starts: Vec<_> = rig.app().session.project.clips.iter().map(|c| c.start).collect();
        assert_eq!(starts, [46, 74], "Alt+Right moves the clips a step, not onto the grid");
    }

    #[test]
    fn quantize_cannot_take_the_keys_that_move_focus_off_the_grid() {
        use egui::Key;
        let mut rig = Rig::with(Session::default(), 1.0 / 60.0);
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
        rig.send("ui.focus", json!({"id": "playlist.tracks"}));
        rig.frames(3);
        rig.h.state_mut().playlist.selected = vec![0, 1];
        assert_eq!(rig.focused().as_deref(), Some("playlist.tracks"));
        rig.h.key_press_modifiers(Modifiers::NONE, Key::Tab);
        rig.frames(8);
        assert_ne!(rig.focused().as_deref(), Some("playlist.tracks"), "Tab still moves focus on");
        let starts: Vec<_> = rig.app().session.project.clips.iter().map(|c| c.start).collect();
        assert_eq!(starts, [22, 50]);
    }

    #[test]
    fn shift_q_on_line_quantizes_to_the_lines_the_zoom_shows() {
        let mut rig = Rig::with(Session::default(), 0.1);
        for (track, start) in [(0, 24), (1, 17)] {
            rig.run("playlist.addClip", json!({"track": track, "start": start}));
        }
        rig.h.state_mut().playlist.view = TimeView::new(Tick::ZERO, 1.0 / grid::tick(1.0).seconds());
        rig.frames(3);
        rig.click("playlist.tool.select");
        rig.click("playlist.clip.0");
        rig.send("ui.click", json!({"id": "playlist.clip.1", "shift": true}));
        let starts = |rig: &Rig| rig.app().session.project.clips.iter().map(|c| c.start).collect::<Vec<_>>();
        // At a point per tick, Line snaps to half steps. Only the off-grid clip moves.
        press(&mut rig, "Q", &["shift"]);
        assert_eq!(starts(&rig), [24, 12]);
        // At the usual zoom it snaps to beats.
        rig.h.state_mut().playlist.view = TimeView::new(Tick::ZERO, 0.165 / grid::tick(1.0).seconds());
        rig.frames(3);
        press(&mut rig, "Q", &["shift"]);
        assert_eq!(starts(&rig), [0, 0]);
    }

    #[test]
    fn the_grid_draws_the_snap_lines_counted_from_each_signature() {
        use craft::ui::primitives::{GridInk, GridLook};
        let mut rig = Rig::with(Session::default(), 0.1);
        // Check each subdivision, beat and bar in both the exact divisions and the
        // painting, where the framework aligns strokes to physical pixels.
        let lines = |rig: &mut Rig, ppt: f32, last: u32| {
            let scale = f64::from(ppt) / grid::tick(1.0).seconds();
            rig.h.state_mut().playlist.view = TimeView::new(Tick::ZERO, scale);
            rig.frames(3);
            let session = &rig.app().session;
            let snap = session.view.arrange.snap.unwrap_or(session.view.snap);
            let grid = MusicGrid::song(&session.project, snap, ppt);
            let divisions = grid.lines(TimeRange::from_bounds(Tick::ZERO, at(last)), scale, 1.0, f32::INFINITY);
            let lane = rig.rect("playlist.grid");
            let env = Env::of_root(&rig.h.ctx);
            let (major, minor) = GridInk::new().colors(&GridLook::of(&env.tokens));
            let painted = crate::painted_grid(rig.h.output(), lane.shrink(1.0));
            let mut levels = [Vec::new(), Vec::new(), Vec::new()];
            for d in divisions {
                let tick = ticks(d.at);
                let x = lane.left() + tick as f32 * ppt;
                if x < lane.right() - 1.0 {
                    let matches = |ink: egui::Color32| match d.level {
                        0 => ink == major,
                        1 => ink == minor,
                        _ => ink.a() > 0 && ink.a() < minor.a(),
                    };
                    assert!(
                        painted.iter().any(|(px, ink)| matches(*ink) && (*px - x).abs() < 1.0),
                        "missing level {} at tick {tick} (x={x}, zoom {ppt})",
                        d.level
                    );
                }
                levels[usize::from(d.level)].push(tick);
            }
            for level in &mut levels {
                level.sort_unstable();
            }
            levels
        };
        // With two bars to a cell the intervening bars become guides.
        assert_eq!(lines(&mut rig, 0.02, 1536), [vec![0, 384, 768, 1152, 1536], vec![], vec![]]);
        assert_eq!(lines(&mut rig, 0.015, 1536), [vec![0, 768, 1536], vec![384, 1152], vec![]]);
        rig.run("playlist.snap", json!({"snap": "sixthbeat"}));
        for level in lines(&mut rig, 0.4, 3000) {
            assert!(!level.is_empty() && level.iter().all(|t| t.is_multiple_of(16)));
        }
        // Steps continue across the 36-tick bars of 3/32. Keep bar lines
        // strong where a step lands, and start a new grid at the 4/4 change.
        rig.run("pattern.timeSignature", json!({"numerator": 3, "denominator": 32}));
        rig.run("playlist.snap", json!({"snap": "step"}));
        assert_eq!(lines(&mut rig, 1.0, 144), [vec![0, 72, 144], vec![24, 36, 48, 96, 108, 120], vec![]]);
        rig.run("marker.signature", json!({"bar": 3, "numerator": 4, "denominator": 4}));
        assert_eq!(lines(&mut rig, 1.0, 200), [vec![0, 72], vec![24, 36, 48, 168], vec![96, 120, 144, 192]]);
    }

    /// The larger first bar of each phrase must fit the ruler alongside ordinary bar numbers.
    #[test]
    fn the_playlist_ruler_paints_both_phrase_starts_and_the_bars_between() {
        crate::rig::scratch_data();
        let mut session = Session::default();
        session.execute("file.openDemo", &json!({})).unwrap();
        crate::rig::tiled(&mut session);
        let mut rig = Rig::sized(session, 1.0 / 60.0, vec2(1600.0, 900.0), 1.0, LoopcraftApp::with_custom_chrome);
        rig.frames(4);
        let ruler = on_screen(&rig, "playlist.ruler");
        for bar in ["1", "2", "3", "4", "5"] {
            let visible = rig.h.output().shapes.iter().any(|shape| {
                let egui::Shape::Text(text) = &shape.shape else { return false };
                text.galley.text() == bar && !text.galley.elided && ruler.intersect(shape.clip_rect).contains(text.visual_bounding_rect().center())
            });
            assert!(visible, "missing bar {bar} in playlist ruler {ruler:?}");
        }
    }

    /// A full desk should still expose the sixteenth track's name with the overview and ruler open.
    #[test]
    fn the_tiled_demo_keeps_the_sixteenth_track_name_in_reach() {
        let mut session = Session::default();
        session.execute("file.openDemo", &json!({})).unwrap();
        crate::rig::tiled(&mut session);
        let mut rig = Rig::sized(session, 1.0 / 60.0, vec2(1600.0, 900.0), 1.0, LoopcraftApp::with_custom_chrome);
        rig.frames(4);
        let grid = on_screen(&rig, "playlist.grid");
        let name = on_screen(&rig, "playlist.track15.name");
        assert!(grid.y_range().contains(name.center().y), "track name {name:?} outside the visible lanes {grid:?}");
    }

    /// The demo opens on a four-bar lead-in. Its first drum clip must still be selectable
    /// alongside the browser, rack and mixer on a laptop.
    #[test]
    fn the_first_drum_clip_is_reachable_on_the_tiled_laptop_desk() {
        let mut session = Session::default();
        session.execute("file.openDemo", &json!({})).unwrap();
        let mut rig = Rig::sized(session, 1.0 / 60.0, vec2(1280.0, 800.0), 1.5, |app| app);
        rig.frames(3);
        rig.click("playlist.tool.select");
        let clip = on_screen(&rig, "playlist.clip.0");
        assert!(clip.intersect(on_screen(&rig, "playlist.grid")).is_positive());
        rig.click("playlist.clip.0");
        assert!(rig.app().playlist.selected.contains(&0));
    }

    #[test]
    fn fine_snap_subdivisions_work_through_the_playlist_picker_and_toolbar() {
        let mut session = Session::default();
        session.view.browser = false;
        session.view.mixer = false;
        let mut rig = Rig::with(session, 1.0 / 60.0);
        let draw = |rig: &mut Rig, tick: u32, track: usize| {
            // Pan each requested tick into the first part of the lane, clear of the picker and scroll bar.
            rig.h.state_mut().playlist.view = TimeView::new(at(tick.saturating_sub(192)), 1.0 / grid::tick(1.0).seconds());
            rig.frames(3);
            let view = &rig.app().playlist;
            let grid = on_screen(rig, "playlist.grid");
            let y = on_screen(rig, &format!("playlist.track{track}.name")).center().y;
            let point = Pos2::new(grid.left() + (tick as f32 - ticks(view.view.start) as f32) * view.px_per_tick(), y);
            assert!(grid.contains(point), "tick {tick} at {point:?} outside {grid:?}");
            rig.click_at(point, json!({}));
            rig.app().session.project.clips.last().map(|clip| (clip.track, clip.start))
        };

        rig.click("playlist.snap");
        rig.click("playlist.snap.10");
        assert_eq!(rig.app().session.view.arrange.snap, Some(Snap::HalfStep));
        assert_eq!(draw(&mut rig, 400, 0), Some((0, 396)));
        rig.click("playlist.snap");
        rig.click("playlist.snap.13");
        assert_eq!(rig.app().session.view.arrange.snap, Some(Snap::ThirdBeat));
        assert_eq!(draw(&mut rig, 804, 0), Some((0, 800)));

        // Use an empty lane. The previous 4/4 clip spans 1172, where a third of an eighth
        // note now snaps to 1168 instead of the quarter-note beat's 1152.
        rig.run("pattern.timeSignature", json!({"name": "6/8"}));
        assert_eq!(draw(&mut rig, 1172, 1), Some((1, 1168)));

        assert_eq!(rig.app().session.view.snap, Snap::Auto);
        let mut seen = Vec::new();
        for _ in 0..13 {
            rig.click("snap");
            let snap = rig.app().session.view.snap;
            assert!(!seen.contains(&snap), "toolbar repeated {snap:?} before visiting every grid");
            seen.push(snap);
        }
        assert_eq!(seen.len(), 13);
        assert_eq!(seen.last(), Some(&Snap::Auto));
        assert!(seen.contains(&Snap::SixthStep) && seen.contains(&Snap::HalfStep) && seen.contains(&Snap::ThirdBeat));
    }

    /// Guards the snap picker staying in the window and clear of the docked editors' tabs when the
    /// tiled playlist is narrow: the bar wraps under the title instead of crowding the tabs.
    #[test]
    fn playlist_snap_remains_accessible_after_narrowing_the_tiled_window() {
        let mut rig = Rig::with(Session::default(), 0.1);
        rig.key("F7");
        rig.click("panel.playlist.tab");
        rig.set_size(vec2(1024.0, 768.0));
        rig.frames(3);
        let (snap, window) = (on_screen(&rig, "playlist.snap"), Rect::from_min_size(Pos2::ZERO, rig.size()));
        assert!(window.contains_rect(snap), "{snap:?} outside {window:?}");
        let (grid, source) = (on_screen(&rig, "playlist.grid"), on_screen(&rig, "playlist.pattern0"));
        assert!(grid.width() > source.width(), "the picker {source:?} crowded out the grid {grid:?}");
        for tab in ["panel.playlist.tab", "panel.pianoRoll.tab"] {
            assert!(!snap.intersect(on_screen(&rig, tab)).is_positive(), "the snap picker covers {tab}");
        }
    }

    /// Guards the track menu's Mixer track list naming where the track's audio goes: the last
    /// insert, then None again. (How a long submenu scrolls and shows its focused row is the
    /// framework menu's.)
    #[test]
    fn keyboard_focus_scrolls_the_mixer_track_menu_before_assignment() {
        let mut rig = Rig::with(Session::default(), 1.0 / 60.0);
        let last = rig.app().session.project.mixer.len() - 1;
        let insert = |rig: &Rig| rig.app().session.project.tracks[0].insert;
        assert_eq!(insert(&rig), None);
        let name = on_screen(&rig, "playlist.track0.name").center();
        rig.pick(name, "playlist.track0.menu", &format!("mixer.{last}"));
        assert_eq!(insert(&rig), Some(last));
        let name = on_screen(&rig, "playlist.track0.name").center();
        rig.pick(name, "playlist.track0.menu", "mixer.none");
        assert_eq!(insert(&rig), None);
    }

    #[test]
    fn the_track_menu_stays_at_the_start_of_the_name_when_a_lock_appears() {
        let mut rig = Rig::with(Session::default(), 1.0 / 60.0);
        let button = "playlist.track0.more";
        let more = on_screen(&rig, button);
        let name = on_screen(&rig, "playlist.track0.name");
        let arm = on_screen(&rig, "playlist.track0.arm");
        assert!(more.left() >= name.left() && more.left() - name.left() < more.width());
        assert!(more.right() + more.width() < arm.left());
        rig.run("playlist.track", json!({"track": 0, "locked": true}));
        rig.frames(3);
        assert_eq!(on_screen(&rig, button), more);
        let armed = rig.app().session.view.arrange.armed;
        rig.click_at(more.center(), json!({}));
        assert!(rig.has("playlist.track0.menu.rename"));
        assert_eq!(rig.app().session.view.arrange.armed, armed);
    }

    #[test]
    fn locking_the_first_track_keeps_the_playlist_time_axis_in_place() {
        let mut rig = Rig::with(Session::default(), 1.0 / 60.0);
        let origin = on_screen(&rig, "playlist.grid").left();
        rig.run("playlist.track", json!({"track": 0, "locked": true}));
        rig.frames(3);
        assert!(rig.app().session.project.tracks[0].locked);
        assert_eq!(on_screen(&rig, "playlist.grid").left(), origin);
    }

    /// A clip held by its body is on the track under the pointer while the drag still runs, keeps
    /// following back and forth, is one undo step, and goes back on Escape.
    #[test]
    fn a_dragged_clip_follows_the_pointer_across_tracks() {
        for tool in ["select", "draw"] {
            let mut session = Session::default();
            session.view.browser = false;
            session.execute("playlist.addClip", &json!({"start": 384})).unwrap();
            let mut rig = Rig::with(session, 1.0 / 60.0);
            let beat = rig.app().playlist.px_per_tick() * 96.0;
            rig.click(&format!("playlist.tool.{tool}"));
            let from = on_screen(&rig, &clip_key(0)).center();
            let row = on_screen(&rig, "playlist.track1").center().y - on_screen(&rig, "playlist.track0").center().y;
            let point = |(beats, tracks): (f32, f32)| json!({"x": from.x + beat * beats, "y": from.y + row * tracks});
            let place = |rig: &Rig| clips(rig).iter().map(|c| (c.0, c.1)).collect::<Vec<_>>();
            for escaped in [false, true] {
                rig.send("ui.pointer_down", point((0.0, 0.0)));
                for (to, expected) in [((1.0, 1.0), (1, 480)), ((2.0, 2.0), (2, 576)), ((1.0, 0.0), (0, 480)), ((1.0, 3.0), (3, 480))] {
                    rig.send("ui.move", point(to));
                    rig.frames(1);
                    assert_eq!(place(&rig), [expected], "{tool}: live, while the button is down");
                }
                if escaped {
                    rig.key("Escape");
                    assert_eq!(place(&rig), [(0, 384)], "{tool}: Escape puts it back");
                }
                rig.send("ui.pointer_up", point((1.0, 3.0)));
                rig.frames(2);
                if !escaped {
                    assert_eq!(place(&rig), [(3, 480)], "{tool}: let go where it was dropped");
                    rig.run("edit.undo", json!({}));
                }
                assert_eq!(place(&rig), [(0, 384)], "{tool}: one undo step, none after Escape");
            }
        }
    }

    /// Escape brings a clip back to a locked track that held nothing like it since, and still finds the clip after
    /// something else edited the project during the drag, whose edit stays.
    #[test]
    fn escape_puts_a_dragged_clip_back_on_a_locked_track_and_after_an_edit_from_elsewhere() {
        type Edit = Option<(&'static str, Value)>;
        let edits: [Edit; 3] = [None, Some(("mixer.set", json!({"insert": 1, "volume": 0.5}))), Some(("playlist.removeClip", json!({"clip": 0})))];
        for edit in edits {
            let mut session = Session::default();
            session.view.browser = false;
            session.execute("playlist.addClip", &json!({"start": 3072, "track": 4})).unwrap();
            session.execute("playlist.addClip", &json!({"start": 384, "track": 0})).unwrap();
            // Only the drag itself knows the way back to a locked track.
            session.execute("playlist.track", &json!({"track": 0, "locked": edit.is_none()})).unwrap();
            let mut rig = Rig::with(session, 1.0 / 60.0);
            let from = on_screen(&rig, &clip_key(1)).center();
            let row = on_screen(&rig, "playlist.track1").center().y - on_screen(&rig, "playlist.track0").center().y;
            let beat = rig.app().playlist.px_per_tick() * 96.0;
            let point = |beats: f32, tracks: f32| json!({"x": from.x + beat * beats, "y": from.y + row * tracks});
            let place = |rig: &Rig| clips(rig).last().map(|c| (c.0, c.1));
            rig.send("ui.pointer_down", point(0.0, 0.0));
            rig.send("ui.move", point(1.0, 1.0));
            rig.frames(1);
            assert_eq!(place(&rig), Some((1, 480)));
            if let Some((command, params)) = &edit {
                rig.run(command, params.clone());
                rig.send("ui.move", point(2.0, 2.0));
                rig.frames(1);
                assert_eq!(place(&rig), Some((2, 576)), "{edit:?}: the drag goes on");
            }
            rig.key("Escape");
            rig.send("ui.pointer_up", point(2.0, 2.0));
            rig.frames(2);
            assert_eq!(place(&rig), Some((0, 384)), "{edit:?}: {}", rig.app().status);
            let (count, volume) = (clips(&rig).len(), rig.app().session.project.mixer[1].volume);
            match edit {
                Some(("mixer.set", _)) => assert_eq!((count, volume), (2, 0.5)),
                Some(_) => assert_eq!(count, 1),
                None => assert_eq!(count, 2),
            }
        }
    }

    /// The clipboard keys inside the playlist's scope, and the selection that rides out a drag of
    /// its own clip and an edit of something else but lets go when the clips change behind it.
    #[test]
    fn edges_resize_the_ruler_selects_time_and_the_clipboard_keys_work_on_clips() {
        let mut session = Session::default();
        session.view.browser = false;
        session.execute("playlist.addClip", &json!({"start": 384})).unwrap();
        let mut rig = Rig::with(session, 1.0 / 60.0);
        let beat = rig.app().playlist.px_per_tick() * 96.0;

        // Copy and paste are the playlist's: the copy lands at the playhead and is selected.
        assert!(rig.has("playlist.tool.select"));
        rig.click("playlist.tool.select");
        on_screen(&rig, &clip_key(0));
        rig.click(&clip_key(0));
        press(&mut rig, "C", &["ctrl"]);
        press(&mut rig, "V", &["ctrl"]);
        assert_eq!((clips(&rig), rig.app().playlist.selected.clone()), (vec![(0, 384, 384, 0), (0, 0, 384, 0)], vec![1]));
        press(&mut rig, "B", &["ctrl"]);
        let after = clips(&rig);
        assert_eq!((after.len(), after[2], rig.app().playlist.selected.clone()), (3, (0, 384, 384, 0), vec![2]), "Ctrl+B duplicates to the right");
        press(&mut rig, "X", &["ctrl"]);
        assert_eq!(clips(&rig).len(), 2, "Ctrl+X takes the selected clip away");

        // The selection names clips by their place: it rides out a drag of its own clip and an
        // edit of something else.
        rig.click(&clip_key(0));
        let selected = rig.app().playlist.selected.clone();
        let middle = on_screen(&rig, &clip_key(0)).center();
        rig.drag(middle, middle + vec2(beat, 0.0));
        let (dragged, moved) = (rig.app().playlist.selected.clone(), clips(&rig)[0].1);
        rig.run("mixer.set", json!({"insert": 1, "volume": 0.5}));
        assert_eq!((selected, dragged, rig.app().playlist.selected.clone(), moved), (vec![0], vec![0], vec![0], 480));
        // When the clips change behind the playlist (one goes and another comes, which leaves as
        // many as before) it lets go of them.
        rig.run("playlist.removeClip", json!({"clip": 0}));
        rig.run("playlist.addClip", json!({"start": 1536}));
        assert!(rig.app().session.project.clips.len() == 2 && rig.app().playlist.selected.is_empty());
    }

    #[test]
    fn copies_pasted_over_their_own_selection_keep_to_its_tracks() {
        // The clip on the lower track was placed first.
        let mut session = Session::default();
        session.view.browser = false;
        for track in [1, 0] {
            session.execute("playlist.addClip", &json!({"track": track, "start": 384})).unwrap();
        }
        let mut rig = Rig::with(session, 1.0 / 60.0);
        rig.click("playlist.tool.select");
        on_screen(&rig, &clip_key(0));
        rig.click(&clip_key(0));
        press(&mut rig, "A", &["ctrl"]);
        press(&mut rig, "C", &["ctrl"]);
        let tracks = |rig: &Rig| clips(rig).iter().map(|clip| clip.0).collect::<Vec<_>>();
        press(&mut rig, "V", &["ctrl"]);
        assert_eq!((tracks(&rig), rig.app().playlist.selected.clone()), (vec![1, 0, 1, 0], vec![2, 3]));
        // The copies are the selection now: pasting again does not move on down the tracks.
        press(&mut rig, "V", &["ctrl"]);
        assert_eq!(tracks(&rig), [1, 0, 1, 0, 1, 0]);
    }

    /// The playlist alone on the desk, its tracks tall enough to run past the bottom of the grid.
    fn tall_rig() -> Rig {
        let mut session = Session::default();
        session.view = loopcraft_engine::View { browser: false, channel_rack: false, mixer: false, playlist: true, ..loopcraft_engine::View::default() };
        session.execute("playlist.trackHeight", &json!({"height": 280})).unwrap();
        Rig::windows(session, 1.0 / 60.0, |app| app)
    }

    fn middle_button(pressed: bool, pos: Pos2, modifiers: Modifiers) -> egui::Event {
        egui::Event::PointerButton { pos, button: egui::PointerButton::Middle, pressed, modifiers }
    }

    /// Drags with the middle button from `from` by `by` in a few moves, `modifiers` held.
    fn middle_drag_by(rig: &mut Rig, from: Pos2, by: egui::Vec2, modifiers: Modifiers) {
        rig.h.event(egui::Event::PointerMoved(from));
        rig.h.event_modifiers(middle_button(true, from, modifiers), modifiers);
        rig.frames(2);
        for step in 1..=4 {
            rig.h.event_modifiers(egui::Event::PointerMoved(from + by * (step as f32 / 4.0)), modifiers);
            rig.frames(1);
        }
        rig.h.event_modifiers(middle_button(false, from + by, modifiers), modifiers);
        rig.frames(2);
    }

    /// Where the view stands: its start, how far down the tracks it is, and its zoom.
    fn standing(rig: &Rig) -> (Tick, f64, f64) {
        let list = &rig.app().playlist;
        (list.view.start, list.track_scroll.y, list.view.points_per_second)
    }

    fn track_heights(rig: &Rig) -> Vec<f32> {
        rig.app().session.project.tracks.iter().map(|track| track.height).collect()
    }

    #[test]
    fn middle_button_drag_pans_and_zooms() {
        let mut rig = tall_rig();
        let from = rig.rect("playlist.grid").left_top() + vec2(300.0, 100.0);
        let (start, down, _) = standing(&rig);
        middle_drag_by(&mut rig, from, vec2(-80.0, -40.0), Modifiers::NONE);
        assert!(standing(&rig).0 > start, "panned along the song");
        assert!(standing(&rig).1 > down, "panned down the tracks");
        // Up zooms in, down zooms out: Alt in time, Ctrl in the height of the track under the pointer.
        let zoom = standing(&rig).2;
        middle_drag_by(&mut rig, from, vec2(0.0, -40.0), Modifiers::ALT);
        assert!(standing(&rig).2 > zoom);
        let before = track_heights(&rig);
        let start = standing(&rig).0;
        middle_drag_by(&mut rig, from, vec2(0.0, 40.0), Modifiers::CTRL);
        assert!(track_heights(&rig)[0] < before[0], "the track got shorter");
        assert_eq!(standing(&rig).0, start, "Ctrl alone resizes and does not pan");
    }

    #[test]
    fn a_middle_drag_keeps_the_track_and_the_grid_it_began_on() {
        let mut rig = tall_rig();
        let grid = rig.rect("playlist.grid");
        // Near the bottom of the first track: it shrinks, and the track under the press stays the first.
        // The tracks are low enough to be drawn at their own height, so the press lands on the first.
        rig.run("playlist.trackHeight", json!({"height": 120}));
        let before = track_heights(&rig);
        middle_drag_by(&mut rig, grid.left_top() + vec2(300.0, before[0] - 10.0), vec2(0.0, 60.0), Modifiers::COMMAND);
        let after = track_heights(&rig);
        assert!(after[0] < before[0], "the track it began on got shorter");
        assert_eq!(after[1..], before[1..], "no other track changed");
        // A press above the grid starts nothing, even when the pointer comes down onto it.
        let (start, down, _) = standing(&rig);
        middle_drag_by(&mut rig, grid.left_top() + vec2(300.0, -20.0), vec2(-80.0, 80.0), Modifiers::NONE);
        assert_eq!((standing(&rig).0, standing(&rig).1), (start, down), "a press outside the grid pans nothing");
    }

    #[test]
    fn a_middle_drag_counts_each_movement_with_what_was_held_then() {
        let mut rig = tall_rig();
        let from = rig.rect("playlist.grid").left_top() + vec2(300.0, 100.0);
        // Moving and pressing in one frame pans nothing. (The harness gives each queued event a frame
        // of its own, so events that share one go straight into its input.)
        rig.h.event(egui::Event::PointerMoved(from + vec2(60.0, 40.0)));
        rig.frames(1);
        let (start, down, _) = standing(&rig);
        rig.h.input_mut().events.extend([egui::Event::PointerMoved(from), middle_button(true, from, Modifiers::NONE)]);
        rig.frames(1);
        assert_eq!((standing(&rig).0, standing(&rig).1), (start, down), "the move before the press is not part of the drag");
        // Press, move and release arriving in one frame still pan by the move.
        rig.h.event(middle_button(false, from, Modifiers::NONE));
        rig.frames(2);
        let start = standing(&rig).0;
        let to = from - vec2(80.0, 0.0);
        rig.h.input_mut().events.extend([middle_button(true, from, Modifiers::NONE), egui::Event::PointerMoved(to), middle_button(false, to, Modifiers::NONE)]);
        rig.frames(2);
        assert!(standing(&rig).0 > start, "a press, move and release in one frame still pans");
        // A move that arrives just before Ctrl goes down, in the same frame, pans and resizes nothing.
        let (before, down) = (track_heights(&rig), standing(&rig).1);
        rig.h.event(middle_button(true, from, Modifiers::NONE));
        rig.frames(2);
        let to = from - vec2(0.0, 40.0);
        rig.h.input_mut().events.extend([egui::Event::PointerMoved(to), egui::Event::ModifiersChanged(Modifiers::COMMAND)]);
        rig.frames(2);
        assert_eq!(track_heights(&rig), before, "no resize for movement made before Ctrl");
        assert!(standing(&rig).1 > down, "that movement panned");
        // From then on only what moves with Ctrl held resizes.
        let to = to + vec2(0.0, 10.0);
        rig.h.event_modifiers(egui::Event::PointerMoved(to), Modifiers::COMMAND);
        rig.frames(1);
        assert!(track_heights(&rig)[0] < before[0], "moving down with Ctrl held shortens the track");
        rig.h.event_modifiers(middle_button(false, to, Modifiers::COMMAND), Modifiers::COMMAND);
        rig.frames(2);
    }

    #[test]
    fn a_middle_drag_pans_before_the_zoom_that_follows_it_in_one_frame() {
        let run = |one_frame: bool| {
            let mut rig = tall_rig();
            let from = rig.rect("playlist.grid").left_top() + vec2(300.0, 100.0);
            middle_drag_by(&mut rig, from, vec2(0.0, -100.0), Modifiers::ALT);
            rig.h.event_modifiers(egui::Event::PointerMoved(from), Modifiers::NONE);
            rig.h.event_modifiers(middle_button(true, from, Modifiers::NONE), Modifiers::NONE);
            rig.frames(2);
            let (panned, zoomed) = (from - vec2(60.0, 0.0), from - vec2(60.0, 40.0));
            rig.h.input_mut().events.push(egui::Event::PointerMoved(panned));
            if !one_frame {
                rig.frames(1);
            }
            rig.h.input_mut().events.extend([egui::Event::ModifiersChanged(Modifiers::ALT), egui::Event::PointerMoved(zoomed)]);
            rig.frames(1);
            rig.h.event_modifiers(middle_button(false, zoomed, Modifiers::NONE), Modifiers::NONE);
            rig.frames(2);
            let (start, _, zoom) = standing(&rig);
            (start, zoom)
        };
        assert_eq!(run(true), run(false));
    }

    /// A handle pinned to the top or bottom of a clip still starts its drag at the clip's actual
    /// gain. Four points move one decibel, with the result rounded to a tenth after the drag.
    #[test]
    fn a_playlist_gain_drag_starts_at_the_actual_clip_gain() {
        let mut session = Session::default();
        session.view.browser = false;
        session.add_sample("take.wav", loopcraft_dsp::AudioBuffer { sample_rate: 8000, channels: vec![vec![0.0; 8000]] });
        let channel = session.execute("channel.add", &json!({"kind": "sampler", "sample": "take.wav"})).unwrap()["channel"].clone();
        session.execute("playlist.addClip", &json!({"audio": channel, "start": 384, "len": 192})).unwrap();
        let mut rig = Rig::with(session, 1.0 / 60.0);
        rig.click("playlist.tool.select");
        let gain = format!("{}.gain", clip_key(0));
        // At the initial zoom this short clip is too narrow for three handles.
        // Zoom in without changing the clip so the drag starts on the real gain control.
        let narrow = on_screen(&rig, &clip_key(0)).width();
        rig.h.state_mut().playlist.view = TimeView::new(Tick::ZERO, 2.0 * ZOOM_AT_START / grid::tick(1.0).seconds());
        rig.frames(3);
        assert!(on_screen(&rig, &clip_key(0)).width() > narrow);
        for (start, travel, expected) in [(6.0, 20.0, 1.0), (-36.0, -20.0, -31.0), (-44.7, 11.0, -47.5)] {
            rig.run("playlist.clipProps", json!({"clip": 0, "gain": start}));
            assert_eq!(rig.app().session.project.clips[0].audio.gain, start);
            let handle = on_screen(&rig, &gain).center();
            rig.drag(handle, handle + vec2(0.0, travel));
            assert_eq!(rig.app().session.project.clips[0].audio.gain, expected, "from {start} dB with {travel} points of travel");
        }
    }

    #[test]
    fn releasing_a_clamped_stretch_at_its_start_leaves_no_edit() {
        let mut rig = crate::rig::Rig::with(Session::default(), 0.1);
        let channel = rig.run("channel.add", json!({"kind": "sampler"}))["channel"].clone();
        rig.run("playlist.addClip", json!({"audio": channel, "start": 384, "len": 768}));
        rig.run("playlist.clipProps", json!({"clip": 0, "transpose": 24}));
        let original = rig.app().session.project.clone();
        let history = rig.app().session.history();
        let edge = on_screen(&rig, &clip_key(0)).right_bottom() - vec2(2.0, 8.0);
        let button = |pressed| egui::Event::PointerButton { pos: edge, button: egui::PointerButton::Primary, pressed, modifiers: Modifiers::SHIFT };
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
        let mut session = Session::default();
        session.view.browser = false;
        let mut rig = Rig::with(session, 1.0 / 60.0);
        rig.set_size(vec2(1600.0, 900.0));
        rig.frames(3);
        let channel = rig.run("channel.add", json!({"kind": "sampler"}))["channel"].clone();
        rig.run("playlist.addClip", json!({"audio": channel, "start": 240, "len": 384}));
        rig.run("playlist.setClip", json!({"clip": 0, "offset": 48}));
        rig.run("playlist.clipProps", json!({"clip": 0, "fade_in": 48}));
        // STR mode is set through the registered engine command and reported by inspect.
        rig.run("playlist.stretchMode", json!({"open": true}));
        assert_eq!(rig.app().session.inspect()["view"]["arrange"]["stretch_mode"], json!(true));
        rig.click("playlist.stretch");
        assert!(!rig.app().session.view.arrange.stretch_mode);
        rig.click("playlist.stretch");
        assert!(rig.app().session.view.arrange.stretch_mode);
        let original = rig.app().session.project.clone();
        // Bar snap (384) is larger than the 240 ticks of space available before the clip.
        rig.run("playlist.snap", json!({"snap": "bar"}));
        let edge = on_screen(&rig, &clip_key(0)).left_bottom() + vec2(2.0, -8.0);
        let grid_left = rig.rect("playlist.grid").left();
        let at_zero = Pos2::new(grid_left, edge.y);
        let button = |pos, pressed| egui::Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed, modifiers: Modifiers::NONE };
        rig.h.event(egui::Event::PointerMoved(edge));
        rig.h.event(button(edge, true));
        rig.frames(2);
        // Drag slightly right so the clip stays above tick 0 before release, then deliver the final move to tick 0 with release.
        rig.h.event(egui::Event::PointerMoved(edge + vec2(10.0, 0.0)));
        rig.frames(2);
        rig.h.event(egui::Event::PointerMoved(edge + vec2(16.0, 0.0)));
        rig.frames(2);
        assert!(rig.app().playlist.dragged.as_ref().is_some_and(|d| d.stretch_from == Some(384)), "drag should start as left stretch");
        assert!(rig.app().session.project.clips[0].start > 0, "clip must stay above tick 0 before the release-frame move");
        rig.h.input_mut().events.extend([egui::Event::PointerMoved(at_zero), button(at_zero, false)]);
        rig.frames(3);
        let clip = &rig.app().session.project.clips[0];
        assert_eq!((clip.start, clip.end(), clip.len, clip.offset, clip.audio.fade_in), (0, 624, 624, 78, 78));
        let stretched = rig.app().session.project.clone();
        rig.run("edit.undo", json!({}));
        assert_eq!(rig.app().session.project, original);
        rig.run("edit.redo", json!({}));
        assert_eq!(rig.app().session.project, stretched);
        // Dragging inward on a clip shorter than the Bar snap cell never lengthens it and keeps its right edge fixed.
        rig.run("playlist.addClip", json!({"audio": channel, "start": 672, "len": 96}));
        // Zoom in enough so the 1-beat clip is wider than 3 * EDGE and exposes its left edge.
        let before_drag = rig.app().session.project.clone();
        let history = rig.app().session.history();
        rig.h.state_mut().playlist.view = TimeView::new(Tick::ZERO, 0.5 / grid::tick(1.0).seconds());
        rig.frames(2);
        let short = on_screen(&rig, &clip_key(1));
        let left_edge = short.left_bottom() + vec2(2.0, -8.0);
        let outward = Pos2::new(grid_left + 384.0 * 0.5, left_edge.y);
        let inward = Pos2::new(short.right(), left_edge.y);
        rig.h.event(egui::Event::PointerMoved(left_edge));
        rig.h.event(button(left_edge, true));
        rig.frames(2);
        // Drag outward to tick 384 (length 384), then back inward to tick 768: restores length 96 with end fixed at 768.
        rig.h.event(egui::Event::PointerMoved(left_edge - vec2(10.0, 0.0)));
        rig.frames(2);
        rig.h.event(egui::Event::PointerMoved(outward));
        rig.frames(2);
        assert_eq!((rig.app().session.project.clips[1].start, rig.app().session.project.clips[1].end()), (384, 768));
        rig.h.event(egui::Event::PointerMoved(inward));
        rig.frames(2);
        rig.h.event(button(inward, false));
        rig.frames(2);
        let short_clip = &rig.app().session.project.clips[1];
        assert_eq!((short_clip.start, short_clip.len, short_clip.end()), (672, 96, 768));
        assert_eq!(rig.app().session.project, before_drag);
        assert_eq!(rig.app().session.history(), history);
    }

    #[test]
    fn shift_stretches_the_start_and_str_stretches_the_end_in_one_undo_each() {
        let mut session = Session::default();
        session.view.browser = false;
        let mut rig = Rig::with(session, 1.0 / 60.0);
        let channel = rig.run("channel.add", json!({"kind": "sampler"}))["channel"].clone();
        rig.run("playlist.addClip", json!({"audio": channel, "start": 384, "len": 384}));
        let original = rig.app().session.project.clone();
        let beat = rig.app().playlist.px_per_tick() * 96.0;
        let start = on_screen(&rig, &clip_key(0)).left_bottom() + vec2(2.0, -8.0);
        drag_with(&mut rig, start, vec2(-2.0 * beat, 0.0), &["shift"]);
        let clip = &rig.app().session.project.clips[0];
        assert!(clip.start < 384 && clip.audio.stretch > 1.0 && clip.end() == 768, "{clip:?}");
        rig.run("edit.undo", json!({}));
        assert_eq!(rig.app().session.project, original);
        rig.run("playlist.stretchMode", json!({"open": true}));
        let end = on_screen(&rig, &clip_key(0)).right_bottom() - vec2(2.0, 8.0);
        drag_with(&mut rig, end, vec2(2.0 * beat, 0.0), &[]);
        let clip = &rig.app().session.project.clips[0];
        assert!(clip.start == 384 && clip.audio.stretch > 1.0 && clip.end() > 768, "{clip:?}");
        rig.run("edit.undo", json!({}));
        assert_eq!(rig.app().session.project, original);
    }

    #[test]
    fn reopening_pitch_preserves_keep_length_and_resample_is_an_independent_toggle() {
        let mut session = Session::default();
        session.view.browser = false;
        let mut rig = Rig::with(session, 1.0 / 60.0);
        rig.set_size(vec2(1600.0, 900.0));
        let channel = rig.run("channel.add", json!({"kind": "sampler"}))["channel"].clone();
        rig.run("playlist.addClip", json!({"audio": channel, "start": 384, "len": 768}));
        let menu = format!("{}.menu", clip_key(0));
        rig.click(&menu);
        rig.click("playlist.menu.pitch");
        type_into(&mut rig, "transpose", 2.0);
        rig.click("piano.dialog.keep_length");
        rig.click("piano.dialog.go");
        let pitched = rig.app().session.project.clone();
        assert!(pitched.clips[0].audio.keep_length && pitched.clips[0].audio.transpose == 2.0);
        rig.click(&menu);
        rig.click("playlist.menu.pitch");
        rig.click("piano.dialog.go");
        assert!(rig.app().session.view.piano.dialog.is_none());
        assert_eq!(rig.app().session.project, pitched);
        rig.click(&menu);
        rig.click("playlist.menu.resample");
        let new = &rig.app().session.project.clips[0];
        assert!(new.audio.resample && new.audio.keep_length && new.len == pitched.clips[0].len);
        rig.run("edit.undo", json!({}));
        assert_eq!(rig.app().session.project, pitched);
    }

    /// What the host decides for an audio clip: stretch and slip from the modifiers, the handles'
    /// commands, crossfade, split, and the dialog its menu opens.
    #[test]
    fn an_audio_clip_is_stretched_slipped_faded_and_crossed_over_by_hand() {
        let mut session = Session::default();
        session.view.browser = false;
        // Ten seconds of a tone: 2080 ticks at 130 BPM.
        let tone = (0..80_000).map(|i| (i as f32 * 0.05).sin() * 0.4).collect();
        session.add_sample("take.wav", loopcraft_dsp::AudioBuffer { sample_rate: 8000, channels: vec![tone] });
        let channel = session.execute("channel.add", &json!({"kind": "sampler", "sample": "take.wav"})).unwrap()["channel"].clone();
        session.execute("playlist.addClip", &json!({"audio": channel, "start": 384, "len": 768})).unwrap();
        let mut rig = Rig::with(session, 1.0 / 60.0);
        let beat = rig.app().playlist.px_per_tick() * 96.0;
        let audio = |rig: &Rig, i: usize| rig.app().session.project.clips[i].clone();
        let clip = on_screen(&rig, &clip_key(0));
        // Below the handles, which sit in the upper half of the clip.
        let (end, middle) = (clip.right_bottom() - vec2(2.0, 8.0), clip.center() + vec2(30.0, 8.0));

        // Shift on the end stretches: longer, from where it began, playing what it played, slower;
        // undo takes it back.
        let before = audio(&rig, 0);
        drag_with(&mut rig, end, vec2(2.0 * beat, 0.0), &["shift"]);
        let stretched = audio(&rig, 0);
        assert!(
            stretched.start == before.start && stretched.len > before.len && stretched.offset == before.offset && stretched.audio.stretch > 1.0,
            "{stretched:?}"
        );
        rig.run("edit.undo", json!({}));
        assert_eq!((audio(&rig, 0).len, audio(&rig, 0).audio.stretch), (before.len, before.audio.stretch));

        // At double speed, half the length needs a quarter-length copy.
        rig.run("playlist.clipProps", json!({"clip": 0, "transpose": 12}));
        drag_with(&mut rig, end, vec2(-4.0 * beat, 0.0), &["shift"]);
        assert_eq!((audio(&rig, 0).len, audio(&rig, 0).audio.stretch), (384, 0.25));
        rig.run("edit.undo", json!({}));
        rig.run("edit.undo", json!({}));

        // Ctrl+Alt slides the sample under the clip: left to hear what comes later, and no further than there is.
        drag_with(&mut rig, middle, vec2(-2.0 * beat, 0.0), &["ctrl", "alt"]);
        let slipped = audio(&rig, 0);
        assert!((slipped.start, slipped.len) == (384, 768) && slipped.offset.abs_diff(192) <= 1, "{slipped:?}");
        drag_with(&mut rig, middle, vec2(-400.0, 0.0), &["ctrl", "alt"]);
        assert_eq!(audio(&rig, 0).offset, 2080 - 768, "the sample ends where the clip does");
        drag_with(&mut rig, middle, vec2(400.0, 0.0), &["ctrl", "alt"]);
        assert_eq!((audio(&rig, 0).start, audio(&rig, 0).offset), (384, 0));

        // The gain handle: down is quieter, a double click is back at 0 dB. The handles are the Select tool's.
        rig.click("playlist.tool.select");
        let gain = format!("{}.gain", clip_key(0));
        let handle = on_screen(&rig, &gain).center();
        rig.drag(handle, handle + vec2(0.0, 20.0));
        assert!(audio(&rig, 0).audio.gain < 0.0, "{}", audio(&rig, 0).audio.gain);
        on_screen(&rig, &gain);
        rig.double_click(&gain);
        assert_eq!(audio(&rig, 0).audio.gain, 0.0);

        // A fade handle sets the fade's length; with Alt it bends the fade and keeps the length.
        let fade = format!("{}.fadeIn", clip_key(0));
        let handle = on_screen(&rig, &fade).center();
        rig.drag(handle, handle + vec2(2.0 * beat, 0.0));
        let length = audio(&rig, 0).audio.fade_in;
        assert!(length > 0, "the fade in is longer");
        let handle = on_screen(&rig, &fade).center();
        drag_with(&mut rig, handle, vec2(0.0, -12.0), &["alt"]);
        let bent = audio(&rig, 0).audio;
        assert!(bent.curve_in != FadeCurve::Linear && bent.fade_in == length, "{bent:?}");

        // Ctrl+F crosses the selected clip over into the one that overlaps it; Ctrl+E cuts it at the playhead.
        rig.run("playlist.duplicateClip", json!({"clip": 0}));
        rig.run("playlist.setClip", json!({"clip": 1, "start": 960}));
        rig.click(&clip_key(0));
        press(&mut rig, "F", &["ctrl"]);
        let (a, b) = (audio(&rig, 0).audio, audio(&rig, 1).audio);
        assert_eq!((a.fade_out, a.curve_out, b.fade_in, b.curve_in), (192, FadeCurve::EqualPower, 192, FadeCurve::EqualPower));
        let playhead = 600;
        rig.run("transport.seek", json!({"tick": playhead}));
        press(&mut rig, "E", &["ctrl"]);
        // The clip ends at the playhead, and the cut-off part begins there, playing on from where
        // the first part stops.
        let cut = clips(&rig);
        assert!(cut.len() == 3 && cut[0].1 + cut[0].2 == playhead && cut[2].1 == playhead && cut[2].3 == cut[0].3 + cut[0].2, "{cut:?}");

        // The menu's Pitch opens the dialog on what the clip has; Apply runs it.
        let menu = format!("{}.menu", clip_key(1));
        on_screen(&rig, &menu);
        rig.click(&menu);
        on_screen(&rig, "playlist.menu.pitch");
        rig.click("playlist.menu.pitch");
        assert!(rig.app().session.view.piano.dialog.is_some(), "the pitch and stretch dialog");
        let unpitched = audio(&rig, 1);
        type_into(&mut rig, "transpose", 1.0);
        type_into(&mut rig, "stretch", 1.05);
        assert!(rig.has("piano.dialog.go"), "no 'piano.dialog.go' in the dialog: {:?}", rig.keys("piano.dialog"));
        rig.click("piano.dialog.go");
        // A stretch above 1 plays the clip slower, so it lasts longer.
        let pitched = audio(&rig, 1);
        assert!(
            rig.app().session.view.piano.dialog.is_none()
                && pitched.audio.transpose == 1.0
                && (pitched.audio.stretch - 1.05).abs() < 1e-6
                && pitched.len > unpitched.len,
            "{pitched:?}"
        );
    }
}

#[cfg(test)]
mod gesture_tests;
