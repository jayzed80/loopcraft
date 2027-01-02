//! The channel rack: a header with the group filter, then one row per instrument with mute, pan,
//! volume, mixer routing, the channel button (drag it to reorder), the selection light and the
//! step sequencer (or a miniature of the piano roll when the channel has melodic notes), and
//! under the rows the graph editor: a bar per step of the selected channel. Files and
//! instruments dragged out of the browser land on a row or between two.

use std::sync::Arc;

use craft::audio::ui::step_lane::{BeatGroups, StepCells, StepEdit, StepFace, StepLane, StepLaneOutput, StepValue};
use craft::behavior::{
    CancelReason, ColumnWidth, DragModifier, DragModifiers, DropOperation, EditEvent, EditEvents, IconId, NavShape, Proposal, Roving, Sense,
};
use craft::theme::variant::Emphasis;
use craft::theme::{ControlSize, Opacity, Rgba, Srgba, Variant, ensure_contrast, over, text_contrast_min};
use craft::ui::buttons::{ActiveLook, Button, ButtonOutput, IconButton, ToggleButton};
use craft::ui::choice::{GroupStyle, Switch, SwitchLook};
use craft::ui::contract::{
    Bind, Common, Component, Container, ContainerProps, Cx, Entry, Gap, LeastWidth, MemoProps, MemoView, Pad, PadEdges, PaintUi, Props as _, Role, Scroll,
    Show as _, ShowContainer as _, Sizing, Trigger,
};
use craft::ui::display::{Divider, Elide, Lamp, Picture, Shade, Text};
use craft::ui::layout::{CellAlign, GridFit};
use craft::ui::layout_components::{Grid, Row, Stack};
use craft::ui::list::ThumbAspect;
use craft::ui::menu::{Menu, MenuItem};
use craft::ui::pickers::Select;
use craft::ui::primitives::{ContentPainterCx, HAlign, PaintShape};
use craft::ui::runtime::drag::{self, DragPreview, DropMark, DropTarget, DropZone};
use craft::ui::runtime::env::{Env, WheelScope, with_env};
use craft::ui::runtime::measure;
use craft::ui::style::{DataColor, GlyphRole, RuleKind, StyleCx, TypeRole};
use craft::ui::text::{NumberFace, NumberField};
use craft::ui::value_drag::{AngleDial, DialDrag, DialFill, DialSize};
use egui::{CornerRadius, PointerButton, Pos2, Rect, Response, Ui, pos2, vec2};
use loopcraft_audio::channel::{self, MAX_EVENTS, Played, Tone};
use loopcraft_engine::{Session, prefs, steps};
use loopcraft_project::{Channel, ClipSource, Note, Plugin, PluginKind, Project, ROOT_KEY, STEP, drum_pads};
use serde_json::{Value, json};

use crate::dialogs::Then;
use crate::dock::PanelModel;
use crate::glyphs::Icon;
use crate::midi::MidiNote;
use crate::payload::DragPayload;
use crate::widgets::built_apart;
use crate::{FileDialog, LoopcraftApp, PluginTarget, gesture, mixer, widgets};

/// The lengths the header's length control steps through, in bars; 0 follows the notes.
const LENGTHS: [u32; 5] = [0, 1, 2, 4, 8];
/// The most steps a row shows (four bars of 4/4); longer patterns are edited in the piano roll.
const MAX_STEPS: u32 = 64;
/// Width of the channel name well in the sequencer. A rename never moves the beat columns.
const CHANNEL_NAME: LeastWidth = LeastWidth::Points(112);
/// Inset between the tool strip and the first row, also reserved by the tiled dock.
pub(super) const ROW_INSET: Pad = Pad::Regular;
/// Space between channels, shared with the tiled dock's height calculation.
pub(super) const ROW_GAP: Gap = Gap::Stack;

/// The row's lit steps as a bit mask, when its notes are steps: none longer than a step and no
/// two in one cell, at any key and however late within the cell. `None` means melodic notes,
/// which the row shows as a miniature of the piano roll.
fn step_mask(notes: &[Note]) -> Option<u64> {
    notes.iter().try_fold(0u64, |mask, n| {
        // Steps past the last one a row can show have no bit, and nothing to collide with.
        let bit = 1u64.checked_shl(n.start / STEP).unwrap_or(0);
        (n.len <= STEP && mask & bit == 0).then_some(mask | bit)
    })
}

/// How many step buttons a row of `pattern` has: one per sixteenth of its length, up to [`MAX_STEPS`].
pub(crate) fn steps_of(project: &Project, pattern: usize) -> u32 {
    (project.pattern_len(pattern) / STEP).clamp(1, MAX_STEPS)
}

/// Whether the rack can edit a row's `notes` as steps on a row of `steps` buttons (see
/// [`steps_of`], worked out once per pattern): they are steps (see [`step_mask`]) and each falls
/// on a button the row has.
pub(crate) fn fits(steps: u32, notes: &[Note]) -> bool {
    step_mask(notes).is_some() && notes.iter().all(|n| n.start / STEP < steps)
}

/// What the graph editor's bars edit.
#[derive(Clone, Copy, Default, PartialEq)]
pub(crate) enum Graph {
    #[default]
    Velocity,
    Pan,
    Pitch,
    Shift,
}

impl Graph {
    const ALL: [Graph; 4] = [Graph::Velocity, Graph::Pan, Graph::Pitch, Graph::Shift];

    /// The label, and the `step.set` parameter it stands for.
    fn names(self) -> (&'static str, &'static str) {
        match self {
            Graph::Velocity => ("Velocity", "velocity"),
            Graph::Pan => ("Pan", "pan"),
            Graph::Pitch => ("Pitch", "pitch"),
            Graph::Shift => ("Shift", "shift"),
        }
    }

    /// Whether bars grow from a centre line.
    fn bipolar(self) -> bool {
        matches!(self, Graph::Pan | Graph::Pitch)
    }

    /// The note's value as a fraction of the bar's height.
    fn frac(self, n: &Note) -> f32 {
        match self {
            Graph::Velocity => n.vel,
            Graph::Pan => (n.pan + 1.0) / 2.0,
            Graph::Pitch => (f32::from(n.key) - f32::from(ROOT_KEY) + 24.0) / 48.0,
            Graph::Shift => (n.start % STEP) as f32 / STEP as f32,
        }
        .clamp(0.0, 1.0)
    }

    /// A height on the bar as the parameter's own value.
    fn value(self, frac: f32) -> f32 {
        match self {
            Graph::Velocity | Graph::Shift => frac,
            Graph::Pan => frac * 2.0 - 1.0,
            Graph::Pitch => (frac * 48.0 - 24.0).round(),
        }
    }

    /// The values the bar holds, where an arrow goes to the next one: a semitone, a tick.
    fn choices(self) -> Option<usize> {
        match self {
            Graph::Pitch => Some(48),
            Graph::Shift => Some(STEP as usize),
            Graph::Velocity | Graph::Pan => None,
        }
    }

    /// Where the bar rests, as a fraction of its height: a new step's value.
    fn rest(self) -> f32 {
        match self {
            Graph::Velocity => Note::default().vel,
            Graph::Pan | Graph::Pitch => 0.5,
            Graph::Shift => 0.0,
        }
    }

    /// A height on the bar as a screen reader tells it.
    fn reading(self, frac: f32) -> String {
        let value = self.value(frac);
        match self {
            Graph::Velocity => format!("{:.0}%", value * 100.0),
            Graph::Pan if (value * 100.0).round() == 0.0 => "Centre".into(),
            Graph::Pan => format!("{:.0}% {}", value.abs() * 100.0, if value < 0.0 { "left" } else { "right" }),
            Graph::Pitch if value.abs() == 1.0 => format!("{value:+} semitone"),
            Graph::Pitch => format!("{value:+} semitones"),
            Graph::Shift => format!("{:.0}% of a step late", value * 100.0),
        }
    }
}

/// The channels the rack shows, by index ([`steps::shown`]).
pub(crate) fn shown(session: &Session) -> Vec<usize> {
    steps::shown(session).collect()
}

/// The dock and header need only the count. The unfiltered rack needs no scan.
pub(crate) fn shown_count(session: &Session) -> usize {
    if session.view.rack.filter.is_none() { session.project.channels.len() } else { steps::shown(session).count() }
}

/// The channel the rack preview's key `key` plays: one a key from C4 up, in the order the rack
/// shows them.
fn preview_channel(session: &Session, key: u8) -> Option<usize> {
    shown(session).get(usize::from(key.checked_sub(prefs::RACK_PREVIEW_KEY)?)).copied()
}

/// A key held on the rack preview's MIDI channel: the port and MIDI channel it came on, and the
/// note it plays, if any: the id of the rack's channel and what the note is let go by
/// (`channel.noteOn`'s `hold`, past the MIDI keys, so that it never ends a note a keyboard plays
/// on the same channel). A key that lands on no channel is held too, so that its key-up is the
/// preview's as well.
pub(crate) struct Previewed {
    port: Arc<str>,
    midi: u8,
    key: u8,
    note: Option<(u32, u8)>,
}

/// Ends the note a held key of the rack preview plays, on the channel it plays wherever that is
/// in the rack by now (one that is gone took its note with it).
fn let_go(app: &mut LoopcraftApp, note: Option<(u32, u8)>) {
    let Some((id, hold)) = note else { return };
    if let Some(channel) = app.session.project.channels.iter().position(|ch| ch.id == id) {
        app.exec("channel.noteOff", json!({"channel": channel, "hold": hold}));
    }
}

/// A key of a MIDI input that the rack preview holds, let go or pressed again, ends its note: by
/// the way it started, whatever the preview's channel or the performance pads take by now.
/// Whether that was all the key did (it came up).
pub(crate) fn release(app: &mut LoopcraftApp, port: &str, note: MidiNote) -> bool {
    let Some(at) = app.previewed.iter().position(|p| &*p.port == port && p.midi == note.channel && p.key == note.key) else {
        return false;
    };
    let held = app.previewed.swap_remove(at);
    let_go(app, held.note);
    note.vel == 0
}

/// Ends preview notes on ports outside the retained set: the MIDI inputs were connected again, and the key-up
/// of a key held through that may never come (its device was unplugged, or another took its name).
pub(crate) fn release_except(app: &mut LoopcraftApp, kept: &std::collections::BTreeSet<String>) {
    // Keep the key's route until its key-up or next strike, even after its voice has ended.
    for i in 0..app.previewed.len() {
        let Some(held) = app.previewed.get_mut(i) else { continue };
        if kept.contains(held.port.as_ref()) {
            continue;
        }
        let note = held.note.take();
        let_go(app, note);
    }
}

/// A key going down on the rack preview's MIDI channel (Settings ▸ MIDI) plays the channel it
/// lands on ([`preview_channel`]) at the pitch its steps play, until it comes up ([`release`]).
/// A release on this channel belongs to melodic playback only if that input started the note.
pub(crate) fn midi(app: &mut LoopcraftApp, port: &Arc<str>, note: MidiNote) -> bool {
    if prefs::rack_preview_channel() != Some(note.channel) {
        return false;
    }
    if note.vel == 0 {
        return !app.owns_melodic_note(port, note);
    }
    let target = preview_channel(&app.session, note.key).and_then(|channel| Some((channel, app.session.project.channels.get(channel)?.id)));
    // Each held note of a channel is let go by a hold of its own.
    let note_of = target.and_then(|(channel, id)| {
        let hold = (128..crate::piano::PREVIEW_HOLD).find(|hold| !app.previewed.iter().any(|p| p.note == Some((id, *hold))))?;
        Some((channel, id, hold))
    });
    if let Some((channel, _, hold)) = note_of {
        let vel = f32::from(prefs::velocity_of(port).apply(note.vel)) / 127.0;
        app.exec("channel.noteOn", json!({"channel": channel, "key": ROOT_KEY, "vel": vel, "hold": hold}));
    }
    app.previewed.push(Previewed { port: port.clone(), midi: note.channel, key: note.key, note: note_of.map(|(_, id, hold)| (id, hold)) });
    true
}

/// The most keys of a chord one arpeggio runs over, as the renderer has it.
const MAX_CHORD: usize = 16;

/// The ids of the channels that play a note at `tick`: the ones with a note written under the
/// playhead, and the ones a written note reaches as the renderer plays it ([`channel::written`]: the
/// channels layered under its own, the steps of its arpeggio, its echoes). The row lights go by
/// the notes, not by what is heard, so they show a channel playing however it is mixed.
/// shortcut: swing and a channel's time offset are left out (a light is at most a fraction of a
/// step early), and an echo that outlasts its pattern or clip is not followed past the end.
fn sounding(session: &Session, tick: f64) -> Vec<u32> {
    let (project, tick) = (&session.project, tick.max(0.0));
    let channels = &project.channels;
    let (mut ids, mut events, mut chord) = (Vec::new(), Vec::with_capacity(MAX_EVENTS), Vec::with_capacity(MAX_CHORD));
    // The notes of a pattern written from `from` on, with the playhead `at` ticks into it.
    let mut pattern = |index: usize, from: u32, at: f64| {
        for (id, notes) in project.patterns.get(index).into_iter().flat_map(|p| &p.notes) {
            // A channel that is muted (or not the soloed one) plays none of its notes, layers and all.
            let Some(row) = channels.iter().enumerate().position(|(i, c)| c.id == *id && project.channel_audible(i)) else { continue };
            let sounds = |n: &&Note| !n.muted && !n.slide;
            // A note that started further back than any of the channel's can still play is not expanded.
            let reach = channel::reach(channels, row, notes.iter().map(|n| n.len).max().unwrap_or(0)) + f64::from(STEP) + 1.0;
            let near = |n: &&Note| n.start >= from && f64::from(n.start) <= at && f64::from(n.start) + reach > at;
            // The notes by start (in the order written within one), so each note's chord is the
            // run it is in rather than a scan of the whole pattern.
            let mut by_start: Vec<Note> = notes.iter().filter(sounds).filter(near).cloned().collect();
            by_start.sort_by_key(|n| n.start);
            for (chord_notes, n) in by_start.chunk_by(|a, b| a.start == b.start).flat_map(|run| run.iter().map(move |n| (run, n))) {
                let seed = n.start.wrapping_mul(131).wrapping_add(*id);
                let played = Played {
                    key: n.key,
                    vel: n.vel,
                    pan: n.pan,
                    fine: n.fine.clamp(-100.0, 100.0) / 100.0,
                    cutoff: 0.0,
                    resonance: 0.0,
                    release: 0.0,
                    len: f64::from(n.len.max(1)),
                    seed,
                    porta: false,
                };
                events.clear();
                // On each instrument that arpeggiates (by its own setting) a chord is one arpeggio,
                // which its first note plays. (Which steps light goes by the keys alone: the tones'
                // filters are left out.)
                channel::written(
                    channels,
                    row,
                    (chord_notes.iter(), n),
                    0.0,
                    &mut chord,
                    |m| Tone::of(m.key),
                    |index, instrument, chord, len, room| {
                        channel::own_within(instrument, index, &played, chord, len, &mut events, room);
                    },
                );
                // A step lights for a whole sixteenth, however short its note.
                let lit = events.iter().filter(|e| {
                    let start = f64::from(n.start) + e.at;
                    start <= at && at < start + e.len.max(f64::from(STEP))
                });
                for id in lit.filter_map(|e| channels.get(e.channel)).map(|c| c.id) {
                    if !ids.contains(&id) {
                        ids.push(id);
                    }
                }
            }
        }
    };
    if !session.song_mode {
        pattern(session.pattern, 0, tick % f64::from(project.pattern_len(session.pattern).max(1)));
        return ids;
    }
    let mut audio = Vec::new();
    for clip in project.clips.iter().filter(|c| !c.muted && f64::from(c.start) <= tick && tick < f64::from(c.end())) {
        match clip.source {
            ClipSource::Pattern { index } => pattern(index, clip.offset, tick - f64::from(clip.start) + f64::from(clip.offset)),
            ClipSource::Audio { channel } => audio.push(channel),
            ClipSource::Automation { .. } => {}
        }
    }
    ids.extend(audio.into_iter().filter(|id| channels.iter().position(|c| c.id == *id).is_some_and(|i| project.channel_audible(i))));
    ids
}

/// What the rack's controls asked for in one pass, run once the pass's controls are all shown (a body that runs
/// twice, measuring first, asks twice; only the run that counts is applied).
enum Act {
    /// Runs a command.
    Run(&'static str, Value),
    /// Selects channel `channel` and opens the instrument of the channel with id `id`.
    Open { channel: usize, id: u32 },
    /// Asks for a text that the command takes as its `name`.
    Ask { title: &'static str, text: String, command: &'static str, params: Value },
    /// A row-menu item of channel `channel`: the channel is selected first, and a state file is picked before the
    /// command runs.
    Menu { channel: usize, command: &'static str, params: Value },
    /// The graph editor edits this.
    Graph(Graph),
}

/// Runs what the controls asked for. In a measuring run nothing runs; on a second pass of a frame the controls report
/// only that pass's own input, which is none, so nothing runs twice.
fn apply(app: &mut LoopcraftApp, ui: &Ui, acts: Vec<Act>) {
    if acts.is_empty() || !measure::effect(ui.ctx(), "rack::apply") {
        return;
    }
    for act in acts {
        match act {
            Act::Run(command, params) => {
                app.exec(command, params);
            }
            Act::Open { channel, id } => {
                app.exec("channel.select", json!({"channel": channel}));
                app.open_plugin(PluginTarget::Channel(id));
            }
            Act::Ask { title, text, command, params } => app.ask(title, &text, command, params),
            Act::Menu { channel, command, params } => {
                app.exec("channel.select", json!({"channel": channel}));
                // The state files are picked in the host's dialog; the answer runs the command with its `path`.
                match FileDialog::of_state(command) {
                    Some(dialog) => app.pick(dialog, Then::Run(command, params, None)),
                    None => {
                        app.exec(command, params);
                    }
                }
            }
            Act::Graph(kind) => app.rack_graph_kind = kind,
        }
    }
}

/// The rack's tools in its group header: the group filter, the swing, the pattern length and the graph editor's
/// switch.
pub fn tools(app: &mut LoopcraftApp, ui: &mut Ui) {
    if !compact_tools(ui) {
        show_tools(app, ui);
    }
}

/// A short, narrow tiled rack needs the full panel width for its tools. Wrapping them
/// beside the tab would consume the space for the first channel and the footer.
fn compact_tools(ui: &Ui) -> bool {
    let window = ui.ctx().content_rect();
    let control = Env::of(ui).tokens.size.control.md;
    window.height() < 16.0 * control && window.width() < 26.0 * control
}

fn show_tools(app: &mut LoopcraftApp, ui: &mut Ui) {
    // The dock aligns each wrapped line at its end. Give all four controls the same
    // origin for that measurement, including the small dial.
    with_env(
        ui,
        |overrides| {
            overrides.values.set(DialSize::Small);
        },
        |ui| header_tools(app, ui),
    );
}

fn header_tools(app: &mut LoopcraftApp, ui: &mut Ui) {
    let project = app.session.project.clone();
    let pattern = app.session.pattern;
    let groups = steps::groups(&project);
    let options: Vec<String> = ["All", "Unsorted"].into_iter().chain(groups.iter().copied()).map(str::to_string).collect();
    let current = match app.session.view.rack.filter.as_deref() {
        None => 0,
        Some("") => 1,
        Some(group) => groups.iter().position(|name| *name == group).map_or(0, |n| n + 2),
    };
    let mut acts = Vec::new();
    // (How many of the channels it shows, when not all, is in its tooltip.)
    let count = shown_count(&app.session);
    let hint = if count < project.channels.len() {
        format!("Channel group: the channels the rack shows ({count} of {} channels)", project.channels.len())
    } else {
        "Channel group: the channels the rack shows".to_string()
    };
    let entries: Vec<Entry<usize>> = options.iter().enumerate().map(|(n, label)| Entry::new(n, label.clone()).key(n.to_string())).collect();
    // Leave room for Swing beside the group name even in a narrow rack header.
    let filter = Select::new("Channel group", Bind::given(current), &entries).sizing(Sizing::Content).automation_key("rack.filter").tooltip(hint).show(ui);
    // Only a committed pick filters: the rows the keys pass through in the open list are proposals, and Escape puts
    // the value back.
    if let Some(n) = filter.events.committed().copied().filter(|n| *n != current) {
        let group = match n {
            0 => json!({}),
            1 => json!({"group": ""}),
            n => json!({"group": options.get(n)}),
        };
        acts.push(Act::Run("channel.filter", group));
    }

    let reading = widgets::percent(project.swing);
    let swing = AngleDial::new(Bind::given(f64::from(project.swing)).reset(0.0))
        .label("Swing")
        .range(0.0..=1.0)
        .step(0.001)
        .key_step(0.01)
        .shift_fine_arrows(true)
        .drag(DialDrag::Relative)
        .sweep(135.0)
        .fill(DialFill::FromStart)
        .tooltip(format!("Swing: {reading}. Delay every second step"))
        .value_text(reading)
        .automation_key("rack.swing")
        .show(ui);
    for (amount, key) in gesture::steps(&swing.events, "rack.swing") {
        acts.push(Act::Run("transport.swing", json!({"amount": amount, "drag": key})));
    }

    let bars = project.pattern_len(pattern) / project.bar_ticks().max(1);
    let set = project.patterns.get(pattern).map_or(0, |pat| pat.bars);
    let bars_label = |bars: u32| format!("{bars} bar{}", if bars == 1 { "" } else { "s" });
    let shown_as = if set == 0 { format!("Auto {bars}") } else { bars_label(bars) };
    let hint = "Pattern length: click for the next of auto, 1, 2, 4 and 8 bars; right-click to choose. Auto follows the notes";
    let length = Button::new(shown_as).automation_key("rack.length").tooltip(hint).show(ui);
    // A length that is none of the steps (set by a command) goes back to auto.
    let mut wanted = length.clicked().then(|| LENGTHS.iter().position(|len| *len == set).and_then(|at| LENGTHS.get(at + 1)).copied().unwrap_or(0));
    let menu = Menu::context("Pattern length", &length.response).automation_key("rack.length.menu").show(ui, |ui, _| {
        let mut picked = None;
        for len in LENGTHS {
            let label = if len == 0 { "Auto: follow the notes".to_string() } else { bars_label(len) };
            if MenuItem::new(label).automation_key(format!("rack.length.menu.{len}")).enabled(len != set).show(ui).ran {
                picked = Some(len);
            }
        }
        picked
    });
    wanted = wanted.or(menu.inner.flatten());
    if let Some(len) = wanted {
        acts.push(Act::Run("pattern.length", json!({"pattern": pattern, "bars": len})));
    }

    // The flag is the app's, so the body shows the strip in the same frame as the click.
    let _ = ToggleButton::new("Graph editor: velocity, pan, pitch and shift of the selected channel's steps", Bind::bound(&mut app.rack_graph))
        .icon(Icon::Mixer.id())
        .icon_only()
        .tooltip("Graph editor: velocity, pan, pitch and shift of the selected channel's steps")
        .automation_key("rack.graph")
        .show(ui);
    apply(app, ui, acts);
}

/// The notes channel `id` of `project` has in `pattern`.
fn notes_of(project: &Project, pattern: usize, id: u32) -> &[Note] {
    project.patterns.get(pattern).and_then(|pat| pat.notes.get(&id)).map_or(&[], Vec::as_slice)
}

/// What the rack shows this pass. The controls read the session, then `apply` performs their edits.
struct RackView<'a> {
    session: &'a Session,
    project: Arc<Project>,
    revision: u64,
    pattern: usize,
    /// The channels on show, by index.
    rows: Vec<usize>,
    /// The same name width on every row, chosen before the horizontal scroll takes the step lane.
    name_width: LeastWidth,
    name_offset: f32,
    selected: Vec<usize>,
    /// The ids of the channels playing now.
    lit: &'a [u32],
    /// The channel the rack is on.
    channel: usize,
    groups: Vec<String>,
    /// Steps a row shows.
    steps: u32,
    beats: BeatGroups,
    graph: bool,
    kind: Graph,
}

/// Size every routing field for the same range. A track change must not shift the steps.
fn routing_field(insert: usize, last: usize) -> NumberField<'static> {
    NumberField::new("Target mixer track", Bind::given(Some(insert as f64)))
        .range(0.0..=last as f64)
        .step(1.0)
        .floor_text("—")
        .look(craft::ui::text::FieldLook::Quiet)
        .face(NumberFace::Readout)
        .readout_role(TypeRole::Title)
        .readout_align(HAlign::End)
        .least_width(LeastWidth::Points(34))
        .fixed_decimals(0)
        .sizing(Sizing::Content)
        .scrub_axis(craft::behavior::Axis::Y)
        // A whole track per eight points from the press, in either direction.
        .desktop_scrub()
        .scrub_step(1.0 / 8.0)
        .scrub_decimals(0)
        .truncate_scrubbed()
        .pointer_modifiers(DragModifiers::new(Some(DragModifier::Shift), None))
}

impl<'a> RackView<'a> {
    fn of(session: &'a Session, ui: &Ui, lit: &'a [u32], graph: bool, kind: Graph) -> Self {
        let tokens = &Env::of(ui).tokens;
        let control = tokens.size.control.md;
        // Reserve room for the controls and a run of steps before the name takes its full width.
        // Measure a fixed four beats so editing or changing a pattern never moves the first step.
        let run = StepLane::new("", StepCells::Toggles(&[false; 16])).measure_in(ui, Proposal::Ideal);
        // The lamp, two icon dials, routing, activity light and selector. Keep the
        // four-beat run intact when the name can yield to it.
        let routing = routing_field(0, session.project.mixer.len().saturating_sub(1)).measure_in(ui, Proposal::Ideal);
        let name_offset = tokens.size.control.sm + 2.0 * tokens.size.icon.md + routing.x + 4.0 * tokens.space.gap.tight;
        // The passive playback pin sits between the name and selector. The selector's
        // square target ends where the step lane starts.
        let controls = name_offset + tokens.size.handle.sm + control + 2.0 * tokens.space.gap.tight;
        let width = (ui.available_width() - controls - run.x).max(3.0 * control).min(CHANNEL_NAME.points(tokens));
        let project = session.project.clone();
        let pattern = session.pattern;
        let beat = (project.beat_ticks() / STEP).max(1) as usize;
        let bar = (project.bar_ticks() / STEP).max(1) as usize;
        RackView {
            session,
            pattern,
            revision: session.rack_revision,
            rows: shown(session),
            name_width: LeastWidth::Points(width as u16),
            name_offset,
            selected: steps::selection(session),
            lit,
            channel: session.channel,
            groups: steps::groups(&project).iter().map(|group| group.to_string()).collect(),
            // One step per sixteenth of the pattern's length, which is whole bars of the time signature.
            steps: steps_of(&project, pattern),
            beats: BeatGroups::new(beat, bar),
            graph,
            kind,
            project,
        }
    }

    /// What a row's own controls work on: the selection when the row is part of it.
    fn targets(&self, i: usize) -> Vec<usize> {
        if self.selected.contains(&i) { self.selected.clone() } else { vec![i] }
    }

    /// The notes channel `id` has in the pattern shown.
    fn notes_of(&self, id: u32) -> &[Note] {
        notes_of(&self.project, self.pattern, id)
    }
}

/// A Craft lane owns the press, including keyboard focus, cancellation and its undo key.
/// Other lanes preview the same stroke. Commit those steps only on release so cancelling
/// an erasure never has to reconstruct another channel's pitched or shifted notes.
#[derive(Default)]
pub(crate) struct StepStroke {
    active: Option<Crossing>,
}

struct Crossing {
    sweep: widgets::Sweep,
    source: u32,
    pattern: usize,
    on: bool,
    // Changed step bits by channel id, so moving a channel never retargets a stroke.
    pending: std::collections::BTreeMap<u32, u64>,
}

impl StepStroke {
    fn preview(&self, channel: u32, mask: u64) -> u64 {
        let Some(stroke) = self.active.as_ref() else { return mask };
        let Some(bits) = stroke.pending.get(&channel) else { return mask };
        if stroke.on { mask | bits } else { mask & !bits }
    }

    fn follow(&mut self, ui: &Ui, view: &RackView<'_>, lanes: &[(u32, StepLaneOutput)], acts: &mut Vec<Act>) {
        for (channel, lane) in lanes {
            if let Some(EditEvent::Begin { id, .. }) = &lane.edit
                && let Some(press) = widgets::Sweep::presses_on(ui, &lane.response, &[PointerButton::Primary, PointerButton::Secondary]).first().copied()
                && let Some(i) = view.project.channels.iter().position(|ch| ch.id == *channel)
            {
                let mut sweep = widgets::Sweep::default();
                sweep.press(ui, press, gesture::drag_key(&format!("rack.{i}.steps"), *id));
                self.active =
                    Some(Crossing { sweep, source: *channel, pattern: view.pattern, on: press.button == PointerButton::Primary, pending: Default::default() });
            }
        }
        let Some(mut stroke) = self.active.take() else { return };
        let Some((_, owner)) = lanes.iter().find(|(id, _)| *id == stroke.source) else { return };
        // A drag beginning on an already lit step can change only the other rows.
        // The lane reports Unchanged for its own row on that release.
        if stroke.pattern != view.pattern || matches!(&owner.edit, Some(EditEvent::Cancel { reason, .. }) if *reason != CancelReason::Unchanged) {
            return;
        }
        let (swept, ..) = stroke.sweep.take(ui, &owner.response, false);
        for part in swept {
            for (id, lane) in lanes.iter().filter(|(id, _)| *id != stroke.source) {
                if !part.path.iter().any(|&(a, b)| Rect::from_two_pos(a, b).intersects(lane.response.interact_rect)) {
                    continue;
                }
                let visible: Vec<_> = lane.places.iter().map(|(_, rect)| rect.intersect(lane.response.interact_rect)).collect();
                for index in widgets::swept_over(ui.ctx(), lane.response.layer_id, &part.path, &visible) {
                    if let Some(&(step, _)) = lane.places.get(index)
                        && step < u64::BITS as usize
                    {
                        *stroke.pending.entry(*id).or_default() |= 1u64 << step;
                    }
                }
            }
            if part.finished() {
                for &i in &view.rows {
                    let Some(ch) = view.project.channels.get(i) else { continue };
                    let Some(&bits) = stroke.pending.get(&ch.id) else { continue };
                    let Some(mask) = step_mask(view.notes_of(ch.id)) else { continue };
                    for step in 0..view.steps {
                        let bit = 1u64 << step;
                        if bits & bit != 0 && (mask & bit != 0) != stroke.on {
                            acts.push(Act::Run("channel.step", json!({"channel": i, "step": step, "on": stroke.on, "drag": part.key})));
                        }
                    }
                }
                return;
            }
        }
        let button = if stroke.on { PointerButton::Primary } else { PointerButton::Secondary };
        if !matches!(owner.edit, Some(EditEvent::Commit { .. } | EditEvent::Cancel { .. })) && ui.input(|input| input.pointer.button_down(button)) {
            self.active = Some(stroke);
        }
    }
}

/// The step editor can have a provisional stroke independent of the project.
impl StepStroke {
    pub(super) fn in_progress(&self) -> bool {
        self.active.is_some()
    }
}

/// The only playback input to the rack. Keep the rows between changes of the playing lamps.
pub(super) fn lights(app: &LoopcraftApp) -> Vec<u32> {
    if app.transport.playing { sounding(&app.session, app.transport.tick) } else { Vec::new() }
}

pub(super) fn layout_key(app: &LoopcraftApp, ui: &Ui) -> u64 {
    let rack = &app.session.view.rack;
    use std::hash::{DefaultHasher, Hash, Hasher};
    let mut state = DefaultHasher::new();
    (shown_count(&app.session), app.session.project.mixer.len()).hash(&mut state);
    // A file or an instrument can finish loading without a project edit. Only lock the renderer for racks
    // with hosted instruments when checking whether their warnings changed.
    let hosts = std::cell::LazyCell::new(|| app.session.with_renderer(|r| r.hosts()));
    for plugin in app.session.project.channels.iter().map(|ch| &ch.plugin) {
        match &plugin.hosted {
            Some(hosted) => hosts.failure(hosted.uid).hash(&mut state),
            None => missing_file(&app.session, plugin).hash(&mut state),
        }
    }
    (app.session.pattern, &rack.filter, &rack.selected, app.rack_graph, app.rack_graph_kind as u8, compact_tools(ui)).hash(&mut state);
    state.finish()
}

/// The rack's body: the rows, the graph editor when it is open, and the footer that adds a channel.
pub(super) fn show(app: &mut LoopcraftApp, ui: &mut Ui, model: PanelModel, lights: &[u32]) {
    let pattern = app.session.pattern;
    app.rack_stamps.follow(
        &app.session.project,
        app.session.project.channels.len(),
        |p| p.channels.iter().any(|ch| ch.solo),
        |a, b, i| {
            let id = b.channels.get(i).map_or(0, |ch| ch.id);
            a.channels.get(i) == b.channels.get(i) && notes_of(a, pattern, id) == notes_of(b, pattern, id)
        },
    );
    let length = app.session.project.pattern_len(pattern);
    // The rows bring their own inset, so the footer follows the last one a row's gap below it.
    let body = Stack::new().fill().gap(Gap::None).show(ui, |ui, _| {
        if compact_tools(ui) {
            // Keep one line below the tab. A long user-defined group can scroll sideways.
            built_apart(|| Row::new().fill_width().gap(Gap::Tight).scroll(Scroll::horizontal()).center_line()).show(ui, |ui, _| show_tools(app, ui));
        }
        let view = RackView::of(&app.session, ui, lights, app.rack_graph, app.rack_graph_kind);
        // The rows scroll both ways (a long row of steps is reached sideways, and steps out of sight are not described);
        // the footer stays at the panel's foot, in reach however short the window.
        let rows = Stack::new().fill().pad(ROW_INSET).pad_edges(PadEdges::Block).scroll(Scroll::both()).show(ui, |ui, _| {
            let mut acts = Vec::new();
            let mut graph_lead = ColumnWidth::Content;
            let mut lanes = Vec::new();
            let grid = RackGrid::new(view.rows.len(), ROW_GAP.points(ui)).show(ui, |ui, _| {
                let mut acts = Vec::new();
                // Only the rows in sight are built and described: the first row measures the height every row has,
                // and a row wholly out of the visible region is left as that much room.
                let mut row_height: Option<f32> = None;
                let gap = ROW_GAP.points(ui);
                for &i in &view.rows {
                    if let Some(ch) = view.project.channels.get(i) {
                        let (top, view_rect) = (ui.cursor().top(), ui.clip_rect());
                        if let Some(height) = row_height
                            && (top > view_rect.bottom() || top + height < view_rect.top())
                        {
                            ui.allocate_space(egui::vec2(ui.available_width(), height));
                            continue;
                        }
                        let next = view.rows.iter().skip_while(|row| **row != i).nth(1).copied().unwrap_or(i + 1);
                        let inputs = RowInputs {
                            model,
                            stamp: app.rack_stamps.of(i),
                            i,
                            next,
                            playing: view.lit.contains(&ch.id),
                            steps: view.steps,
                            length,
                            beats: (view.beats.per_beat, view.beats.per_bar),
                            width: view.name_width.points(&Env::of(ui).tokens),
                            view: &view,
                            ch,
                            stroke: &app.rack_stroke,
                            lanes: &mut lanes,
                            acts: &mut acts,
                        };
                        // A row's pan and volume knobs are icon sized, as small as production's.
                        let lead = with_env(
                            ui,
                            |overrides| {
                                overrides.values.set(DialSize::Icon);
                            },
                            |ui| MemoView::new(("rack.row", i), inputs, row).shown_out_of_view().layout_version(model.layout).show(ui),
                        );
                        if let Some(width) = lead.flatten() {
                            graph_lead = ColumnWidth::Fixed(width);
                        }
                        if row_height.is_none() {
                            // allocate_space adds the row gap itself when skipping a channel.
                            row_height = Some((ui.cursor().top() - top - gap).max(1.0));
                        }
                    }
                }
                acts
            });
            acts.extend(grid.inner.into_iter().flatten());
            if measure::effect(ui.ctx(), "rack::step_stroke") {
                app.rack_stroke.follow(ui, &view, &lanes, &mut acts);
            }
            if view.graph {
                acts.extend(graph(ui, &view, graph_lead));
            }
            (acts, ui.cursor().top())
        });
        let tail = view.rows.last().map_or(0, |last| last + 1);
        let (mut acts, bottom) = rows.inner.unwrap_or_default();
        let mut blank = rows.output.rect.intersect(ui.clip_rect());
        blank.min.y = blank.top().max(bottom);
        acts.extend(RowDrop::append(tail, blank).offer(ui, &rows.output));
        // Keep the add action under the channel names, even for an empty rack.
        // In a narrow dock the button takes priority over the leading space.
        let tokens = &Env::of(ui).tokens;
        let before = view.name_offset;
        let width = view.name_width.points(tokens).min(ui.available_width());
        let lead = before.min((ui.available_width() - width).max(0.0));
        let foot = Grid::of_columns(vec![ColumnWidth::Fixed(lead), ColumnWidth::Fixed(width)]).fit(GridFit::Fixed).gap(Gap::None).show(ui, |ui, _| {
            Stack::new().show(ui, |_, _| {});
            footer(ui, tail)
        });
        acts.extend(foot.inner.into_iter().flatten());
        acts
    });
    apply(app, ui, body.inner.unwrap_or_default());
}

/// One row replays until its own channel changes: a knob dragged in one row leaves the others as they are.
#[derive(MemoProps)]
struct RowInputs<'a> {
    model: PanelModel,
    /// Its channel's own.
    stamp: u64,
    i: usize,
    /// The channel of the row below, which a drop on the gap goes before.
    next: usize,
    playing: bool,
    steps: u32,
    /// The pattern's, which the notes' miniature spans: longer than the steps a row has room for.
    length: loopcraft_project::Tick,
    beats: (usize, usize),
    width: f32,
    #[memo_props(covered_by = "model", reason = "the layout key tracks the selection, the pattern and the groups' filter; menus run live")]
    view: &'a RackView<'a>,
    #[memo_props(covered_by = "stamp", reason = "the stamp moves with the channel, its notes and whether it sounds")]
    ch: &'a Channel,
    #[memo_props(covered_by = "model", reason = "a stroke in progress runs every row live")]
    stroke: &'a StepStroke,
    #[memo_props(covered_by = "model", reason = "written only: a lane reports in a stroke, which runs live")]
    lanes: &'a mut Vec<(u32, StepLaneOutput)>,
    #[memo_props(covered_by = "model", reason = "written only: a row under the pointer or the keyboard runs")]
    acts: &'a mut Vec<Act>,
}

/// One row of the rack: channel `i`'s controls, then its steps or its notes' miniature. With the graph open, the width
/// before the steps, which the graph's bars stand under.
fn row(inputs: &mut RowInputs<'_>, ui: &mut Ui) -> Option<f32> {
    let RowInputs { i, next, view, ch, stroke, .. } = *inputs;
    let lanes = &mut *inputs.lanes;
    let mut graph_lead = None;
    // To a screen reader a row is a group named by its channel, and its controls are named by what they are within it:
    // `Volume` in `Kick, channel 1`.
    let group = format!("{}, channel {}", ch.name, i + 1);
    let shown = built_apart(|| Row::new().gap(Gap::None).label(group)).show(ui, |ui, _| {
        let mut acts = Vec::new();
        let id = |what: &str| format!("rack.{i}.{what}");

        let roving = Roving::new(NavShape::Flat).grid_row("rack.controls").vertical_members(true).keeps_lead_moves();
        let controls = Row::new().gap(Gap::Tight).roving(roving).show(ui, |ui, _| {
            let mut acts = Vec::new();
            let audible = view.project.channel_audible(i);
            let standard = StyleCx::of_env(ui.ctx(), &Env::of(ui)).contrast() == craft::theme::Contrast::Standard;
            // The compact lamp keeps the same square target. In high contrast let the mark fill it.
            let mute = Switch::new(Bind::given(audible))
                .look(if standard { SwitchLook::Lamp } else { SwitchLook::FieldLamp })
                .size(ControlSize::Sm)
                .label("Audible")
                .automation_key(id("mute"))
                .tooltip("Mute: click to mute, right-click to solo")
                .show(ui);
            if mute.value().is_some() {
                acts.push(Act::Run("channel.set", json!({"channels": view.targets(i), "muted": !ch.muted})));
            }
            // Right-click toggles solo immediately. The Menu key and screen readers get the labelled choice.
            let solo = widgets::right_clicked(&mute.response)
                || Menu::context("Solo", &mute.response)
                    .automation_key(id("mute.menu"))
                    .show(ui, |ui, _| MenuItem::new(if ch.solo { "Unsolo" } else { "Solo" }).automation_key(id("mute.menu.solo")).show(ui).ran)
                    .inner
                    .unwrap_or(false);
            if solo {
                acts.push(Act::Run("channel.set", json!({"channels": view.targets(i), "solo": !ch.solo})));
            }

            let reading = mixer::pan_reading(ch.pan);
            let pan = AngleDial::new(Bind::given(f64::from(ch.pan)).reset(0.0))
                .label("Panning")
                .range(-1.0..=1.0)
                .step(0.001)
                .key_step(0.02)
                .shift_fine_arrows(true)
                .drag(DialDrag::Relative)
                .sweep(135.0)
                .fill(DialFill::FromCentre)
                .tooltip(format!("Channel panning: {reading}"))
                .value_text(reading)
                .automation_key(id("pan"))
                .show(ui);
            for (v, key) in gesture::steps(&pan.events, &id("pan")) {
                acts.push(Act::Run("channel.set", json!({"channel": i, "pan": v, "drag": key})));
            }
            let menu = Menu::context("Panning", &pan.response)
                .automation_key(id("pan.menu"))
                .show(ui, |ui, _| mixer::target_menu(ui, &id("pan"), json!({"type": "channel-pan", "channel": ch.id})));
            acts.extend(menu.inner.flatten().map(|(command, params)| Act::Run(command, params)));

            let reading = widgets::percent(ch.volume);
            let volume = AngleDial::new(Bind::given(f64::from(ch.volume)).reset(0.78))
                .label("Volume")
                .range(0.0..=1.0)
                .step(0.001)
                .key_step(0.01)
                .shift_fine_arrows(true)
                .drag(DialDrag::Relative)
                .sweep(135.0)
                .fill(DialFill::FromStart)
                .tooltip(format!("Channel volume: {reading}"))
                .value_text(reading)
                .automation_key(id("volume"))
                .show(ui);
            for (v, key) in gesture::steps(&volume.events, &id("volume")) {
                acts.push(Act::Run("channel.set", json!({"channel": i, "volume": v, "drag": key})));
            }
            let menu = Menu::context("Volume", &volume.response)
                .automation_key(id("volume.menu"))
                .show(ui, |ui, _| mixer::target_menu(ui, &id("volume"), json!({"type": "channel-volume", "channel": ch.id})));
            acts.extend(menu.inner.flatten().map(|(command, params)| Act::Run(command, params)));

            let last = view.project.mixer.len().saturating_sub(1);
            // The wheel turns the routing box under the pointer, focused or not.
            let insert = with_env(
                ui,
                |overrides| overrides.wheel = Some(WheelScope::Free),
                |ui| {
                    routing_field(ch.insert, last)
                        .automation_key(id("insert"))
                        .tooltip("Target mixer track. Drag up or down, holding Shift for fine control, or turn the wheel. — is the master.")
                        .show(ui)
                },
            );
            for (v, key) in gesture::steps(&insert.edit.events, &id("insert")) {
                let target = v.map(|v| (v.round().max(0.0) as usize).min(last));
                if let Some(target) = target.filter(|target| *target != ch.insert) {
                    acts.push(Act::Run("channel.set", json!({"channel": i, "insert": target, "drag": key})));
                }
            }
            let name = built_apart(|| Stack::new().width(view.name_width)).show(ui, |ui, _| channel_button(ui, view, i, ch));
            acts.extend(name.inner.unwrap_or_default());
            // The level is reported to assistive technology, but only playback can change it.
            Lamp::new("Playing", if view.lit.contains(&ch.id) { 1.0 } else { 0.0 })
                .tone(craft::theme::variant::Tone::Accent)
                .pin()
                .automation_key(id("playing"))
                .show(ui);

            let on = view.selected.contains(&i);
            // Keep the full square target beside the steps. The narrow light thickens when
            // selected, and high contrast retains the larger square and check marks.
            let mark = if !standard {
                IconId::new(if on { "check" } else { "square" })
            } else if on {
                Icon::ChannelSelected.id()
            } else {
                Icon::ChannelSelector.id()
            };
            let select = IconButton::new(mark)
                .label("Selected")
                .selected(on)
                .automation_key(id("select"))
                .tooltip("Channel selector: click to select, Ctrl+click to add or take away, Shift+click up to here, right-click for all");
            let select = if standard {
                with_env(
                    ui,
                    |overrides| {
                        overrides.values.set(ActiveLook::Indicator);
                    },
                    |ui| select.glyphs(GlyphRole::ToolRail).show(ui),
                )
            } else {
                select.show(ui)
            };
            if let Some(picked) = selection(view, i, &select) {
                // The row clicked takes the focus, unless the click took it out of the selection: then
                // it stays where it is if it can, else goes to the last selected row on show.
                let focus = [i, view.channel].into_iter().find(|row| picked.contains(row));
                let focus = focus.or_else(|| picked.iter().rev().copied().find(|row| view.rows.contains(row)));
                acts.push(Act::Run("channel.selectMany", json!({"channels": picked, "channel": focus})));
            }

            acts
        });
        acts.extend(controls.inner.unwrap_or_default());
        let steps = Row::new().roving(Roving::new(NavShape::Flat).grid_row("rack.steps").keeps_lead_moves()).show(ui, |ui, _| {
            let mut acts = Vec::new();
            let notes = view.notes_of(ch.id);
            match step_mask(notes) {
                Some(mask) => {
                    let mask = stroke.preview(ch.id, mask);
                    let bools: Vec<bool> = (0..view.steps).map(|step| mask >> step & 1 == 1).collect();
                    // Unlabelled: its steps are "Step n" in the row's group.
                    let lane = StepLane::new("", StepCells::Toggles(&bools))
                        .face(StepFace::InsetToggles)
                        .beats(view.beats)
                        .automation_key(format!("rack.{i}"))
                        .tooltip("Step: click or drag across to switch on, with the right button to switch off")
                        .show(ui);
                    for (edit, key) in lane.edit.clone().map(|edit| gesture::steps(&EditEvents::from(edit), &format!("rack.{i}.steps"))).unwrap_or_default() {
                        for (step, value) in edit.changed {
                            if let StepValue::On(on) = value {
                                acts.push(Act::Run("channel.step", json!({"channel": i, "step": step, "on": on, "drag": key})));
                            }
                        }
                    }
                    if (stroke.active.is_some() || lane.edit.is_some()) && !measure::active(ui.ctx()) {
                        lanes.push((ch.id, lane));
                    }
                }
                None => {
                    let project = Arc::clone(&view.project);
                    let pattern = view.pattern;
                    // Keep the original rack's highlight for single-pixel notes. Also
                    // check it against the actual well for light themes and custom colours.
                    let env = Env::of(ui);
                    let style = StyleCx::of_env(ui.ctx(), &env);
                    let well = style.tokens.color.surface.sunken;
                    let highlight = egui::Color32::from(widgets::srgba_of(ch.color)).gamma_multiply(1.4);
                    let ink = ensure_contrast(Rgba::from(highlight), well, text_contrast_min(style.contrast()));
                    let color = egui::Color32::from(Srgba::from(ink));
                    // The preview occupies the same beats as the rows above and below it. Measure
                    // the lane at this density instead of guessing a thumbnail aspect from the count.
                    let cells = vec![false; view.steps as usize];
                    let lane = StepLane::new("", StepCells::Toggles(&cells)).measure_in(ui, Proposal::Ideal);
                    let aspect = ThumbAspect::of_size(lane.x, lane.y);
                    let notes = Grid::of_columns(vec![ColumnWidth::Fixed(lane.x)]).fit(GridFit::Fixed).show(ui, |ui, _| {
                        let miniature = Picture::painter("Notes", aspect, |cx, rect| {
                            mini_notes(cx, rect, &project, view.revision, pattern, NotePreview::Channel(ch.id), color);
                        });
                        Button::new("Notes")
                            .picture_face(miniature)
                            .tint(well)
                            .sizing(Sizing::FillWidth)
                            .automation_key(id("notes"))
                            .tooltip("Click to edit these notes in the piano roll")
                            .show(ui)
                            .clicked()
                    });
                    if notes.inner.unwrap_or(false) {
                        acts.push(Act::Run("channel.select", json!({"channel": i})));
                        acts.push(Act::Run("view.pianoRoll", json!({"open": true})));
                    }
                }
            }
            acts
        });
        // Keep the space before the step lane, including the inter-group gap and fractional
        // points. A row may run in either direction or sit partly outside its scroll view.
        if view.graph && steps.output.rect.is_positive() && controls.output.rect.is_positive() {
            let lanes = steps.output.rect;
            graph_lead = Some(controls.output.rect.union(lanes).width() - lanes.width());
        }
        acts.extend(steps.inner.unwrap_or_default());
        acts
    });
    inputs.acts.extend(shown.inner.unwrap_or_default());
    // The row takes drops over its own rect as laid out; a measuring run has no place to take one at.
    if measure::effect(ui.ctx(), "rack::row_drop") {
        let rect = shown.output.rect;
        // Each row takes half the gap on either side. Both halves insert at the same
        // boundary, while the middle that replaces an instrument stays the visible row's.
        let reach = rect.expand2(vec2(0.0, ROW_GAP.points(ui) / 2.0)).intersect(ui.clip_rect());
        let target = RowDrop { rect, reach, channel: i, kind: Some(ch.plugin.kind), next };
        inputs.acts.extend(target.offer(ui, &shown.output));
    }
    graph_lead
}

/// The rows the selector's click picks, or `None` when it was not clicked: right-click picks all the rows on show (again,
/// back to this one), Shift+click the rows from the focused one to this, Ctrl+click adds or takes this one away (never
/// leaving none), and a plain click this one alone.
fn selection(view: &RackView<'_>, i: usize, select: &ButtonOutput) -> Option<Vec<usize>> {
    let selected = &view.selected;
    if select.context {
        return Some(if view.rows.iter().all(|row| selected.contains(row)) { vec![i] } else { view.rows.clone() });
    }
    if !select.clicked() {
        return None;
    }
    if select.mods.shift {
        let (from, to) = (view.channel.min(i), view.channel.max(i));
        return Some(view.rows.iter().copied().filter(|row| (from..=to).contains(row)).collect());
    }
    if select.mods.cmd {
        // The edit starts from every stored mark while the focused channel is one of them, so the
        // ones the filter hides stay selected, and what shows as selected says whether `i` goes.
        let channels = &view.session.project.channels;
        let marked = |row: &usize| channels.get(*row).is_some_and(|c| view.session.view.rack.selected.contains(&c.id));
        let base: Vec<usize> = if marked(&view.channel) { (0..channels.len()).filter(marked).collect() } else { selected.clone() };
        let rows: Vec<usize> = base.into_iter().filter(|row| *row != i).chain((!selected.contains(&i)).then_some(i)).collect();
        return Some(rows).filter(|rows| rows.iter().any(|row| view.rows.contains(row)));
    }
    Some(vec![i])
}

/// The first file `plugin` plays that did not load.
fn missing_file<'a>(session: &Session, plugin: &'a Plugin) -> Option<&'a str> {
    let missing = |path: &&String| match plugin.kind {
        PluginKind::SoundFont => session.soundfont(path).is_none(),
        _ => session.sample(path).is_none(),
    };
    plugin.files().find(missing).map(String::as_str)
}

fn load_problem(session: &Session, plugin: &Plugin) -> Option<String> {
    if let Some(hosted) = &plugin.hosted {
        return session.with_renderer(|r| r.hosts()).failure(hosted.uid).map(str::to_owned);
    }
    let path = missing_file(session, plugin)?;
    let file = std::path::Path::new(path).file_name().and_then(|name| name.to_str()).unwrap_or(path);
    if plugin.kept_out.contains(path) {
        return Some(format!("{file}: {}", loopcraft_project::LEFT_OUT));
    }
    Some(format!("{file} not found"))
}

// Button's built-in outlines cover neutral and accent. Bind the theme's error outline to this button explicitly.
const LOAD_ERROR: Variant = Variant::Custom(craft::theme::CustomVariant::new::<craft::ui::buttons::button::ButtonStyleKey>("loopcraft.load-error", |tokens| {
    craft::theme::VariantLook::of(Emphasis::Outline, craft::theme::variant::Tone::Bad, tokens)
}));

/// The channel button of row `i`: a click selects the channel and opens its instrument, a drag moves the row where
/// the line shows (a `RowMove` drag that the rack's grid takes), and a right-click opens the row menu.
fn channel_button(ui: &mut Ui, view: &RackView<'_>, i: usize, ch: &Channel) -> Vec<Act> {
    let mut acts = Vec::new();
    // Give Button the final opaque face so it can choose a contrasting label.
    let colors = &Env::of(ui).tokens.color;
    let color = Rgba::from(widgets::srgba_of(ch.color));
    // The rack mixes two parts channel colour with three parts control surface.
    let face = over(color.faded(0.4), colors.surface.control);
    let tint = if view.channel == i {
        let highlight = over(colors.text.normal.faded(Opacity::TINT), colors.surface.control);
        over(highlight.faded(Opacity::TINT), face)
    } else {
        face
    };
    let hint = "Channel: click to open the instrument, drag up or down to move it, right-click for more";
    let name = if let Some(why) = load_problem(view.session, &ch.plugin) {
        // Keep the channel action, focus and drag target. The mark also reads without colour.
        Button::new(format!("! {}, channel {} — Open instrument — {why}", ch.name, i + 1))
            .painted(format!("! {}", ch.name))
            .variant(LOAD_ERROR)
            .tooltip(format!("{why} — {hint}"))
    } else {
        Button::new(format!("{}, channel {}", ch.name, i + 1))
            .painted(ch.name.clone())
            .tint(tint)
            .stripe(DataColor::new(egui::Color32::from(Srgba::from(over(colors.text.normal.faded(0.25), color)))))
            .tooltip(hint)
    }
    .text_role(TypeRole::Body)
    .sizing(Sizing::FillWidth)
    .align(HAlign::Start)
    .selected(view.channel == i)
    .drag_source(RowMove(i), DragPreview::Named(ch.name.clone().into()))
    .automation_key(format!("rack.{i}.name"));
    // The current channel and the multi-selection are independent.
    let name = if view.channel == i { name.trailing_icon(Icon::Left.id()) } else { name };
    let name = name.show(ui);
    if name.clicked() {
        acts.push(Act::Open { channel: i, id: ch.id });
    }
    let menu = format!("rack.{i}.menu");
    let picked = Menu::context(format!("{}, channel {}", ch.name, i + 1), &name.response)
        .automation_key(menu.clone())
        .show(ui, |ui, _| row_menu(ui, view, i, ch, &menu));
    match picked.inner.flatten() {
        Some(RowPick::Run(command, params)) => acts.push(Act::Menu { channel: i, command, params }),
        Some(RowPick::Rack(command, params)) => acts.push(Act::Run(command, params)),
        Some(RowPick::Rename) => acts.push(Act::Ask { title: "Rename channel", text: ch.name.clone(), command: "channel.set", params: json!({"channel": i}) }),
        Some(RowPick::NewGroup) => {
            acts.push(Act::Ask { title: "New channel group", text: String::new(), command: "channel.group", params: json!({"channels": view.targets(i)}) })
        }
        None => {}
    }
    acts
}

/// What the row menu picked.
enum RowPick {
    /// A command on the row's channel, which is selected first.
    Run(&'static str, Value),
    /// A command on the rack as a whole, run with the selection as it is.
    Rack(&'static str, Value),
    Rename,
    NewGroup,
}

/// Each port offers all MIDI channels or one of the sixteen. Keep a saved assignment
/// reachable even after the user turns its input off in Settings.
fn input_menu(ui: &mut Ui, i: usize, ch: &Channel, menu: &str) -> Option<RowPick> {
    let key = format!("{menu}.input");
    let mut picked = None;
    Menu::submenu_row_keyed(ui, "Receive notes from", key.clone(), true, None, |ui, _| {
        let selected = MenuItem::new("Selected channel").radio_mark(ch.input.is_none()).automation_key(format!("{key}.selected"));
        if selected.show(ui).ran {
            picked = Some(RowPick::Run("channel.input", json!({"channel": i, "port": ""})));
        }
        Divider::horizontal().show(ui);
        let mut ports: Vec<_> = prefs::stored().midi_inputs.into_iter().collect();
        if let Some(input) = &ch.input
            && !ports.contains(&input.port)
        {
            ports.push(input.port.clone());
        }
        if ports.is_empty() {
            MenuItem::new("No MIDI input is on (Settings ▸ MIDI)").automation_key(format!("{key}.none")).enabled(false).show(ui);
        }
        for (n, port) in ports.iter().enumerate() {
            let port_key = format!("{key}.{n}");
            Menu::submenu_row_keyed(ui, craft::keymap::mnemonic::literal(port), port_key.clone(), true, None, |ui, _| {
                for midi in std::iter::once(None).chain((0..16).map(Some)) {
                    let (item, label) = match midi {
                        None => ("all".to_string(), "All MIDI channels".to_string()),
                        Some(m) => (format!("ch{}", m + 1), format!("MIDI channel {}", m + 1)),
                    };
                    let on = ch.input.as_ref().is_some_and(|input| input.port == *port && input.channel == midi);
                    if MenuItem::new(label).radio_mark(on).automation_key(format!("{port_key}.{item}")).show(ui).ran {
                        picked = Some(RowPick::Run("channel.input", json!({"channel": i, "port": port, "midiChannel": midi.map(|m| m + 1)})));
                    }
                }
            });
        }
    });
    picked
}

/// The rows of channel `i`'s menu `menu`; the item picked.
fn row_menu(ui: &mut Ui, view: &RackView<'_>, i: usize, ch: &Channel, menu: &str) -> Option<RowPick> {
    let project = &view.project;
    let targets = view.targets(i);
    let mut picked = None;
    let item = |ui: &mut Ui, key: &str, label: &str| MenuItem::new(label.to_string()).automation_key(format!("{menu}.{key}")).show(ui).ran;
    if item(ui, "rename", "Rename…") {
        picked = Some(RowPick::Rename);
    }
    if let Some(color) = widgets::color_menu(ui, menu, ch.color) {
        picked = Some(RowPick::Run("channel.set", json!({"channels": targets, "color": color})));
    }
    let mut moved = None;
    Menu::submenu_row_keyed(ui, "Move to group", format!("{menu}.group"), true, None, |ui, _| {
        for (n, group) in ["Unsorted"].into_iter().chain(view.groups.iter().map(String::as_str)).enumerate() {
            if MenuItem::new(group.to_string()).automation_key(format!("{menu}.group{n}")).show(ui).ran {
                moved = Some(RowPick::Run("channel.group", json!({"channels": targets, "group": if n == 0 { "" } else { group }})));
            }
        }
        Divider::horizontal().show(ui);
        if MenuItem::new("New group…").automation_key(format!("{menu}.newGroup")).show(ui).ran {
            moved = Some(RowPick::NewGroup);
        }
    });
    picked = input_menu(ui, i, ch, menu).or(moved).or(picked);
    // The channels layered under this one, by index, and with the selected ones added.
    let layer: Vec<usize> = ch.settings.layer.iter().filter_map(|child| project.channels.iter().position(|c| c.id == *child)).collect();
    let layered: Vec<usize> = layer.iter().chain(&view.selected).copied().filter(|child| *child != i).collect();
    for (label, command, params) in [
        ("", "", json!(null)),
        ("Piano roll", "view.pianoRoll", json!({"open": true})),
        ("", "", json!(null)),
        ("Fill each 2 steps", "channel.fillSteps", json!({"channel": i, "every": 2})),
        ("Fill each 4 steps", "channel.fillSteps", json!({"channel": i, "every": 4})),
        ("Rotate left", "step.rotate", json!({"channel": i, "by": -1})),
        ("Rotate right", "step.rotate", json!({"channel": i, "by": 1})),
        ("Randomize", "step.randomize", json!({"channel": i, "density": 0.4})),
        ("", "", json!(null)),
        ("Copy steps", "step.copyRow", json!({"channel": i})),
        ("Paste steps", "step.pasteRow", json!({"channel": i})),
        ("Clear steps", "step.clear", json!({"channel": i})),
        ("Clear notes in this pattern", "note.clear", json!({"channel": i})),
        ("", "", json!(null)),
        ("Layer selected channels under this one", "channel.layer", json!({"channel": i, "children": layered})),
        ("Clear layer", "channel.layer", json!({"channel": i, "children": []})),
        ("", "", json!(null)),
        // With the row among several selected ones, these work on them all.
        ("Route to free mixer track", "channel.routeToFree", json!({"channels": targets})),
        ("Move up", "channel.moveUp", json!({"channels": targets})),
        ("Move down", "channel.moveDown", json!({"channels": targets})),
        ("Clone", "channel.clone", json!({"channels": targets})),
        ("Delete", "channel.remove", json!({"channels": targets})),
        ("", "", json!(null)),
        ("Sort by name", "channel.sort", json!({"by": "name"})),
        ("Sort by mixer track", "channel.sort", json!({"by": "insert"})),
        ("", "", json!(null)),
        ("Save state…", "channel.saveState", json!({"channel": i})),
        ("Load state…", "channel.loadState", json!({"channel": i})),
    ] {
        if label.is_empty() {
            Divider::horizontal().show(ui);
        } else if item(ui, &widgets::menu_id(label), label) {
            // A sort orders the whole rack: the focused channel and the selection stay as they were.
            picked = Some(if command == "channel.sort" { RowPick::Rack(command, params) } else { RowPick::Run(command, params) });
        }
    }
    // A kit comes apart into a sampler channel a pad.
    if ch.plugin.kind == PluginKind::DrumPads && item(ui, "splitKitIntoChannels", "Split kit into channels") {
        picked = Some(RowPick::Run("pads.toChannels", json!({"channel": i})));
    }
    // Several samplers with a sample, selected together, go into one kit, a pad each.
    let one_shots = targets.iter().all(|c| project.channels.get(*c).is_some_and(|ch| ch.plugin.kind == PluginKind::Sampler && !ch.plugin.sample.is_empty()));
    if (2..=drum_pads::PADS).contains(&targets.len()) && one_shots && item(ui, "makeADrumKitOfTheSelected", "Make a drum kit of the selected") {
        picked = Some(RowPick::Run("pads.fromChannels", json!({"channels": targets})));
    }
    picked
}

/// The graph editor: what the bars edit, then a bar per step of the selected channel.
fn graph(ui: &mut Ui, view: &RackView<'_>, graph_lead: ColumnWidth) -> Vec<Act> {
    // The graph picker starts under the channel names. Keep the bars under the steps by taking
    // the inset out of the measured control column, giving the picker priority in a narrow rack.
    let (inset, tools) = match graph_lead {
        ColumnWidth::Fixed(width) => {
            let picker = CHANNEL_NAME.points(&Env::of(ui).tokens);
            let inset = view.name_offset.min((width - picker).max(0.0));
            (inset, ColumnWidth::Fixed(width - inset))
        }
        _ => (0.0, graph_lead),
    };
    let grid =
        built_apart(|| Grid::of_columns(vec![ColumnWidth::Fixed(inset), tools, ColumnWidth::Content]).fit(GridFit::Fixed).cells(CellAlign::Top).gap(Gap::None));
    let shown = grid.show(ui, |ui, _| {
        Stack::new().show(ui, |_, _| {});
        let mut acts = Vec::new();
        let kind = view.kind;
        // The entries stand for the kinds by their place in `Graph::ALL`.
        let current = Graph::ALL.iter().position(|g| *g == kind).unwrap_or(0);
        let entries: Vec<Entry<usize>> = Graph::ALL.iter().enumerate().map(|(n, g)| Entry::new(n, g.names().0).key(g.names().1)).collect();
        let channel = view.channel;
        let selected = view.project.channels.get(channel);
        let controls = built_apart(|| Stack::new().width(CHANNEL_NAME).gap(Gap::Tight)).show(ui, |ui, _| {
            let picked = Select::new("What the graph's bars edit", Bind::given(current), &entries).automation_key("rack.graph.kind").show(ui);
            if let Some(ch) = selected {
                Text::new(ch.name.clone()).role(TypeRole::Caption).shade(Shade::Muted).elide(Elide::End).automation_key("rack.graph.channel").show(ui);
            }
            picked.events.committed().copied().filter(|n| *n != current)
        });
        if let Some(g) = controls.inner.flatten().and_then(|n| Graph::ALL.get(n)) {
            acts.push(Act::Graph(*g));
        }
        let Some(ch) = selected else { return acts };
        let notes = view.notes_of(ch.id);
        let values: Vec<Option<f64>> =
            (0..view.steps).map(|step| steps::in_cell(notes, step).and_then(|at| notes.get(at)).map(|n| f64::from(kind.frac(n)))).collect();
        let face = if kind.bipolar() { StepFace::SignedBars } else { StepFace::Bars };
        let reading = |height: f64| kind.reading(height as f32);
        let lane = StepLane::new(kind.names().0, StepCells::Values(&values))
            .bar_controls(kind.choices(), f64::from(kind.rest()), &reading)
            .beats(view.beats)
            .face(face)
            .graph_wells()
            .value_range(0.0..=1.0)
            .automation_key("rack.graph.bars")
            .tooltip("Graph: click or drag across the bars to set each step's value")
            .show(ui);
        let param = kind.names().1;
        for (edit, key) in lane.edit.map(|edit| gesture::steps::<StepEdit>(&EditEvents::from(edit), "rack.graph.bars")).unwrap_or_default() {
            for (step, value) in edit.changed {
                if let StepValue::Value(frac) = value {
                    let mut params = json!({"channel": channel, "step": step, "drag": key});
                    params[param] = json!(kind.value(frac as f32));
                    acts.push(Act::Run("step.set", params));
                }
            }
        }
        acts
    });
    shown.inner.unwrap_or_default()
}

/// The footer: the button that adds a channel, with its menu of instruments, built in and installed
/// (the menu scrolls when they are more than the window has room for).
fn footer(ui: &mut Ui, tail: usize) -> Vec<Act> {
    let add = Button::new("Add a channel")
        .painted(craft::ui::runtime::env::Label::Empty)
        .icon(Icon::Plus.id())
        .tight()
        .sizing(Sizing::FillWidth)
        .tooltip("Add a channel")
        .automation_key("rack.add")
        .show(ui);
    let menu = Menu::new("Add a channel").automation_key("rack.add.menu").opened_by(&add.response, Trigger::Press).show(ui, |ui, _| {
        let mut act = None;
        for k in loopcraft_engine::workspace::visible_kinds().iter().filter(|k| k.is_generator()) {
            if MenuItem::new(k.label()).automation_key(format!("rack.add.menu.{}", k.id())).show(ui).ran {
                act = Some(Act::Run("channel.add", json!({"kind": k.id()})));
            }
        }
        widgets::installed_instruments(ui, "rack.add.menu").map(|plugin| Act::Run("plugin.addInstalled", json!({"plugin": plugin}))).or(act)
    });
    // The tiled rack can fit the empty group to just this button. It is still
    // a place to drop an instrument even when there is no visible row.
    let inserted = RowDrop::append(tail, add.response.interact_rect).offer(ui, &add.response);
    menu.inner.flatten().into_iter().chain(inserted).collect()
}

/// A row dragged by its channel button: the channel's index.
#[derive(Clone, Copy, Debug, PartialEq)]
struct RowMove(usize);

/// A drop the rack takes: where it shows and the command it runs.
#[derive(Clone, Debug)]
struct Dropped {
    mark: DropMark,
    command: &'static str,
    params: Value,
}

/// The rack's drop target over one row on show, at the row's own rect: what is dragged out of the browser, and a row
/// dragged by its channel button. The row's top half is the line over it and its bottom half the line under it; the
/// middle half of a row whose instrument loads the payload is the row itself.
struct RowDrop {
    rect: Rect,
    /// Clip the mark to the visible drop zone. The row's full height still determines
    /// whether a drop replaces the channel or inserts beside it.
    reach: Rect,
    /// The row's channel index and instrument.
    channel: usize,
    kind: Option<PluginKind>,
    /// The channel index a row put on the line under this one takes: the next row's on show, or past this one's. With
    /// the group filter showing channels 0, 3 and 5, it is 3 under the first row and 6 under the last.
    next: usize,
}

impl RowDrop {
    /// The blank space after the last shown channel is one insertion point,
    /// including when a filter leaves no rows. It can never replace a sample.
    fn append(index: usize, reach: Rect) -> Self {
        Self { rect: reach, reach, channel: index, kind: None, next: index }
    }

    fn offer(&self, ui: &mut Ui, response: &Response) -> Option<Act> {
        if !self.reach.is_positive() || !measure::effect(ui.ctx(), "rack::offer") {
            return None;
        }
        let (owner, zone) = (response.id.with("drop"), DropZone::new(ui.layer_id(), self.reach));
        let payload = drag::zone_target::<DragPayload, _>(ui, owner, zone, self);
        let moved = drag::zone_target::<RowMove, _>(ui, owner, zone, self);
        payload.or(moved).map(|dropped| Act::Run(dropped.command, dropped.params))
    }

    /// How far down the row `y` is, 0 at its top and 1 at its bottom.
    fn along(&self, y: f32) -> f32 {
        (y - self.rect.top()) / self.rect.height().max(1.0)
    }

    /// The line nearest `y`: the channel index a row put there takes, and the line's height.
    fn line(&self, y: f32) -> (usize, f32) {
        if self.kind.is_none() || self.along(y) < 0.5 { (self.channel, self.rect.top()) } else { (self.next, self.rect.bottom()) }
    }

    fn line_mark(&self, y: f32) -> DropMark {
        let y = y.max(self.reach.top()).min(self.reach.bottom());
        DropMark::line(pos2(self.reach.left(), y), pos2(self.reach.right(), y))
    }
}

impl DropTarget<DragPayload> for RowDrop {
    type Drop = Dropped;

    /// Onto the middle of a row that plays such a file, else on the nearer line as a new channel. Both numbers the
    /// payload gets are channel indices: with channels 0, 3 and 5 on show, the middle of the third row is channel 5.
    fn accept(&self, payload: &DragPayload, at: Pos2, _: DropOperation) -> Option<Dropped> {
        let into = (0.25..0.75).contains(&self.along(at.y)) && self.kind.is_some_and(|kind| payload.loads_into(kind));
        let (index, y) = self.line(at.y);
        let (command, params) = payload.on_rack(into.then_some(self.channel), index)?;
        let mark = if into { DropMark::Into(self.rect.intersect(self.reach)) } else { self.line_mark(y) };
        Some(Dropped { mark, command, params })
    }

    fn mark(&self, drop: &Dropped) -> DropMark {
        drop.mark
    }
}

impl DropTarget<RowMove> for RowDrop {
    type Drop = Dropped;

    /// On the nearer line; the line right over or under the moved row itself moves nothing and takes no drop. Rows 0 to
    /// 3 on show, row 0 let go under the third goes to index 2: after the rows that were under it move up.
    fn accept(&self, payload: &RowMove, at: Pos2, _: DropOperation) -> Option<Dropped> {
        let from = payload.0;
        let (to, y) = self.line(at.y);
        let to = if to > from { to - 1 } else { to };
        (to != from).then(|| Dropped { mark: self.line_mark(y), command: "channel.move", params: json!({"channel": from, "to": to}) })
    }

    fn mark(&self, drop: &Dropped) -> DropMark {
        drop.mark
    }
}

/// The rows of the rack as one keyboard grid: each row a stop, and the arrows along a row and to the same place in the
/// rows beside it.
#[derive(craft::ui::contract::Component)]
#[component(container, unregistered)]
struct RackGrid {
    #[common]
    common: Common,
    #[container]
    props: ContainerProps,
    rows: usize,
    gap: f32,
}

impl RackGrid {
    fn new(rows: usize, gap: f32) -> Self {
        RackGrid { common: Common::new(), props: ContainerProps::new().body_gap(ROW_GAP), rows, gap }.label("Channel rack")
    }
}

impl Component for RackGrid {
    const ROLE: Role = Role::GROUP;
    type Style = GroupStyle;
    type Output = Response;

    fn style(_: &StyleCx<'_>, _: RackGridStyleKey) -> GroupStyle {
        GroupStyle::default()
    }

    fn sense(&self) -> Sense {
        Sense::empty()
    }

    fn paint(&mut self, ui: &mut PaintUi<'_>, cx: &Cx<'_, Self>) {
        if self.rows < 2 || self.gap <= 0.0 {
            return;
        }
        // All rows, including those outside the scroll view, take the same height. Draw inside
        // the existing gap so drop targets and the dock's height calculation stay unchanged.
        let draw = ui.draw();
        let clip = draw.clip_rect().intersect(cx.rect);
        let pitch = (cx.rect.height() + self.gap) / self.rows as f32;
        if !clip.is_positive() || !pitch.is_finite() || pitch <= self.gap {
            return;
        }
        let origin = cx.rect.top() - self.gap / 2.0;
        let first = (((clip.top() - origin) / pitch).ceil() as usize).max(1);
        draw.faded(Opacity::SPAN, |draw| {
            for row in first..self.rows {
                let y = origin + row as f32 * pitch;
                if y > clip.bottom() {
                    break;
                }
                draw.rule(RuleKind::Divider, pos2(clip.left(), y), pos2(clip.right(), y));
            }
        });
    }

    fn finish(self, cx: Cx<'_, Self>) -> Response {
        cx.response.clone()
    }
}

impl Container for RackGrid {}

/// Each rack channel and playlist clip keeps its own picture, even when several show the same pattern.
#[derive(Clone, Copy, Debug, Hash)]
pub(crate) enum NotePreview {
    Channel(u32),
    Clip(usize),
}

/// Draws a pattern as one mesh. The full pitch range holds still as the clip scrolls or is trimmed,
/// but only notes reaching the visible part of the picture need triangles.
pub(crate) fn mini_notes(cx: &ContentPainterCx<'_>, rect: Rect, project: &Project, revision: u64, pattern: usize, preview: NotePreview, color: egui::Color32) {
    let Some(pat) = project.patterns.get(pattern) else { return };
    cx.clipped(rect, |cx| {
        cx.with_draw(|draw| {
            let visible = draw.clip_rect();
            if !visible.is_positive() {
                return;
            }
            let id = egui::Id::unique("pattern.notes").with(preview);
            draw.kept_mesh(id, &(revision, pattern, rect, visible, color), |mesh| {
                let notes = pat
                    .notes
                    .iter()
                    .filter(|(id, _)| match preview {
                        NotePreview::Channel(only) => only == **id,
                        NotePreview::Clip(_) => true,
                    })
                    .flat_map(|(_, notes)| notes);
                let len = project.pattern_len(pattern).max(1) as f32;
                let (lo, hi) = notes.clone().fold((127u8, 0u8), |(lo, hi), n| (lo.min(n.key), hi.max(n.key)));
                let span = f32::from(hi.saturating_sub(lo)).max(1.0) + 1.0;
                let h = (rect.height() / span).clamp(1.0, 4.0);
                let seen = visible.expand(draw.feather_reach());
                for n in notes {
                    let x = rect.left() + rect.width() * n.start as f32 / len;
                    let w = (rect.width() * n.len as f32 / len - 1.0).max(1.5);
                    let y = rect.bottom() - (f32::from(n.key.saturating_sub(lo)) + 1.0) / span * rect.height();
                    let mark = Rect::from_min_size(pos2(x, y), vec2(w, h));
                    if seen.intersects(mark) {
                        mesh.data_fill(&PaintShape::Rect(mark, CornerRadius::ZERO), DataColor::new(color));
                    }
                }
            });
        });
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rig::Rig;

    #[test]
    fn playback_lamps_follow_the_playhead_between_project_edits() {
        let mut session = Session::default();
        session.view.browser = false;
        session.execute("channel.step", &json!({"channel": 0, "step": 4})).unwrap();
        let mut rig = Rig::with(session, 1.0 / 60.0);
        let lamp = |rig: &Rig| rig.value("rack.0.playing").expect("the rack reports the playback lamp");
        rig.run("transport.play", json!({}));
        let dark = lamp(&rig);
        rig.run("transport.seek", json!({"tick": 4 * STEP}));
        assert_ne!(lamp(&rig), dark);
        rig.run("transport.stop", json!({}));
        assert_eq!(lamp(&rig), dark);
    }

    #[test]
    fn a_step_sweep_brushes_other_rows_in_either_direction_in_one_undo_step() {
        let mut session = Session::default();
        session.view.browser = false;
        let mut rig = Rig::with(session, 1.0 / 60.0);
        let masks = |rig: &Rig| {
            let project = &rig.app().session.project;
            project.channels.iter().map(|ch| step_mask(project.patterns[0].notes.get(&ch.id).map_or(&[], Vec::as_slice)).unwrap()).collect::<Vec<_>>()
        };
        let initial = masks(&rig);
        let sweep = |rig: &mut Rig, start: usize, end: usize, button: &str, samples: usize| {
            let from = rig.rect(&format!("rack.{start}.step2")).center();
            let to = rig.rect(&format!("rack.{end}.step2")).center();
            rig.send("ui.drag", json!({"from": [from.x, from.y], "to": [to.x, to.y], "steps": samples, "button": button}));
        };
        sweep(&mut rig, 0, 2, "primary", 8);
        let painted = masks(&rig);
        assert_eq!(painted, initial.iter().enumerate().map(|(i, mask)| if i < 3 { mask | 4 } else { *mask }).collect::<Vec<_>>());
        rig.run("edit.undo", json!({}));
        assert_eq!(masks(&rig), initial);
        rig.run("edit.redo", json!({}));
        assert_eq!(masks(&rig), painted);

        sweep(&mut rig, 2, 0, "secondary", 1);
        assert_eq!(masks(&rig), initial);
        rig.run("edit.undo", json!({}));
        assert_eq!(masks(&rig), painted);

        // The first step is already on. A cancelled stroke must leave the next
        // rows alone, and a fresh one must still reach them.
        rig.run("channel.step", json!({"channel": 1, "step": 2, "on": false}));
        let before = masks(&rig);
        let start = rig.rect("rack.0.step2").center();
        let end = rig.rect("rack.2.step2").center();
        rig.send("ui.pointer_down", json!({"x":start.x, "y":start.y}));
        rig.send("ui.move", json!({"x":end.x, "y":end.y}));
        rig.key("Escape");
        rig.send("ui.pointer_up", json!({"x":end.x, "y":end.y}));
        assert_eq!(masks(&rig), before);
        sweep(&mut rig, 0, 2, "primary", 1);
        assert_eq!(masks(&rig), painted);
        rig.run("edit.undo", json!({}));
        assert_eq!(masks(&rig), before);
    }

    #[test]
    fn routing_keeps_a_wide_drag_target_without_displacing_the_beats() {
        let mut session = Session::default();
        session.view.browser = false;
        let mut rig = Rig::with(session, 1.0 / 60.0);
        let route = rig.rect("rack.0.insert");
        let name = rig.rect("rack.0.name");
        let pin = rig.rect("rack.0.playing");
        let select = rig.rect("rack.0.select");
        let beat = rig.rect("rack.0.step0");
        assert!(route.width() > rig.rect("rack.0.pan").width() + rig.rect("rack.0.volume").width());
        assert!(route.right() <= name.left() && name.right() <= pin.left() && pin.right() <= select.left());
        assert!(select.width() >= select.height() && select.right() <= beat.left());
        assert!(beat.left() - name.right() < select.width() + beat.width(), "the passive lamp must not take a full control slot");
        let before = rig.app().session.project.channels[0].insert;
        let at = route.left_center() + egui::vec2(2.0, 0.0);
        rig.send("ui.drag", json!({"from": [at.x, at.y], "to": [at.x, at.y - 9.0]}));
        assert_eq!(rig.app().session.project.channels[0].insert, before + 1, "the well's padding scrubs too");
        assert_eq!(rig.rect("rack.0.name").x_range(), name.x_range());
        assert_eq!(rig.rect("rack.0.step0").x_range(), beat.x_range());
    }

    #[test]
    fn routing_waits_for_a_whole_track_and_shift_slows_both_vertical_readouts() {
        let mut session = Session::default();
        session.view.browser = false;
        let mut rig = Rig::with(session, 1.0 / 60.0);
        let scrub = |rig: &mut Rig, id: &str, dy: f32, shift: bool| {
            let at = rig.rect(id).center();
            rig.send("ui.drag", json!({"from": [at.x, at.y], "to": [at.x, at.y + dy], "shift": shift}));
        };
        let route = |rig: &Rig| rig.app().session.project.channels[0].insert;
        let before = route(&rig);
        scrub(&mut rig, "rack.0.insert", -7.0, false);
        assert_eq!(route(&rig), before, "a partial turn must not reroute the channel");
        scrub(&mut rig, "rack.0.insert", -9.0, false);
        assert_eq!(route(&rig), before + 1);
        scrub(&mut rig, "rack.0.insert", 40.0, true);
        assert_eq!(route(&rig), before + 1, "a half track down with Shift");
        scrub(&mut rig, "rack.0.insert", 81.0, true);
        assert_eq!(route(&rig), before, "a whole track down with Shift");

        let start = rig.app().session.project.tempo;
        scrub(&mut rig, "transport.tempo", 12.5, false);
        let after = rig.app().session.project.tempo;
        scrub(&mut rig, "transport.tempo", 12.5, true);
        let fine = after - rig.app().session.project.tempo;
        assert!(fine > 0.0 && (fine * 10.0 - (start - after)).abs() < 0.001, "Shift keeps the fractional tempo change: {fine}");
    }

    #[test]
    fn double_click_restores_the_rack_dials_and_can_be_undone() {
        let mut session = Session::default();
        session.view.browser = false;
        let mut rig = Rig::with(session, 1.0 / 60.0);
        rig.run("channel.set", json!({"channel": 0, "pan": 0.4, "volume": 0.2}));
        rig.run("transport.swing", json!({"amount": 0.5}));
        let before = rig.app().session.project.channels[0].volume;
        let defaults = Channel::default();
        rig.double_click("rack.swing");
        assert_eq!(rig.app().session.project.swing, Project::default().swing);
        rig.double_click("rack.0.pan");
        assert_eq!(rig.app().session.project.channels[0].pan, defaults.pan);
        assert_eq!(rig.app().session.project.channels[0].volume, before);
        rig.double_click("rack.0.volume");
        assert_eq!(rig.app().session.project.channels[0].volume, defaults.volume);
        rig.run("edit.undo", json!({}));
        assert_eq!(rig.app().session.project.channels[0].volume, before);
        assert_eq!(rig.app().session.project.channels[0].pan, defaults.pan);
    }

    #[test]
    fn the_rack_checks_soundfonts_and_each_assigned_pad_in_their_own_banks() {
        let mut session = Session::default();
        let mut font = Plugin::new(PluginKind::SoundFont);
        font.sample = "keys.sf2".into();
        assert_eq!(load_problem(&session, &font).as_deref(), Some("keys.sf2 not found"));
        session.add_soundfont(&font.sample, Default::default());
        assert_eq!(load_problem(&session, &font), None);

        let mut kit = Plugin::new(PluginKind::DrumPads);
        kit.samples = vec![String::new(), "sounds/snare.wav".into()];
        assert_eq!(load_problem(&session, &kit).as_deref(), Some("snare.wav not found"));
    }

    #[test]
    fn the_rack_marks_a_missing_sample_until_it_is_replaced() {
        use crate::tests_journeys::{answer, start, write_tone};
        use egui_kittest::kittest::Queryable;

        let (mut rig, dir) = start("rack missing sample", |_| {});
        let wave = dir.join("tone.wav");
        let moved = dir.join("moved.wav");
        let song = dir.join("song.loopproj");
        write_tone(&wave, 0.5);
        // Open in a different session so the original sample isn't still in the bank.
        let mut original = Session::default();
        original.execute("channel.add", &json!({"kind": "sampler", "at": 0, "sample": wave})).unwrap();
        original.execute("channel.add", &json!({"kind": "sampler", "at": 1})).unwrap();
        original.execute("file.saveAs", &json!({"path": song})).unwrap();
        std::fs::rename(&wave, &moved).unwrap();
        rig.run("file.open", json!({"path": song}));

        let marked = |rig: &Rig, id: &str| {
            fn outline(shape: &egui::Shape, button: Rect, edge: egui::Color32) -> bool {
                match shape {
                    egui::Shape::Vec(parts) => parts.iter().any(|part| outline(part, button, edge)),
                    egui::Shape::PaintChunk(parts) => parts.iter().any(|part| part.clip_rect.contains(button.center()) && outline(&part.shape, button, edge)),
                    egui::Shape::Rect(r) => {
                        r.rect.contains(button.center()) && button.expand(1.0).contains_rect(r.rect) && r.stroke.width > 0.0 && r.stroke.color == edge
                    }
                    _ => false,
                }
            }
            let edge = egui::Color32::from(Srgba::from(Env::of_root(&rig.h.ctx).tokens.color.status.bad.border));
            let button = rig.rect(id);
            rig.h.output().shapes.iter().any(|s| outline(&s.shape, button, edge))
        };
        rig.send("ui.move", json!({"id": "rack.0.name"}));
        rig.frames(2);
        assert!(marked(&rig, "rack.0.name"));
        assert!(!marked(&rig, "rack.1.name") && !marked(&rig, "rack.2.name"));
        assert!(craft::ui::contract::tooltip::hovered_hint(&rig.h.ctx).unwrap_or_default().contains("tone.wav not found"));
        rig.h.get_by_label_contains("Open instrument — tone.wav not found");

        rig.click("rack.0.name");
        answer(&rig, &moved);
        rig.click("plugin.Channel(0).sample");
        rig.key("Escape");
        rig.send("ui.move", json!({"id": "rack.0.name"}));
        rig.frames(2);
        assert!(rig.app().session.sample(moved.to_str().unwrap()).is_some());
        assert!(!marked(&rig, "rack.0.name"));
        assert!(!craft::ui::contract::tooltip::hovered_hint(&rig.h.ctx).unwrap_or_default().contains("not found"));
        assert!(rig.h.query_by_label_contains("tone.wav not found").is_none());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn the_rack_edits_notes_that_are_steps_on_the_buttons_a_row_has() {
        let mut project = Project::default();
        // An empty pattern is a bar long: sixteen buttons a row.
        let steps = steps_of(&project, 0);
        assert_eq!(steps, 16);
        let at = |step: u32| Note { start: step * STEP, len: STEP, ..Note::default() };
        assert!(fits(steps, &[]) && fits(steps, &[at(0), at(15)]));
        assert!(!fits(steps, &[at(16)]), "past the last button");
        assert!(!fits(steps, &[Note { len: 2 * STEP, ..at(0) }]), "longer than a step");
        // A note past the bar makes the pattern longer, and the row with it.
        project.patterns[0].notes.insert(1, vec![at(16)]);
        let steps = steps_of(&project, 0);
        assert_eq!(steps, 32);
        assert!(fits(steps, &[at(16)]));
        assert_eq!(steps_of(&project, 99), 16, "a pattern that is not there has a bar's worth");
    }

    #[test]
    fn the_row_lights_follow_the_notes_under_the_playhead() {
        let mut s = Session::default();
        s.execute("channel.step", &json!({"channel": 0, "step": 4})).unwrap();
        let muted = Note { start: 96, muted: true, ..Note::default() };
        std::sync::Arc::make_mut(&mut s.project).patterns[0].notes.insert(3, vec![muted]);
        assert_eq!(sounding(&s, 99.0), [1], "the step is lit for its sixteenth; a muted note lights nothing");
        assert!(sounding(&s, 95.0).is_empty() && sounding(&s, 120.0).is_empty() && sounding(&s, -5.0).is_empty());
        assert_eq!(sounding(&s, 384.0 + 100.0), [1], "the pattern loops");
        // In song mode the clips decide: the pattern where its clip lies, an audio clip's own channel.
        s.execute("playlist.addClip", &json!({"start": 768})).unwrap();
        s.execute("transport.mode", &json!({"mode": "song"})).unwrap();
        assert!(sounding(&s, 100.0).is_empty());
        assert_eq!(sounding(&s, 768.0 + 100.0), [1]);
        // A muted channel plays nothing, whatever is written for it.
        s.execute("transport.mode", &json!({"mode": "pattern"})).unwrap();
        s.execute("channel.set", &json!({"channel": 0, "muted": true})).unwrap();
        assert!(sounding(&s, 99.0).is_empty());
    }

    #[test]
    fn the_row_lights_follow_layers_arpeggios_and_echoes_as_the_renderer_plays_them() {
        let mut s = Session::default();
        let ids: Vec<u32> = s.project.channels.iter().map(|c| c.id).collect();
        // One long note on the first channel, which also plays the second and the third.
        s.execute("note.add", &json!({"channel": 0, "start": 0, "len": 96, "key": 60})).unwrap();
        s.execute("channel.layer", &json!({"channel": 0, "children": [1, 2]})).unwrap();
        assert_eq!(sounding(&s, 10.0), ids[..3], "the parent and what is layered under it");
        s.execute("channel.set", &json!({"channel": 1, "muted": true})).unwrap();
        assert_eq!(sounding(&s, 10.0), [ids[0], ids[2]], "a muted child stays dark");
        assert!(sounding(&s, 200.0).is_empty());

        // Echoes: the note is over, and comes back after each echo time.
        s.execute("channel.layer", &json!({"channel": 0, "children": []})).unwrap();
        s.execute("note.set", &json!({"channel": 0, "index": 0, "len": 12})).unwrap();
        s.execute("channel.settings", &json!({"channel": 0, "echoes": 2, "echo_time": "2 steps"})).unwrap();
        let lit: Vec<bool> = [0.0, 30.0, 50.0, 80.0, 100.0, 130.0, 150.0].into_iter().map(|tick| sounding(&s, tick) == [ids[0]]).collect();
        assert_eq!(lit, [true, false, true, false, true, false, false], "the note, then its two echoes two steps apart");

        // An arpeggio: a step at a time for as long as the note is held, and dark between a short gate's steps.
        s.execute("channel.settings", &json!({"channel": 0, "echoes": 0, "arp": "up", "arp_rate": "2 steps", "arp_gate": 0.25})).unwrap();
        s.execute("note.set", &json!({"channel": 0, "index": 0, "len": 96})).unwrap();
        assert!(sounding(&s, 2.0) == [ids[0]] && sounding(&s, 50.0) == [ids[0]] && sounding(&s, 97.0).is_empty());

        // A layer with Arp off under it holds each key of a chord for that key's own length.
        s.execute("channel.layer", &json!({"channel": 0, "children": [2]})).unwrap();
        s.execute("note.set", &json!({"channel": 0, "index": 0, "len": 24})).unwrap();
        s.execute("note.add", &json!({"channel": 0, "start": 0, "len": 96, "key": 64})).unwrap();
        assert!(sounding(&s, 48.0).contains(&ids[2]), "the child still holds the longer key");
    }

    #[test]
    fn a_narrow_docked_rack_keeps_every_header_control_reachable() {
        let check = |rig: &mut Rig| {
            let keys = ["rack.filter", "rack.swing", "rack.length", "rack.graph"];
            let tree = rig.tree();
            for (i, key) in keys.iter().enumerate() {
                let rect = rig.rect(key);
                assert!(
                    rect.is_positive() && tree.find_key(key).into_iter().any(|node| !tree.clipped(node)),
                    "{key} at {rect:?} is clipped in {:?}",
                    rig.rect("panel.channelRack")
                );
                for other in &keys[..i] {
                    assert!(!rect.intersects(rig.rect(other)), "{key} covers {other}");
                }
            }
            // A pointer over the filter must open the list even when Swing ends its line.
            rig.click_at(rig.rect("rack.filter").center(), json!({}));
            assert!(rig.has("rack.filter.1"));
        };

        let mut demo = Session::default();
        demo.execute("file.openDemo", &json!({})).unwrap();
        crate::rig::tiled(&mut demo);
        let mut desk = Rig::sized(demo, 1.0 / 60.0, egui::vec2(1600.0, 900.0), 1.0, crate::LoopcraftApp::with_custom_chrome);
        desk.run("view.browser", json!({"open": true}));
        let before = desk.rect("panel.channelRack");
        desk.send("ui.drag", json!({"from": crate::browser::DIVIDER_KEY, "to": [1200, 410], "steps": 8}));
        let after = desk.rect("panel.channelRack");
        assert!(after.width() < before.width());
        let browser = desk.rect("panel.browser");
        assert!(browser.width() <= after.right() - browser.right(), "the docked browser leaves half the workspace to the other panels");
        assert!(after.contains_rect(desk.rect("rack.0.select")), "widening the browser must leave the channel selector in reach");
        check(&mut desk);
        desk.key("Escape");
        desk.set_size(egui::vec2(1024.0, 600.0));
        desk.frames(4);
        let narrow = desk.rect("panel.channelRack");
        assert!(narrow.contains_rect(desk.rect("rack.0.select")), "the selector must stay inside a narrower rack as the desk shrinks");

        let mut session = Session::default();
        crate::rig::tiled(&mut session);
        let mut small = Rig::sized(session, 1.0 / 60.0, egui::vec2(480.0, 320.0), 1.0, |app| app);
        check(&mut small);
    }

    #[test]
    fn a_compact_rack_gives_the_start_of_the_last_beat_room_beside_the_channel_name() {
        let mut demo = Session::default();
        demo.execute("file.openDemo", &json!({})).unwrap();
        crate::rig::tiled(&mut demo);
        let mut rig = Rig::sized(demo, 1.0 / 60.0, egui::vec2(1600.0, 900.0), 1.0, crate::LoopcraftApp::with_custom_chrome);
        rig.run("view.browser", json!({"open": true}));
        let wide = rig.rect("rack.0.name");
        let final_step = rig.rect("rack.0.step15");
        assert!(rig.rect("panel.channelRack").contains_rect(final_step), "the whole bar should be visible before narrowing");
        let add = rig.rect("rack.add");
        assert!((add.center().x - wide.center().x).abs() < rig.rect("rack.0.pan").width(), "the add button aligns with the names");
        rig.set_size(egui::vec2(1024.0, 600.0));
        rig.frames(4);
        let panel = rig.rect("panel.channelRack");
        let name = rig.rect("rack.0.name");
        assert!(name.width() < wide.width() && panel.contains_rect(name));
        assert!(panel.contains_rect(rig.rect("rack.0.mute")));
        assert!(panel.contains_rect(rig.rect("rack.0.step12")), "the fourth beat starts in view");
    }

    #[test]
    fn a_short_rack_leaves_more_room_for_the_mixer() {
        let mixer_top = |session: Session| {
            let last = session.project.channels.len() - 1;
            let rig = Rig::with(session, 1.0 / 60.0);
            let bottom = rig.rect(&format!("rack.{last}.name")).bottom();
            let footer = rig.rect("rack.add");
            let mixer = rig.rect("mixer.0.select");
            assert!(bottom <= footer.top() && footer.bottom() <= mixer.top());
            let tree = rig.tree();
            let insert = format!("rack.{last}.insert");
            assert!(tree.find_key(&insert).into_iter().any(|node| !tree.clipped(node)), "the last routing field must be fully visible");
            mixer.top()
        };
        let mut taller = Session::default();
        taller.execute("channel.add", &json!({"kind": "pluck"})).unwrap();
        let mut demo = Session::default();
        demo.execute("file.openDemo", &json!({})).unwrap();
        let medium = mixer_top(taller);
        assert!(mixer_top(Session::default()) < medium);
        assert!(medium < mixer_top(demo));

        let mut rig = Rig::with(Session::default(), 1.0 / 60.0);
        let before = rig.rect("rack.add");
        let next = rig.app().session.project.channels.len();
        rig.run("channel.add", json!({"kind": "pluck"}));
        rig.frames(3);
        let footer = rig.rect("rack.add");
        assert!(footer.top() > before.top());
        assert!(rig.rect(&format!("rack.{next}.name")).bottom() <= footer.top());
        rig.click("rack.graph");
        rig.frames(3);
        let graph = rig.rect("rack.graph.bars");
        let first = rig.rect(&format!("rack.{next}.step0"));
        assert!((graph.left() - first.left()).abs() < 1.0, "the bars line up with the steps: graph {graph:?}, first step {first:?}");
        assert!(graph.top() >= rig.rect(&format!("rack.{next}.name")).bottom());
        assert!(graph.bottom() <= rig.rect("rack.add").top(), "the graph must clear the footer");
        assert!(graph.height() > 2.0 * first.height(), "leave room for fine adjustments");
        let caption = rig.rect("rack.graph.channel");
        let picker = rig.rect("rack.graph.kind");
        let name = rig.rect(&format!("rack.{next}.name"));
        assert!((picker.left() - name.left()).abs() < 1.0 && (caption.left() - name.left()).abs() < 1.0, "graph controls align with the names");
        assert!(caption.top() >= picker.bottom() && caption.bottom() <= graph.bottom());
        for i in [0, next] {
            rig.click(&format!("rack.{i}.select"));
            let name = &rig.app().session.project.channels[i].name;
            assert_eq!(rig.value("rack.graph.channel").as_deref(), Some(name.as_str()));
        }
    }

    #[test]
    fn the_tiled_rack_follows_its_filter_until_the_split_is_dragged() {
        let mut rig = Rig::with(Session::default(), 1.0 / 60.0);
        rig.run("channel.group", json!({"channels": [0], "group": "Drums"}));
        let filter = |rig: &mut Rig, params| {
            rig.run("channel.filter", params);
            rig.frames(3);
            rig.rect("mixer.0.select").top()
        };
        let all = rig.rect("mixer.0.select").top();
        let drums = filter(&mut rig, json!({"group": "Drums"}));
        assert!(rig.rect("rack.0.name").bottom() <= rig.rect("rack.add").top());
        let unsorted = filter(&mut rig, json!({"group": ""}));
        assert!(drums < unsorted && unsorted < all, "only visible rows take space above the mixer");
        assert!((filter(&mut rig, json!({})) - all).abs() < 1.0, "clearing the filter restores the original split");

        enlarge_rack(&mut rig);
        let manual = rig.rect("mixer.0.select").top();
        assert!(manual > all, "dragging the splitter made the rack taller");
        assert!((filter(&mut rig, json!({"group": "Drums"})) - manual).abs() < 1.0, "filtering respects a manual resize");
    }

    fn enlarge_rack(rig: &mut Rig) {
        let all = rig.rect("mixer.0.select").top();
        let tree = rig.tree();
        let footer = rig.rect("rack.add");
        let divider = tree
            .with_role(Role::SPLITTER)
            .into_iter()
            .filter_map(|node| tree.bounds_of(node))
            .find(|rect| {
                rect.width() > rect.height()
                    && rect.contains(pos2(footer.center().x, rect.center().y))
                    && rect.center().y > footer.bottom()
                    && rect.center().y < all
            })
            .expect("the horizontal splitter between the rack footer and the mixer")
            .center();
        rig.drag(divider, divider + vec2(0.0, footer.height() * 2.0));
        rig.frames(3);
    }

    #[test]
    fn a_browser_instrument_drops_into_an_empty_group_and_below_its_last_row() {
        let mut rig = Rig::with(Session::default(), 1.0 / 60.0);
        enlarge_rack(&mut rig);
        rig.h.state_mut().browser.tab = crate::browser::Tab::Plugins;
        let channels: Vec<_> = (0..rig.app().session.project.channels.len()).collect();
        rig.run("channel.group", json!({"channels": channels, "group": "Drums"}));
        rig.run("channel.filter", json!({"group": ""}));
        rig.frames(3);
        assert!(shown(&rig.app().session).is_empty());
        let instrument = "browser.plugin.pluck";
        let add = rig.rect("rack.add");
        let blank = add.center() - vec2(0.0, add.height() * 2.0);
        rig.drag(rig.rect(instrument).center(), blank);
        assert_eq!(shown(&rig.app().session), [0]);
        assert_eq!(rig.app().session.project.channels[0].plugin.kind, PluginKind::Pluck);
        assert!(blank.y > rig.rect("rack.0.name").bottom());
        rig.drag(rig.rect(instrument).center(), blank);
        assert_eq!(shown(&rig.app().session), [0, 1]);
        rig.run("edit.undo", json!({}));
        assert_eq!(shown(&rig.app().session), [0]);
        rig.drag(rig.rect(instrument).center(), rig.rect("rack.add").center());
        assert_eq!(shown(&rig.app().session), [0, 1]);
    }

    #[test]
    fn channel_names_cannot_shift_the_step_or_note_columns() {
        let mut session = Session::default();
        session.view.browser = false;
        session.execute("channel.set", &json!({"channel": 1, "name": "A long channel name that cannot fit in the rack"})).unwrap();
        session.execute("note.add", &json!({"channel": 2, "start": 0, "len": 96, "key": 60})).unwrap();
        let rig = Rig::with(session, 1.0 / 60.0);
        let first = rig.rect("rack.0.step0");
        let second = rig.rect("rack.1.step0");
        assert_eq!(first.x_range(), second.x_range(), "beat columns align across short and long labels");
        let add = rig.rect("rack.add");
        let name = rig.rect("rack.0.name");
        assert!(name.x_range().contains(add.center().x) && add.x_range().contains(name.center().x), "the add action belongs below the channel names");
        assert!(first.bottom() < second.top(), "a visible gap separates neighbouring step lanes");
        assert!(rig.rect("rack.0.name").bottom() < rig.rect("rack.1.name").top(), "channel faces stay separate");
        let notes = rig.rect("rack.2.notes");
        assert_eq!(first.left(), notes.left(), "the piano roll preview starts on the same beat");
        assert_eq!(rig.rect("rack.0.step15").right(), notes.right(), "the preview spans the bar");
        assert!(rig.rect("rack.1.name").right() <= rig.rect("rack.1.select").left(), "the name stays clear of the selector");
    }

    #[test]
    fn the_rack_lamp_and_selector_accept_clicks_beyond_their_marks() {
        let mut rig = Rig::with(Session::default(), 1.0 / 60.0);
        let state = |rig: &Rig, key: &str| {
            let tree = rig.tree();
            tree.find_key(key).into_iter().find_map(|node| tree.toggled_of(node)).unwrap()
        };
        let (lamp, selector) = ("rack.1.mute", "rack.1.select");
        let (on, off) = (craft::behavior::Mixed::Same(true), craft::behavior::Mixed::Same(false));
        assert_eq!((state(&rig, lamp), state(&rig, selector)), (on, off));
        rig.click_at(rig.rect(selector).right_center() - vec2(2.0, 0.0), json!({}));
        assert_eq!(steps::selection(&rig.app().session), [1]);
        rig.click_at(rig.rect(lamp).left_center() + vec2(2.0, 0.0), json!({}));
        assert!(rig.app().session.project.channels[1].muted);
        assert_eq!((state(&rig, lamp), state(&rig, selector)), (off, on));
    }

    #[test]
    fn right_click_solos_selected_channels_directly_and_the_keyboard_offers_the_same_choice() {
        let mut rig = Rig::with(Session::default(), 1.0 / 60.0);
        rig.click("rack.0.select");
        rig.send("ui.click", json!({"id": "rack.2.select", "ctrl": true}));
        let solos = |rig: &Rig| rig.app().session.project.channels.iter().enumerate().filter(|(_, channel)| channel.solo).map(|(i, _)| i).collect::<Vec<_>>();
        let lamp = "rack.0.mute";
        rig.send("ui.click", json!({"id": lamp, "button": "secondary"}));
        assert_eq!(solos(&rig), [0, 2]);
        assert!(!rig.has("rack.0.mute.menu.solo"));
        rig.click_at(rig.rect(lamp).center(), json!({"button": "secondary"}));
        assert!(solos(&rig).is_empty());
        assert!(!rig.app().session.project.channels[0].muted);
        rig.send("ui.focus", json!({"id": lamp}));
        crate::tests_journeys::chord(&mut rig, "shift", "F10");
        rig.click("rack.0.mute.menu.solo");
        assert_eq!(solos(&rig), [0, 2]);
    }

    #[test]
    fn rows_select_together_move_by_dragging_and_the_footer_sets_the_length() {
        let mut session = Session::default();
        session.view.browser = false;
        let mut rig = Rig::with(session, 1.0 / 60.0);
        let selected = |rig: &Rig| steps::selection(&rig.app().session);
        let muted = |rig: &Rig| rig.app().session.project.channels.iter().map(|c| c.muted).collect::<Vec<_>>();
        let names = |rig: &Rig| rig.app().session.project.channels.iter().map(|c| c.name.clone()).collect::<Vec<_>>();

        rig.click("rack.0.select");
        rig.send("ui.click", json!({"id": "rack.2.select", "ctrl": true}));
        assert_eq!(selected(&rig), [0, 2], "Ctrl+click adds a row");
        // A row's mute lamp works on the selection the row is part of; another row's on its own.
        rig.click("rack.0.mute");
        assert_eq!(muted(&rig), [true, false, true, false]);
        rig.click("rack.1.mute");
        assert_eq!(muted(&rig), [true, true, true, false]);
        rig.send("ui.click", json!({"id": "rack.3.select", "shift": true}));
        assert_eq!(selected(&rig), [2, 3], "Shift+click reaches from the focused row");
        rig.send("ui.click", json!({"id": "rack.1.select", "button": "secondary"}));
        assert_eq!(selected(&rig), [0, 1, 2, 3], "a right-click selects every row on show");
        rig.click("rack.1.select");
        assert_eq!(selected(&rig), [1], "a plain click selects the one row");

        // The first row dragged to under the third: one undo step.
        let under = rig.rect("rack.2.name").center_bottom() + vec2(0.0, 3.0);
        let from = rig.rect("rack.0.name").center();
        rig.drag(from, under);
        assert_eq!(names(&rig), ["Clap", "Hat", "Kick", "Snare"]);
        rig.run("edit.undo", json!({}));
        assert_eq!(names(&rig), ["Kick", "Clap", "Hat", "Snare"]);

        // The length steps from auto to one bar to two.
        rig.click("rack.length");
        assert_eq!(rig.app().session.project.patterns[0].bars, 1);
        rig.click("rack.length");
        assert_eq!(rig.app().session.project.patterns[0].bars, 2);

        // The wheel over the routing box moves the channel a mixer track on.
        let before = rig.app().session.project.channels[1].insert;
        rig.send("ui.scroll", json!({"id": "rack.1.insert", "dy": 40}));
        assert_ne!(rig.app().session.project.channels[1].insert, before, "the wheel turned the channel's mixer track");

        // The header's filter leaves only the rows of the group.
        rig.run("channel.group", json!({"channels": [0], "group": "Drums"}));
        rig.click("rack.filter");
        rig.click("rack.filter.2");
        assert_eq!(rig.app().session.view.rack.filter.as_deref(), Some("Drums"));
        assert!(rig.has("rack.0.name") && !rig.has("rack.1.name"), "only the group's rows are on show");
    }

    #[test]
    fn a_bar_of_three_four_shows_twelve_steps_and_the_row_menu_goes_by_id() {
        let mut session = Session::default();
        session.view.browser = false;
        session.execute("pattern.timeSignature", &json!({"numerator": 3, "denominator": 4})).unwrap();
        session.execute("channel.step", &json!({"channel": 0, "step": 11})).unwrap();
        let mut rig = Rig::with(session, 1.0 / 60.0);
        assert!(rig.has("rack.0.step11") && !rig.has("rack.0.step12"), "a bar of 3/4 is twelve steps");

        let name = rig.rect("rack.0.name").center();
        rig.click_at(name, json!({"button": "secondary"}));
        assert!(rig.has("rack.0.menu.rename") && rig.has("rack.0.menu.color") && rig.has("rack.0.menu.clearNotesInThisPattern"));
        rig.click("rack.0.menu.rotateRight");
        let project = &rig.app().session.project;
        let starts: Vec<u32> = project.patterns[0].notes[&project.channels[0].id].iter().map(|n| n.start).collect();
        assert_eq!(starts, [0], "the last step of the 3/4 bar wraps to the first");
        assert!(!rig.has("rack.0.menu.rotateRight"), "choosing an item closes the menu");
    }

    #[test]
    fn deleting_a_selected_row_keeps_the_selected_channels_of_other_groups() {
        let mut rig = Rig::with(Session::default(), 1.0 / 60.0);
        rig.run("channel.group", json!({"channels": [0, 1], "group": "Drums"}));
        rig.click("rack.3.select");
        rig.send("ui.click", json!({"id": "rack.0.select", "ctrl": true}));
        rig.click("rack.filter");
        rig.click("rack.filter.2");
        assert!(rig.has("rack.0.name") && !rig.has("rack.3.name"));
        rig.pick(rig.rect("rack.0.name").center(), "rack.0.menu", "delete");
        let names: Vec<_> = rig.app().session.project.channels.iter().map(|c| c.name.as_str()).collect();
        assert_eq!(names, ["Clap", "Hat", "Snare"]);
        // No selected row left on show: the rack shows all, with Snare selected and no other.
        assert_eq!(rig.app().session.view.rack.filter, None);
        assert_eq!(steps::selection(&rig.app().session), [2]);
    }

    #[test]
    fn ctrl_click_under_a_filter_keeps_the_selected_channels_it_hides() {
        let mut rig = Rig::with(Session::default(), 1.0 / 60.0);
        rig.run("channel.group", json!({"channels": [0, 1], "group": "Drums"}));
        rig.run("channel.selectMany", json!({"channels": [0, 3], "channel": 0}));
        rig.run("channel.filter", json!({"group": "Drums"}));
        rig.send("ui.click", json!({"id": "rack.1.select", "ctrl": true}));
        rig.run("channel.filter", json!({}));
        assert_eq!(steps::selection(&rig.app().session), [0, 1, 3]);
    }

    #[test]
    fn ctrl_click_while_the_filter_hides_the_focus_keeps_every_selected_channel() {
        // Kick, Clap and Hat selected with Kick focused; the filter shows Clap, Hat and Snare.
        let mut rig = Rig::with(Session::default(), 1.0 / 60.0);
        rig.run("channel.group", json!({"channels": [1, 2, 3], "group": "Drums"}));
        rig.run("channel.selectMany", json!({"channels": [0, 1, 2], "channel": 0}));
        rig.run("channel.filter", json!({"group": "Drums"}));
        rig.send("ui.click", json!({"id": "rack.3.select", "ctrl": true}));
        rig.run("channel.filter", json!({}));
        assert_eq!(steps::selection(&rig.app().session), [0, 1, 2, 3]);
    }

    #[test]
    fn rack_menu_sorts_keep_the_focused_and_selected_channels() {
        let mut rig = crate::rig::Rig::with(Session::default(), 1.0 / 60.0);
        rig.run("channel.set", json!({"channel": 0, "insert": 5}));
        rig.run("channel.selectMany", json!({"channels": [0, 2], "channel": 0}));
        let ids = |s: &Session| s.project.channels.iter().map(|ch| ch.id).collect::<Vec<_>>();
        let original = ids(&rig.app().session);
        let check_selection = |s: &Session| {
            assert_eq!(s.project.channels[s.channel].id, original[0]);
            assert_eq!(s.view.rack.selected, [original[0], original[2]]);
        };
        // The menu opens on a row that is not selected: the sort leaves the selection alone.
        for (item, order) in [("sortByName", [1, 2, 0, 3]), ("sortByMixerTrack", [1, 2, 3, 0])] {
            rig.pick(rig.rect("rack.1.name").center(), "rack.1.menu", item);
            assert_eq!(ids(&rig.app().session), order.map(|i| original[i]));
            check_selection(&rig.app().session);
            rig.run("edit.undo", json!({}));
            assert_eq!(ids(&rig.app().session), original);
            check_selection(&rig.app().session);
        }
    }

    /// Two MIDI keyboards, "A" and "B", that deliver what the test plays on them.
    #[derive(Clone, Default)]
    struct Keys(std::rc::Rc<std::cell::RefCell<Vec<(&'static str, [u8; 3])>>>);

    impl crate::midi::MidiInputHost for Keys {
        fn ports(&self) -> Vec<String> {
            vec!["A".into(), "B".into()]
        }

        fn open(&mut self, _: &std::collections::BTreeSet<String>) -> Result<(), String> {
            Ok(())
        }

        fn poll(&mut self) -> Vec<(Arc<str>, crate::midi::MidiEvent)> {
            self.0.borrow_mut().drain(..).filter_map(|(port, message)| Some((port.into(), crate::midi::MidiEvent::parse(&message)?))).collect()
        }
    }

    /// The pitches of the kit's samplers: each plays a tone of its own.
    const KIT: [f32; 3] = [300.0, 450.0, 675.0];

    /// The app with a kit of three samplers, the rows the rack shows, the first of them selected,
    /// and the rack preview on MIDI channel 10; the keyboards it listens to, and where the kit is.
    fn kit() -> (LoopcraftApp, Keys, usize) {
        crate::rig::scratch_data();
        let mut session = Session::default();
        let rate = 48_000;
        for (n, hz) in KIT.into_iter().enumerate() {
            let tone = (0..10 * rate).map(|i| 0.5 * (std::f32::consts::TAU * hz * i as f32 / rate as f32).sin()).collect();
            session.add_sample(&format!("tone{n}"), loopcraft_dsp::AudioBuffer { sample_rate: rate, channels: vec![tone] });
            session.execute("channel.add", &json!({"kind": "sampler", "sample": format!("tone{n}")})).unwrap();
        }
        let kit = session.project.channels.len() - KIT.len();
        let keys = Keys::default();
        let mut app = LoopcraftApp::new(session);
        app.attach_midi_input(Box::new(keys.clone()));
        for row in &mut Arc::make_mut(&mut app.session.project).channels[kit..] {
            row.group = "Kit".into();
        }
        app.session.view.rack.filter = Some("Kit".into());
        app.session.channel = kit;
        app.exec("options.set", json!({"midi_rack_preview": 10}));
        (app, keys, kit)
    }

    /// Plays `message` on keyboard `port`, as the app takes MIDI in a frame.
    fn send(app: &mut LoopcraftApp, keys: &Keys, port: &'static str, message: [u8; 3]) {
        keys.0.borrow_mut().push((port, message));
        app.midi_input();
    }

    /// The pitch the app sounds, in Hz, from what it renders next (0 in silence).
    fn pitch(app: &LoopcraftApp) -> f32 {
        let rate = loopcraft_engine::DEFAULT_SAMPLE_RATE;
        let mut block = vec![0.0f32; 2 * (rate / 4.0) as usize];
        // A quarter second past the attack resolves zero crossings to within 2 Hz.
        app.session.with_renderer(|r| (0..2).for_each(|_| r.render(&mut block)));
        let left: Vec<f32> = block.iter().step_by(2).copied().collect();
        if left.iter().all(|s| s.abs() < 1e-3) {
            return 0.0;
        }
        let crossings = left.windows(2).filter(|w| (w[0] < 0.0) != (w[1] < 0.0)).count();
        crossings as f32 / 2.0 / (left.len() as f32 / rate)
    }

    fn near(heard: f32, hz: f32) -> bool {
        (heard - hz).abs() < hz * 0.03
    }

    /// How many voices still sound a second on.
    fn settled(app: &LoopcraftApp) -> usize {
        let mut block = vec![0.0f32; 2 * 4800];
        app.session.with_renderer(|r| {
            (0..10).for_each(|_| r.render(&mut block));
            r.voice_count()
        })
    }

    #[test]
    fn adjacent_keys_on_the_rack_preview_channel_play_the_rows_in_order() {
        let (mut app, keys, kit) = kit();
        // Three adjacent keys from C4 play the three rows in order, each at the pitch of its steps.
        for (key, hz) in [48, 49, 50].into_iter().zip(KIT) {
            send(&mut app, &keys, "A", [0x99, key, 100]);
            let heard = pitch(&app);
            assert!(near(heard, hz), "key {key}: {heard} Hz, not {hz}");
            send(&mut app, &keys, "A", [0x89, key, 0]);
            assert_eq!(settled(&app), 0, "key {key} let go");
        }
        // Keys past the rows play nothing.
        for key in [47, 51] {
            send(&mut app, &keys, "A", [0x99, key, 100]);
            assert_eq!(pitch(&app), 0.0, "key {key}");
        }
        // The same keys on another MIDI channel play the selected sampler at their own pitches.
        for (key, hz) in [(48, KIT[0] / 2.0), (49, KIT[0] / 2.0 * 2f32.powf(1.0 / 12.0)), (50, KIT[0] / 2.0 * 2f32.powf(2.0 / 12.0))] {
            send(&mut app, &keys, "A", [0x90, key, 100]);
            let heard = pitch(&app);
            assert!(near(heard, hz), "key {key}: {heard} Hz, not {hz}");
            assert!(app.held.iter().any(|held| held.0 == key && held.1.index(&app.session.project) == Some(kit)));
            send(&mut app, &keys, "A", [0x80, key, 0]);
            assert_eq!(settled(&app), 0, "key {key} let go");
        }
    }

    #[test]
    fn rack_preview_notes_end_by_the_way_they_started() {
        let (mut app, keys, _) = kit();
        let voices = |app: &LoopcraftApp| app.session.with_renderer(|r| r.voice_count());
        // C4 previews the selected sampler at its own pitch; C5 on another MIDI channel plays it
        // there too. Letting go of either leaves the other sounding.
        for first in [[0x80, 60, 0], [0x89, 48, 0]] {
            send(&mut app, &keys, "A", [0x99, 48, 100]);
            send(&mut app, &keys, "A", [0x90, 60, 100]);
            assert_eq!(voices(&app), 2);
            send(&mut app, &keys, "A", first);
            assert_eq!(settled(&app), 1, "{first:?} let go of its own note only");
            assert!(near(pitch(&app), KIT[0]));
            let other = if first[1] == 60 { [0x89, 48, 0] } else { [0x80, 60, 0] };
            send(&mut app, &keys, "A", other);
            assert_eq!(settled(&app), 0);
        }
        // The same key on two keyboards: each lets go of its own.
        send(&mut app, &keys, "A", [0x99, 49, 100]);
        send(&mut app, &keys, "B", [0x99, 49, 100]);
        assert_eq!(voices(&app), 2);
        send(&mut app, &keys, "A", [0x89, 49, 0]);
        assert_eq!(settled(&app), 1);
        send(&mut app, &keys, "B", [0x89, 49, 0]);
        assert_eq!(settled(&app), 0);
        // A preview held while the preview moves away, or the performance pads take its MIDI
        // channel, still ends with its key, and leaves a keyboard's note alone.
        send(&mut app, &keys, "A", [0x90, 72, 100]);
        for reroute in [json!({"midi_rack_preview": 0}), json!({"midi_rack_preview": 3})] {
            app.exec("options.set", json!({"midi_rack_preview": 10}));
            send(&mut app, &keys, "A", [0x99, 50, 100]);
            app.exec("options.set", reroute);
            send(&mut app, &keys, "A", [0x89, 50, 0]);
            assert_eq!(settled(&app), 1);
        }
        send(&mut app, &keys, "A", [0x80, 72, 0]);
        assert_eq!(settled(&app), 0);
        app.exec("options.set", json!({"midi_rack_preview": 10}));
        // A key of the preview's channel that lands on no row is the preview's going up too: it
        // leaves the same key held on another MIDI channel sounding.
        send(&mut app, &keys, "A", [0x90, 51, 100]);
        send(&mut app, &keys, "A", [0x99, 51, 100]);
        send(&mut app, &keys, "A", [0x89, 51, 0]);
        assert_eq!(settled(&app), 1);
        send(&mut app, &keys, "A", [0x80, 51, 0]);
        assert_eq!(settled(&app), 0);
        // The performance pads take the preview's channel while it and a keyboard's note sound:
        // the preview's key-up still ends its own note only.
        app.exec("tools.performanceMode", json!({}));
        app.exec("perform.midi", json!({"channel": 5}));
        send(&mut app, &keys, "A", [0x90, 72, 100]);
        send(&mut app, &keys, "A", [0x99, 50, 100]);
        assert_eq!(voices(&app), 2);
        app.exec("perform.midi", json!({"channel": 10}));
        send(&mut app, &keys, "A", [0x89, 50, 0]);
        assert_eq!(settled(&app), 1);
        assert!(app.previewed.is_empty());
        send(&mut app, &keys, "A", [0x80, 72, 0]);
        assert_eq!(settled(&app), 0);
    }

    #[test]
    fn selected_samplers_become_a_kit_from_the_row_menu() {
        let mut session = Session::default();
        for name in ["kick", "snare"] {
            session.add_sample(name, loopcraft_dsp::AudioBuffer { sample_rate: 8000, channels: vec![vec![0.5; 800]] });
            session.execute("channel.add", &json!({"kind": "sampler", "sample": name})).unwrap();
        }
        let last = session.project.channels.len() - 1;
        let mut rig = crate::rig::Rig::with(session, 1.0 / 60.0);
        let row = |rig: &crate::rig::Rig, n: usize| rig.rect(&format!("rack.{n}.name")).center();
        // One sampler alone, or one that is not a sampler among them, makes no kit.
        rig.click_at(row(&rig, last), json!({"button": "secondary"}));
        assert!(rig.has(&format!("rack.{last}.menu.rename")) && !rig.has(&format!("rack.{last}.menu.makeADrumKitOfTheSelected")));
        rig.key("Escape");
        rig.run("channel.selectMany", json!({"channels": [0, last - 1, last], "channel": last}));
        rig.click_at(row(&rig, last), json!({"button": "secondary"}));
        assert!(!rig.has(&format!("rack.{last}.menu.makeADrumKitOfTheSelected")));
        rig.key("Escape");
        rig.run("channel.selectMany", json!({"channels": [last - 1, last], "channel": last}));
        rig.pick(row(&rig, last), &format!("rack.{last}.menu"), "makeADrumKitOfTheSelected");
        let project = &rig.app().session.project;
        let kit = &project.channels[last - 1].plugin;
        assert!(project.channels.len() == last && kit.kind == PluginKind::DrumPads && kit.samples[..2] == ["kick", "snare"], "{}", rig.app().status);
    }

    #[test]
    fn the_graph_editors_bars_are_sliders_named_by_their_step_that_the_arrows_turn() {
        use egui::accesskit::Role;
        use egui_kittest::kittest::Queryable;
        let mut session = Session::default();
        for step in [0, 2] {
            session.execute("channel.step", &json!({"channel": 0, "step": step, "on": true})).unwrap();
        }
        let mut rig = crate::rig::Rig::with(session, 1.0 / 60.0);
        rig.click("rack.graph");
        rig.frames(4);
        let notes = |rig: &crate::rig::Rig| {
            let s = &rig.app().session;
            s.project.patterns[0].notes[&s.project.channels[0].id].iter().map(|n| ((n.vel * 100.0).round(), n.key)).collect::<Vec<_>>()
        };
        let undo = |rig: &crate::rig::Rig| rig.app().session.history().0.len();
        let bar = rig.h.get_by_role_and_label(Role::Slider, "Velocity, step 3");
        assert_eq!(bar.value().as_deref(), Some("78%"));
        bar.focus();
        rig.frames(3);
        let before = undo(&rig);
        for key in [egui::Key::ArrowUp, egui::Key::ArrowUp] {
            rig.h.key_press(key);
            rig.frames(4);
        }
        assert_eq!((notes(&rig), undo(&rig) - before), (vec![(78.0, ROOT_KEY), (80.0, ROOT_KEY)], 2), "a step's velocity, an undo step a key");
        assert_eq!(rig.h.get_by_role_and_label(Role::Slider, "Velocity, step 3").value().as_deref(), Some("80%"));

        // Tab goes from one note's bar to the next, over the empty columns between them.
        rig.h.get_by_role_and_label(Role::Slider, "Velocity, step 1").focus();
        rig.frames(3);
        rig.h.key_press(egui::Key::Tab);
        rig.frames(3);
        assert!(rig.h.get_by_role_and_label(Role::Slider, "Velocity, step 3").is_focused(), "Tab skips the empty step 2");
        assert!(rig.h.query_by_role_and_label(Role::Button, "Velocity, step 2").is_none(), "an empty column is no control");

        // A pitch goes a semitone a key, however small a hundredth of the bar is.
        rig.click("rack.graph.kind");
        rig.click("rack.graph.kind.pitch");
        rig.frames(4);
        rig.h.get_by_role_and_label(Role::Slider, "Pitch, step 1").focus();
        rig.frames(3);
        rig.h.key_press(egui::Key::ArrowUp);
        rig.frames(4);
        assert_eq!(notes(&rig), [(78.0, ROOT_KEY + 1), (80.0, ROOT_KEY)]);
        assert_eq!(rig.h.get_by_role_and_label(Role::Slider, "Pitch, step 1").value().as_deref(), Some("+1 semitone"));
    }
}
