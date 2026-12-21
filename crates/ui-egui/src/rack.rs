//! The channel rack: a header with the group filter, then one row per instrument with mute, pan,
//! volume, mixer routing, the channel button (drag it to reorder), the selection light and the
//! step sequencer (or a miniature of the piano roll when the channel has melodic notes), and
//! under the rows the graph editor: a bar per step of the selected channel. Files and
//! instruments dragged out of the browser land on a row or between two.

use std::sync::Arc;

use egui::{Align2, PointerButton, Pos2, Rect, Response, Sense, Ui, pos2, vec2};
use loopcraft_audio::channel::{MAX_EVENTS, Played, Tone, expand};
use loopcraft_engine::{Session, prefs, steps};
use loopcraft_project::{ClipSource, Note, PluginKind, Project, ROOT_KEY, STEP, drum_pads};
use serde_json::json;

use crate::focus::{self, Cell};
use crate::midi::MidiNote;
use crate::theme as t;
use crate::widgets::{self, Icon};
use crate::{FileDialog, LoopcraftApp, PluginTarget, mixer};

pub const WIDTH: f32 = 520.0;
const ROW: f32 = 30.0;
/// The room over the first row (the group filter is in the title bar).
const HEAD: f32 = 10.0;
/// The footer under the rows, with the button that adds a channel.
const FOOT: f32 = 38.0;
/// The lengths the footer's control steps through, in bars; 0 follows the notes.
const LENGTHS: [u32; 5] = [0, 1, 2, 4, 8];
const STEPS_X: f32 = 251.0;
/// From one step's button to the next.
const STEP_PITCH: f32 = 16.0;
/// The most steps a row shows (four bars of 4/4); longer patterns are edited in the piano roll.
const MAX_STEPS: u32 = 64;

const GRAPH_H: f32 = 76.0;

/// How a row's steps fall into the time signature: steps to the beat and to the bar.
#[derive(Clone, Copy)]
struct Beats {
    beat: u32,
    bar: u32,
}

impl Beats {
    fn of(project: &Project) -> Self {
        Beats { beat: (project.beat_ticks() / STEP).max(1), bar: (project.bar_ticks() / STEP).max(1) }
    }

    /// Left edge of a step's button: one every 16 px (the beats are told apart by their shade).
    fn x(self, step: u32) -> f32 {
        STEPS_X + step as f32 * STEP_PITCH
    }

    /// Whether the step is in the second shade: the beats of a bar alternate, and every bar
    /// starts on the first.
    fn alt(self, step: u32) -> bool {
        step % self.bar / self.beat % 2 == 1
    }
}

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
enum Graph {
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

/// A held pointer button, for gestures that paint across a group of controls (the step buttons,
/// the graph's bars): egui gives a press to the control it began on, so the others ask here.
#[derive(Clone, Copy)]
struct Press {
    pos: Pos2,
    /// Where the pointer was a frame ago: a fast drag paints everything it passed.
    from: Pos2,
    started: f64,
    secondary: bool,
}

impl Press {
    fn read(ui: &Ui) -> Option<Press> {
        ui.input(|i| {
            let (pos, started) = (i.pointer.latest_pos()?, i.pointer.press_start_time()?);
            Some(Press { pos, from: pos - i.pointer.delta(), started, secondary: i.pointer.secondary_down() })
        })
    }

    /// Whether the press began on a control of `group`. Ask for each control of the group.
    fn began_on(self, ui: &Ui, group: &'static str, resp: &Response) -> bool {
        let id = egui::Id::unique(group);
        if resp.is_pointer_button_down_on() {
            ui.data_mut(|d| d.insert_temp(id, self.started));
        }
        ui.data(|d| d.get_temp::<f64>(id)) == Some(self.started)
    }

    /// Whether this frame's movement passed over `rect`.
    fn swept(self, rect: Rect) -> bool {
        Rect::from_two_pos(self.from, self.pos).intersects(rect)
    }

    /// The height at which the pointer is in, or this frame crossed the middle of, the column `x`.
    fn crossing(self, x: egui::Rangef) -> Option<f32> {
        let along = (x.center() - self.from.x) / (self.pos.x - self.from.x);
        if x.contains(self.pos.x) {
            Some(self.pos.y)
        } else {
            // Not a number when the pointer stood still, which no range contains.
            (0.0..1.0).contains(&along).then(|| egui::lerp(self.from.y..=self.pos.y, along))
        }
    }

    /// The undo key of the gesture: everything one press paints is one step.
    fn key(self, group: &str) -> String {
        format!("{group}#{}", self.started)
    }
}

/// The channels the rack shows, by index: all of them, or the ones in the group its filter names
/// (a group that is gone shows them all).
pub(crate) fn shown(session: &Session) -> Vec<usize> {
    let channels = &session.project.channels;
    let filter = session.view.rack.filter.as_deref().filter(|group| group.is_empty() || channels.iter().any(|c| c.group == *group));
    channels.iter().enumerate().filter(|(_, c)| filter.is_none_or(|group| c.group == group)).map(|(i, _)| i).collect()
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
        if kept.contains(&*app.previewed[i].port) {
            continue;
        }
        let note = app.previewed[i].note.take();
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
/// playhead, and the ones a written note reaches as the renderer plays it ([`expand`]: the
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
            let Some((row, channel)) = channels.iter().enumerate().find(|(i, c)| c.id == *id && project.channel_audible(*i)) else { continue };
            let sounds = |n: &&Note| !n.muted && !n.slide;
            for n in notes.iter().filter(sounds).filter(|n| n.start >= from && f64::from(n.start) <= at) {
                chord.clear();
                if channel.settings.arp() != 0 {
                    // A chord is one arpeggio: its first note plays it, over the keys that start with it.
                    let mut together = notes.iter().filter(sounds).filter(|m| m.start == n.start);
                    if together.next().is_some_and(|first| !std::ptr::eq(first, n)) {
                        continue;
                    }
                    // (Which steps light goes by the keys alone: the tones' filters are left out.)
                    chord.extend(std::iter::once(n).chain(together).take(MAX_CHORD).map(|m| Tone::of(m.key)));
                    Tone::order(&mut chord);
                }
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
                expand(channels, row, &played, &chord, &mut events);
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

/// How bright the light of channel `id` is: full while the channel plays (`lit`), then fading
/// out over a fraction of a second rather than snapping off between notes.
fn glow(ui: &Ui, id: u32, lit: bool) -> f32 {
    // With reduce motion the light goes out as it came on: at once.
    let fade = if t::eases() { (-ui.input(|i| i.stable_dt).min(0.1) / 0.09).exp() } else { 0.0 };
    let level = ui.data_mut(|data| {
        let level = data.get_temp_mut_or_default::<f32>(egui::Id::unique(("rack.light", id)));
        *level = if lit { 1.0 } else { *level * fade };
        if *level < 0.03 {
            *level = 0.0;
        }
        *level
    });
    if level > 0.0 && !lit {
        ui.ctx().request_repaint();
    }
    level
}

/// The size a floating rack asked for `size` takes (`chrome`, its frame and title bar, included):
/// whole steps across and whole rows down, at least four steps and a row.
pub fn fit(size: egui::Vec2, chrome: egui::Vec2) -> egui::Vec2 {
    let steps = ((size.x - chrome.x - STEPS_X - 10.0) / STEP_PITCH).round().max(4.0);
    let rows = ((size.y - chrome.y - HEAD - FOOT) / ROW).round().max(1.0);
    vec2(chrome.x + STEPS_X + 10.0 + steps * STEP_PITCH, chrome.y + HEAD + FOOT + rows * ROW)
}

/// The height the rack wants: its header, its rows, the graph editor when open, and the footer.
pub fn height(session: &Session, ctx: &egui::Context) -> f32 {
    let graph = if ctx.data(|d| d.get_temp::<bool>(egui::Id::unique("rack.graph"))).unwrap_or(false) { GRAPH_H } else { 0.0 };
    HEAD + shown(session).len() as f32 * ROW + graph + FOOT + 4.0
}

/// The rack's tools in its title bar (`app.dock.bar`): the group filter on the left; the swing,
/// the pattern length and the graph editor's switch on the right, when the title leaves them room.
pub fn tools(app: &mut LoopcraftApp, ui: &mut Ui) {
    let project = app.session.project.clone();
    let pattern = app.session.pattern;
    let (bar, title_min) = (app.dock.bar, app.dock.title_min);
    let p = ui.painter().clone();
    let groups = steps::groups(&project);
    let options: Vec<&str> = ["All", "Unsorted"].into_iter().chain(groups.iter().copied()).collect();
    let current = match app.session.view.rack.filter.as_deref() {
        None => 0,
        Some("") => 1,
        Some(group) => groups.iter().position(|name| *name == group).map_or(0, |n| n + 2),
    };
    let filter = Rect::from_min_size(pos2(bar.left(), bar.center().y - 11.0), vec2(96.0, 22.0));
    let shown_as = options.get(current).copied().unwrap_or_default();
    // (How many of the channels it shows, when not all, is in its hint.)
    let shown = shown(&app.session).len();
    let hint = if shown < project.channels.len() {
        format!("Channel group: the channels the rack shows ({shown} of {} channels)", project.channels.len())
    } else {
        "Channel group: the channels the rack shows".to_string()
    };
    if let Some(n) = widgets::dropdown(app, ui, "rack.filter", filter, shown_as, &options, Some(current), &hint) {
        let group = match n {
            0 => json!({}),
            1 => json!({"group": ""}),
            n => json!({"group": options.get(n)}),
        };
        app.exec("channel.filter", group);
    }
    let left = filter.right() + 4.0;
    // From the right: the graph editor's switch, the length, the swing.
    const RIGHT: f32 = 26.0 + 50.0 + 30.0;
    if bar.right() - left - RIGHT < title_min {
        app.dock.tools_end(left, bar.right());
        return;
    }
    let graph = Rect::from_center_size(pos2(bar.right() - 13.0, bar.center().y), egui::Vec2::splat(22.0));
    let open = ui.data(|d| d.get_temp::<bool>(egui::Id::unique("rack.graph")).unwrap_or(false));
    let hint = "Graph editor: velocity, pan, pitch and shift of the selected channel's steps";
    widgets::bare_button(app, ui, "rack.graph", graph, Icon::Mixer, open, t::TEXT(), hint);
    let bars = project.pattern_len(pattern) / project.bar_ticks().max(1);
    let set = project.patterns.get(pattern).map_or(0, |pat| pat.bars);
    let bars_label = |bars: u32| format!("{bars} bar{}", if bars == 1 { "" } else { "s" });
    let length = Rect::from_center_size(pos2(graph.left() - 27.0, bar.center().y), vec2(46.0, 22.0));
    let hint = "Pattern length: click for the next of auto, 1, 2, 4 and 8 bars; right-click to choose. Auto follows the notes";
    let resp = widgets::hit(app, ui, "rack.length", length, Sense::click(), hint);
    let shown_as = if set == 0 { format!("Auto {bars}") } else { bars_label(bars) };
    widgets::lcd(&p, length, &shown_as, 11.0, widgets::mix(t::TEXT_DIM(), t::TEXT(), widgets::hover(&p, &resp)), Align2::CENTER_CENTER);
    // A length that is none of the steps (set by a command) goes back to auto.
    let mut wanted = resp.clicked().then(|| LENGTHS.iter().position(|len| *len == set).and_then(|at| LENGTHS.get(at + 1)).copied().unwrap_or(0));
    resp.context_menu(|ui| {
        for len in LENGTHS {
            let label = if len == 0 { "Auto: follow the notes".to_string() } else { bars_label(len) };
            if widgets::menu_item(app, ui, "rack.length.menu", &len.to_string(), &label, len != set) {
                wanted = Some(len);
            }
        }
    });
    if let Some(len) = wanted {
        app.exec("pattern.length", json!({"pattern": pattern, "bars": len}));
    }
    let swing = Rect::from_center_size(pos2(length.left() - 16.0, bar.center().y), egui::Vec2::splat(24.0));
    if let Some(v) = widgets::knob(app, ui, "rack.swing", swing, project.swing, 0.0, "Swing: how late every second step plays") {
        let key = app.drag_key("swing");
        app.exec("transport.swing", json!({"amount": v, "drag": key}));
    }
    app.dock.tools_end(left, swing.left() - 4.0);
}

pub fn show(app: &mut LoopcraftApp, ui: &mut Ui) {
    let project = app.session.project.clone();
    let pattern = app.session.pattern;
    let rows = shown(&app.session);
    let selected = steps::selection(&app.session);
    // What a row's own controls work on: the selection when the row is part of it.
    let targets = |i: usize| if selected.contains(&i) { selected.clone() } else { vec![i] };
    let lit = if app.transport.playing { sounding(&app.session, app.transport.tick) } else { Vec::new() };
    let panel = ui.clip_rect();
    ui.painter().rect_filled(panel, 0.0, t::RACK());
    // One button per sixteenth of the pattern's length, which is whole bars of the time signature;
    // the panel scrolls when that is wide.
    let beats = Beats::of(&project);
    let steps = steps_of(&project, pattern);
    let width = WIDTH.max(beats.x(steps) + 10.0);
    // The graph editor is view state of this panel alone, kept in egui's memory under the toggle's
    // id: whether it is open (a `bool`) and what it edits (a `Graph`). The toggle is painted in the
    // footer but its click is read here, so the panel is sized for the strip in the same frame.
    let graph_id = egui::Id::unique("rack.graph");
    let (was_open, kind) = ui.data(|d| (d.get_temp::<bool>(graph_id).unwrap_or(false), d.get_temp::<Graph>(graph_id).unwrap_or_default()));
    let graph_open = was_open != ui.ctx().read_response(graph_id).is_some_and(|r| r.clicked());
    let mut graph_kind = kind;
    let rows_h = rows.len() as f32 * ROW;
    let (rect, _) = ui.allocate_exact_size(vec2(width, HEAD + rows_h + if graph_open { GRAPH_H } else { 0.0 } + FOOT), Sense::hover());
    let top = rect.top() + HEAD;
    let p = ui.painter().clone();
    let no_notes = Vec::new();
    let notes_of = |id: u32| project.patterns.get(pattern).and_then(|pat| pat.notes.get(&id)).unwrap_or(&no_notes);
    let press = Press::read(ui);
    if graph_open != was_open {
        ui.data_mut(|d| d.insert_temp(graph_id, graph_open));
        if graph_open {
            // The dock sizes the rack for its rows, so bring the strip and the footer into view.
            ui.scroll_to_rect(Rect::from_x_y_ranges(ui.clip_rect().x_range(), rect.bottom() - GRAPH_H - 38.0..=rect.bottom()), Some(egui::Align::BOTTOM));
        }
    }

    let groups = steps::groups(&project);
    // The line between two rows where a dragged channel, or something out of the browser, would go.
    let slot_y = |slot: usize| top + 6.0 + ROW * slot as f32;
    let slot_at = |y: f32| (((y - slot_y(0)) / ROW).round().max(0.0) as usize).min(rows.len());
    // The channel index a new row in `slot` takes.
    let index_of = |slot: usize| rows.get(slot).copied().unwrap_or_else(|| rows.last().map_or(0, |last| last + 1));
    let insertion = |slot: usize| {
        p.line_segment([pos2(rect.left() + 6.0, slot_y(slot)), pos2(rect.left() + STEPS_X - 6.0, slot_y(slot))], egui::Stroke::new(2.0, t::ACCENT()));
    };
    let (ctrl, shift) = ui.input(|i| (i.modifiers.command, i.modifiers.shift));

    // Rows and steps scrolled out of the panel are neither painted nor registered. A drag or an
    // open menu belongs to a control that has to stay, wherever it is scrolled to: then all are kept.
    let cull = ui.ctx().dragged_id().is_none() && !egui::Popup::is_any_open(ui.ctx());
    let hidden = |r: Rect| cull && !panel.intersects(r);
    // To the keyboard a row is two Tab stops, its controls and its steps, and the rows together
    // are two grids: the arrows go along a row and to the same place in the rows beside it. The
    // cell the keyboard is on, or is sent to, is laid out wherever it is scrolled to.
    let (controls, stepped) = (egui::Id::unique("rack.controls"), egui::Id::unique("rack.steps"));
    for (row, (i, ch)) in rows.iter().filter_map(|&i| Some((i, project.channels.get(i)?))).enumerate() {
        let cy = slot_y(row) + ROW / 2.0;
        if hidden(Rect::from_x_y_ranges(rect.x_range(), cy - ROW..=cy + ROW)) && !app.focus.keeps(controls, None, row) && !app.focus.keeps(stepped, None, row) {
            continue;
        }
        let control = |col: usize| Cell::at(controls, col, row).stop(controls.with(row));
        if row > 0 {
            let y = cy - ROW / 2.0;
            p.line_segment([pos2(rect.left() + 6.0, y), pos2(rect.right() - 6.0, y)], egui::Stroke::new(1.0, egui::Color32::from_black_alpha(34)));
            p.line_segment([pos2(rect.left() + 6.0, y + 1.0), pos2(rect.right() - 6.0, y + 1.0)], egui::Stroke::new(1.0, egui::Color32::from_white_alpha(16)));
        }
        let cell = |x: f32, w: f32, h: f32| Rect::from_min_size(pos2(rect.left() + x, cy - h / 2.0), vec2(w, h));
        let id = |what: &str| format!("rack.{i}.{what}");
        // To a screen reader a row is a group named by its channel, and its controls are named
        // by what they are within it.
        let row_rect = Rect::from_x_y_ranges(rect.x_range(), cy - ROW / 2.0..=cy + ROW / 2.0);
        let row_ui = widgets::group(app, ui, egui::Id::unique(("rack.row", ch.id)), row_rect, || format!("{}, channel {}", ch.name, i + 1));
        let ui = &row_ui;

        let resp = widgets::led(app, ui, &id("mute"), cell(10.0, 15.0, 15.0), project.channel_audible(i), "Mute / solo: click to mute, right-click to solo");
        widgets::access(app, ui, resp.id, |node| node.set_label("Audible"));
        app.focus.cell(ui, resp.id, control(0));
        if resp.clicked() {
            app.exec("channel.set", json!({"channels": targets(i), "muted": !ch.muted}));
        }
        if resp.secondary_clicked() {
            app.exec("channel.set", json!({"channels": targets(i), "solo": !ch.solo}));
        }
        if let Some(v) = widgets::knob(app, ui, &id("pan"), cell(28.0, 17.0, 17.0), (ch.pan + 1.0) / 2.0, 0.5, "Channel panning") {
            let key = app.drag_key(&id("pan"));
            app.exec("channel.set", json!({"channel": i, "pan": v * 2.0 - 1.0, "drag": key}));
        }
        app.focus.cell(ui, egui::Id::unique(id("pan")), control(1).slider());
        widgets::access(app, ui, egui::Id::unique(id("pan")), |node| {
            node.set_label("Panning");
            node.set_value(mixer::pan_reading(ch.pan));
        });
        mixer::target_menu(app, ui, &id("pan"), json!({"type": "channel-pan", "channel": ch.id}));
        if let Some(v) = widgets::knob(app, ui, &id("volume"), cell(46.0, 17.0, 17.0), ch.volume, 0.78, "Channel volume") {
            let key = app.drag_key(&id("volume"));
            app.exec("channel.set", json!({"channel": i, "volume": v, "drag": key}));
        }
        app.focus.cell(ui, egui::Id::unique(id("volume")), control(2).slider());
        widgets::access(app, ui, egui::Id::unique(id("volume")), |node| {
            node.set_label("Volume");
            node.set_value(format!("{:.0}%", ch.volume * 100.0));
        });
        mixer::target_menu(app, ui, &id("volume"), json!({"type": "channel-volume", "channel": ch.id}));

        let route = cell(66.0, 33.0, 24.0);
        // (The box answers a little beyond its drawing: there is that much room around it.)
        let hint = "Target mixer track: drag up or down, or turn the wheel; — is the master";
        let resp = widgets::hit(app, ui, &id("insert"), route.expand(1.0), Sense::click_and_drag(), hint);
        app.focus.cell(ui, resp.id, control(3));
        widgets::lcd(&p, route, &if ch.insert == 0 { "—".to_string() } else { ch.insert.to_string() }, 17.0, t::TEXT(), Align2::RIGHT_CENTER);
        // The wheel over the box moves a track a notch, and is kept from scrolling the rack.
        let turned = |input: &mut egui::InputState| {
            input.smooth_scroll_delta = egui::Vec2::ZERO;
            let turns = input.events.iter().filter_map(|e| if let egui::Event::MouseWheel { delta, .. } = e { Some(delta.y) } else { None });
            turns.sum::<f32>()
        };
        let wheel = if resp.hovered() { ui.input_mut(turned) } else { 0.0 };
        let notch = f32::from(i8::from(wheel > 0.0) - i8::from(wheel < 0.0));
        // Accumulate sub-step drags in egui's per-widget memory so slow drags still move.
        let dragged = widgets::drag_amount(ui, &resp, 8.0).map_or(0.0, |d| {
            ui.data_mut(|data| {
                let acc = data.get_temp_mut_or_default::<f32>(resp.id);
                *acc += d;
                let whole = acc.trunc();
                *acc -= whole;
                whole
            })
        });
        let target = (ch.insert as f32 + dragged + notch).clamp(0.0, project.mixer.len().saturating_sub(1) as f32) as usize;
        if target != ch.insert {
            let key = if notch == 0.0 { app.drag_key(&id("insert")) } else { id("insert.wheel") };
            app.exec("channel.set", json!({"channel": i, "insert": target, "drag": key}));
        }

        let name = cell(108.0, 112.0, 26.0);
        let hint = "Channel: click to open the instrument, drag up or down to move it, right-click for more";
        let resp = widgets::hit(app, ui, &id("name"), name, Sense::click_and_drag(), hint);
        app.focus.cell(ui, resp.id, control(4));
        widgets::access(app, ui, resp.id, |node| node.set_label("Open instrument"));
        // The lettering leaves the right end to the light that shows the channel playing.
        let lettering = p.with_clip_rect(Rect::from_min_max(name.min + vec2(2.0, 2.0), name.max - vec2(14.0, 2.0)));
        let sink = if resp.is_pointer_button_down_on() { 1.0 } else { 0.0 };
        // A face of the channel's colour gone most of the way to grey, its colour as a tab; the
        // channel the rack is on is outlined in the accent.
        let on = app.session.channel == i;
        let lift = 0.3 * widgets::hover(&p, &resp) + if on { 0.2 } else { 0.0 };
        let face = widgets::mix(widgets::mix(t::rgb_of(ch.color), t::RACK_BUTTON(), 0.6), t::HAIRLINE(), lift);
        widgets::raised(&p, name, 3.0, face, resp.is_pointer_button_down_on());
        if on {
            p.rect_stroke(name, t::RADIUS, egui::Stroke::new(1.0, t::ACCENT()), egui::StrokeKind::Inside);
        }
        p.rect_filled(Rect::from_min_size(name.min + vec2(3.0, 5.0), vec2(3.0, name.height() - 10.0)), 1.5, widgets::tint(t::rgb_of(ch.color), 0.25));
        lettering.text(name.left_center() + vec2(9.0, sink), Align2::LEFT_CENTER, &ch.name, t::font(t::BODY), widgets::ink(face));
        widgets::lamp(&p, pos2(name.right() - 8.0, cy + sink), 2.0, t::LED(), glow(ui, ch.id, lit.contains(&ch.id)));
        if resp.clicked() {
            app.exec("channel.select", json!({"channel": i}));
            app.open_plugin(PluginTarget::Channel(ch.id));
        }
        // Dragged up or down, the row goes where the line is when it is let go.
        if (resp.dragged_by(PointerButton::Primary) || resp.drag_stopped_by(PointerButton::Primary))
            && let Some(pos) = ui.ctx().pointer_interact_pos()
        {
            let slot = slot_at(pos.y);
            let to = index_of(slot);
            let to = if to > i { to - 1 } else { to };
            if resp.drag_stopped() && to != i {
                app.exec("channel.move", json!({"channel": i, "to": to}));
            } else if to != i {
                insertion(slot);
            }
        }
        let mut action: Option<(&str, serde_json::Value)> = None;
        let (mut rename, mut new_group) = (false, false);
        resp.context_menu(|ui| {
            let menu = id("menu");
            // The channels layered under this one, by index, and with the selected ones added.
            let layer: Vec<usize> = ch.settings.layer.iter().filter_map(|child| project.channels.iter().position(|c| c.id == *child)).collect();
            let layered: Vec<usize> = layer.iter().chain(&selected).copied().filter(|child| *child != i).collect();
            rename = widgets::menu_item(app, ui, &menu, "rename", "Rename…", true);
            if let Some(color) = widgets::color_menu(app, ui, &menu, ch.color, "Channel colour") {
                action = Some(("channel.set", json!({"channels": targets(i), "color": color})));
            }
            let entry = widgets::sub_menu(ui, "Move to group", |ui| {
                for (n, group) in ["Unsorted"].into_iter().chain(groups.iter().copied()).enumerate() {
                    if widgets::menu_item(app, ui, &menu, &format!("group{n}"), group, true) {
                        action = Some(("channel.group", json!({"channels": targets(i), "group": if n == 0 { "" } else { group }})));
                    }
                }
                ui.separator();
                new_group = widgets::menu_item(app, ui, &menu, "newGroup", "New group…", true);
            });
            widgets::submenu(app, ui, &format!("{menu}.group"), "Move to group", &entry);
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
                ("Route to free mixer track", "channel.routeToFree", json!({"channels": targets(i)})),
                ("Move up", "channel.moveUp", json!({"channels": targets(i)})),
                ("Move down", "channel.moveDown", json!({"channels": targets(i)})),
                ("Clone", "channel.clone", json!({"channels": targets(i)})),
                ("Delete", "channel.remove", json!({"channels": targets(i)})),
                ("", "", json!(null)),
                ("Sort by name", "channel.sort", json!({"by": "name"})),
                ("Sort by mixer track", "channel.sort", json!({"by": "insert"})),
                ("", "", json!(null)),
                ("Save state…", "channel.saveState", json!({"channel": i})),
                ("Load state…", "channel.loadState", json!({"channel": i})),
            ] {
                if label.is_empty() {
                    ui.separator();
                } else if widgets::menu_item(app, ui, &menu, &widgets::menu_id(label), label, true) {
                    action = Some((command, params));
                }
            }
            // A kit comes apart into a sampler channel a pad.
            if ch.plugin.kind == PluginKind::DrumPads && widgets::menu_item(app, ui, &menu, "splitKitIntoChannels", "Split kit into channels", true) {
                action = Some(("pads.toChannels", json!({"channel": i})));
            }
            // Several samplers with a sample, selected together, go into one kit, a pad each.
            let kit = targets(i);
            let one_shots =
                kit.iter().all(|c| project.channels.get(*c).is_some_and(|ch| ch.plugin.kind == PluginKind::Sampler && !ch.plugin.sample.is_empty()));
            if (2..=drum_pads::PADS).contains(&kit.len())
                && one_shots
                && widgets::menu_item(app, ui, &menu, "makeADrumKitOfTheSelected", "Make a drum kit of the selected", true)
            {
                action = Some(("pads.fromChannels", json!({"channels": kit})));
            }
        });
        if rename {
            app.ask("Rename channel", &ch.name, "channel.set", json!({"channel": i}));
        }
        if new_group {
            app.ask("New channel group", "", "channel.group", json!({"channels": targets(i)}));
        }
        if let Some((command, mut params)) = action {
            if command != "channel.sort" {
                app.exec("channel.select", json!({"channel": i}));
            }
            // The state files are picked in the host's dialog.
            match FileDialog::of_state(command).map(|dialog| app.pick(dialog)) {
                // The dialog was cancelled.
                Some(None) => {}
                picked => {
                    if let Some(path) = picked.flatten() {
                        params["path"] = json!(path);
                    }
                    app.exec(command, params);
                }
            }
        }

        let select = cell(228.0, 6.0, 22.0);
        let hint = "Channel selector: click to select, Ctrl+click to add or take away, Shift+click up to here, right-click for all";
        // The light is narrow; what answers is all the room between the name and the steps.
        let resp = widgets::hit(app, ui, &id("select"), cell(222.0, STEPS_X - 222.0, 22.0), Sense::click(), hint);
        app.focus.cell(ui, resp.id, control(5));
        widgets::access(app, ui, resp.id, |node| {
            node.set_label("Selected");
            node.set_toggled(selected.contains(&i).into());
        });
        let picked: Option<Vec<usize>> = if resp.secondary_clicked() {
            // All the rows on show; again, back to this one.
            Some(if rows.iter().all(|row| selected.contains(row)) { vec![i] } else { rows.clone() })
        } else if !resp.clicked() {
            None
        } else if shift {
            let (from, to) = (app.session.channel.min(i), app.session.channel.max(i));
            Some(rows.iter().copied().filter(|row| (from..=to).contains(row)).collect())
        } else if ctrl {
            let kept: Vec<usize> = selected.iter().copied().filter(|row| *row != i).collect();
            Some(if selected.contains(&i) { kept } else { selected.iter().copied().chain([i]).collect() }).filter(|rows| !rows.is_empty())
        } else {
            Some(vec![i])
        };
        if let Some(picked) = picked {
            // The row clicked takes the focus, unless the click took it out of the selection.
            app.exec("channel.selectMany", json!({"channels": picked, "channel": picked.contains(&i).then_some(i)}));
        }
        widgets::sunken(&p, select, 2.0, t::INSET_DARK());
        if selected.contains(&i) {
            if app.session.channel == i {
                p.rect_filled(select.expand(2.0), 3.0, t::LED().gamma_multiply(0.18));
            }
            p.rect_filled(select.shrink(1.0), 1.0, t::LED());
        }

        let notes = notes_of(ch.id);
        if let Some(mask) = step_mask(notes) {
            for step in 0..steps {
                let r = cell(beats.x(step), 13.0, 19.0);
                if hidden(r.expand(3.0)) && !app.focus.keeps(stepped, Some(step as usize), row) {
                    continue;
                }
                let on = mask >> step & 1 == 1;
                let resp = widgets::hit(
                    app,
                    ui,
                    &id(&format!("step{step}")),
                    r,
                    Sense::click(),
                    "Step: click or drag across to switch on, with the right button to switch off",
                );
                app.focus.cell(ui, resp.id, Cell::at(stepped, step as usize, row).stop(stepped.with(row)).stride(beats.beat));
                // "Step 5", of 16, on or off, in the row's group.
                widgets::access(app, ui, resp.id, |node| {
                    node.set_label(format!("Step {}", step + 1));
                    node.set_position_in_set(step as usize + 1);
                    node.set_size_of_set(steps as usize);
                    node.set_toggled(on.into());
                });
                let color = match (on, beats.alt(step)) {
                    (true, false) => t::STEP_A_ON(),
                    (true, true) => t::STEP_B_ON(),
                    (false, false) => t::STEP_A(),
                    (false, true) => t::STEP_B(),
                };
                let near = widgets::hover(&p, &resp);
                if on {
                    widgets::lit(&p, r, 2.5, near);
                } else {
                    widgets::raised(&p, r, 2.5, widgets::mix(color, t::HAIRLINE(), 0.4 * near), resp.is_pointer_button_down_on());
                }
                // A held button paints every step it passes; a click too quick to be seen held still counts.
                let painted = press.filter(|d| d.began_on(ui, "rack.steps", &resp) && d.swept(r));
                let want = painted.map(|d| !d.secondary).or_else(|| (resp.clicked() || resp.secondary_clicked()).then(|| resp.clicked()));
                if want.is_some_and(|want| want != on) {
                    app.exec("channel.step", json!({"channel": i, "step": step, "on": want, "drag": painted.map(|d| d.key("steps"))}));
                }
            }
        } else {
            let r = Rect::from_min_max(cell(STEPS_X, 0.0, 22.0).min, pos2(rect.right() - 8.0, cy + 11.0));
            let resp = widgets::hit(app, ui, &id("notes"), r, Sense::click(), "Click to edit these notes in the piano roll");
            app.focus.cell(ui, resp.id, Cell::at(stepped, 0, row).stop(stepped.with(row)));
            widgets::sunken(&p, r, 2.0, t::INSET());
            mini_notes(&p, r.shrink(2.0), &project, pattern, Some(ch.id), t::rgb_of(ch.color).gamma_multiply(1.4));
            if resp.clicked() {
                app.exec("channel.select", json!({"channel": i}));
                app.exec("view.pianoRoll", json!({"open": true}));
            }
        }
    }

    if graph_open {
        let strip = Rect::from_min_max(pos2(rect.left() + 8.0, top + 10.0 + rows_h), pos2(rect.right() - 8.0, top + rows_h + GRAPH_H));
        let (label, param) = graph_kind.names();
        let kind = Rect::from_min_size(pos2(rect.left() + 108.0, strip.top()), vec2(112.0, 22.0));
        widgets::text_button(app, ui, "rack.graph.kind", kind, label, false, "What the graph's bars edit");
        if let Some(resp) = ui.ctx().read_response(egui::Id::unique("rack.graph.kind")) {
            egui::Popup::menu(&resp).show(|ui| {
                for g in Graph::ALL {
                    let (label, param) = g.names();
                    if widgets::menu_item(app, ui, "rack.graph.kind.menu", param, label, true) {
                        graph_kind = g;
                    }
                }
            });
        }
        let channel = app.session.channel;
        let ch = project.channels.get(channel);
        if let Some(ch) = ch {
            widgets::label(&p, Rect::from_min_size(kind.left_bottom() + vec2(2.0, 4.0), vec2(kind.width(), 14.0)), &ch.name, 10.0, t::TEXT_DIM());
        }
        let notes = ch.map_or(&no_notes, |ch| notes_of(ch.id));
        for step in 0..steps {
            let r = Rect::from_min_max(pos2(rect.left() + beats.x(step), strip.top()), pos2(rect.left() + beats.x(step) + 13.0, strip.bottom()));
            let note = steps::in_cell(notes, step).and_then(|at| notes.get(at));
            // A column with no note has nothing to turn, so it takes no Tab stop; a sweep may still begin on it.
            let sense = if note.is_some() { Sense::click() } else { Sense::CLICK };
            let resp = widgets::hit(app, ui, &format!("rack.graph.bar{step}"), r, sense, "Graph: click or drag across the bars to set each step's value");
            widgets::sunken(&p, r, 2.0, t::INSET_DARK());
            let inner = r.shrink(2.0);
            if graph_kind.bipolar() {
                p.line_segment([inner.left_center(), inner.right_center()], t::line(t::TEXT_DIM().gamma_multiply(0.45)));
            }
            // A bar is a slider named by its step, which the arrows turn as they turn a knob.
            widgets::access(app, ui, resp.id, |node| {
                node.set_label(format!("{label}, step {}", step + 1));
                match note.map(|n| graph_kind.frac(n)) {
                    Some(frac) => focus::slider(node, frac, Some(graph_kind.reading(frac))),
                    None => node.set_role(egui::accesskit::Role::Label),
                }
            });
            let Some(note) = note else { continue };
            let frac = graph_kind.frac(note);
            let nudged = app.focus.nudge(ui, &resp).map(|nudge| {
                let to = nudge.of(frac, graph_kind.rest());
                match (nudge, graph_kind.choices()) {
                    (focus::Nudge::By(_), Some(choices)) if to != frac => (frac + (to - frac).signum() / choices as f32).clamp(0.0, 1.0),
                    _ => to,
                }
            });
            let (y, base) = (inner.bottom() - frac * inner.height(), if graph_kind.bipolar() { inner.center().y } else { inner.bottom() });
            let color = widgets::tint(if beats.alt(step) { t::STEP_B_ON() } else { t::STEP_A_ON() }, 0.2 * widgets::hover(&p, &resp));
            p.rect_filled(Rect::from_two_pos(pos2(inner.left(), base), pos2(inner.right(), y)), 0.0, color.gamma_multiply(0.55));
            // The cap marks the value even where the bar has no height: silence, centre, on the grid.
            p.rect_filled(
                Rect::from_center_size(pos2(inner.center().x, y.clamp(inner.top() + 1.0, inner.bottom() - 1.0)), vec2(inner.width(), 2.0)),
                0.0,
                color,
            );
            // Only the column counts, so a sweep above or below the strip pins the value.
            let painted = press.filter(|d| !d.secondary && d.began_on(ui, "rack.bars", &resp));
            let at = painted.and_then(|d| d.crossing(r.x_range())).or_else(|| resp.clicked().then(|| resp.interact_pointer_pos()).flatten().map(|at| at.y));
            let value = nudged.or_else(|| at.map(|y| ((inner.bottom() - y) / inner.height()).clamp(0.0, 1.0))).map(|frac| graph_kind.value(frac));
            if let Some(value) = value.filter(|v| (v - graph_kind.value(frac)).abs() > 1e-4) {
                let mut params = json!({"channel": channel, "step": step, "drag": painted.map(|d| d.key("bars"))});
                params[param] = json!(value);
                app.exec("step.set", params);
            }
        }
    }

    if graph_kind != kind {
        ui.data_mut(|d| d.insert_temp(graph_id, graph_kind));
    }
    // Something dragged out of the browser: onto the middle of a row that plays such a file, else
    // between two rows as a new channel.
    if app.drag.is_some()
        && let Some(pos) = ui.ctx().pointer_latest_pos().filter(|pos| ui.clip_rect().contains(*pos) && ui.rect_contains_pointer(rect))
    {
        let at = (pos.y - slot_y(0)) / ROW;
        let under = Some(at).filter(|at| *at >= 0.0 && (0.25..0.75).contains(&at.fract())).map(|at| at as usize);
        let takes = |payload: &crate::DragPayload| {
            let row = under.filter(|row| rows.get(*row).and_then(|i| project.channels.get(*i)).is_some_and(|ch| payload.loads_into(ch.plugin.kind)));
            (row, row.and_then(|row| rows.get(row).copied()))
        };
        let (row, over) = app.drag.as_ref().map_or((None, None), |drag| takes(&drag.payload));
        let slot = slot_at(pos.y);
        if app.offer_drop(|payload| payload.on_rack(over, index_of(slot))) {
            match row {
                Some(row) => {
                    let lane = Rect::from_min_max(pos2(rect.left() + 6.0, slot_y(row) + 2.0), pos2(rect.left() + STEPS_X - 6.0, slot_y(row + 1) - 2.0));
                    p.rect_stroke(lane, 3.0, egui::Stroke::new(1.5, t::ACCENT()), egui::StrokeKind::Inside);
                }
                None => insertion(slot),
            }
        }
    }

    let add = Rect::from_min_max(pos2(rect.left() + 108.0, rect.bottom() - 30.0), pos2(rect.left() + 220.0, rect.bottom() - 9.0));
    let resp = widgets::icon_button(app, ui, "rack.add", add, Icon::Plus, false, t::TEXT(), "Add a channel");
    let (mut kind, mut installed) = (None, None);
    // A click on the list's scroll bar must not close it: its entries close it when chosen.
    egui::Popup::menu(&resp).close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside).show(|ui| {
        widgets::menu_scroll(ui, "rack.add.menu", |ui| {
            for k in loopcraft_engine::workspace::visible_kinds().iter().filter(|k| k.is_generator()) {
                if widgets::menu_item(app, ui, "rack.add.menu", k.id(), k.label(), true) {
                    kind = Some(*k);
                }
            }
            installed = widgets::installed_instruments(app, ui, "rack.add.menu");
        });
    });
    if let Some(k) = kind {
        app.exec("channel.add", json!({"kind": k.id()}));
    }
    if let Some(plugin) = installed {
        app.exec("plugin.addInstalled", json!({"plugin": plugin}));
    }
}

/// The notes of a pattern (every channel's, or only `channel`'s) drawn to fit `rect`: time across,
/// pitch (over the notes' own range) up. A miniature is turned into triangles once for a project
/// and a place on screen, and painted from that for as long as both stay.
pub fn mini_notes(p: &egui::Painter, rect: Rect, project: &Arc<Project>, pattern: usize, channel: Option<u32>, color: egui::Color32) {
    let p = p.with_clip_rect(rect);
    let (ctx, clip) = (p.ctx(), p.clip_rect());
    let place = [rect.min, rect.max, clip.min, clip.max].map(|at| (at.x.to_bits(), at.y.to_bits()));
    let made = || {
        let notes = project.patterns.get(pattern).into_iter().flat_map(|pat| &pat.notes).filter(|(id, _)| channel.is_none_or(|only| only == **id));
        let notes = notes.flat_map(|(_, notes)| notes);
        let len = project.pattern_len(pattern).max(1) as f32;
        let (lo, hi) = notes.clone().fold((127u8, 0u8), |(lo, hi), n| (lo.min(n.key), hi.max(n.key)));
        let span = f32::from(hi.saturating_sub(lo)).max(1.0) + 1.0;
        let h = (rect.height() / span).clamp(1.0, 4.0);
        let shape = |n: &Note| {
            let x = rect.left() + rect.width() * n.start as f32 / len;
            let w = (rect.width() * n.len as f32 / len - 1.0).max(1.5);
            let y = rect.bottom() - (f32::from(n.key.saturating_sub(lo)) + 1.0) / span * rect.height();
            egui::epaint::ClippedShape::new(clip, egui::Shape::rect_filled(Rect::from_min_size(pos2(x, y), vec2(w, h)), 0.0, color))
        };
        let meshes = ctx.tessellate(notes.map(shape).collect(), ctx.pixels_per_point()).into_iter().filter_map(|made| match made.primitive {
            egui::epaint::Primitive::Mesh(mesh) => Some(mesh),
            egui::epaint::Primitive::Callback(_) => None,
        });
        let mesh = meshes.reduce(|mut all, more| {
            all.append(more);
            all
        });
        (Arc::clone(project), mesh.map(Arc::new))
    };
    if let (_, Some(mesh)) = widgets::cached(ctx, "rack.miniature", (Arc::as_ptr(project) as usize, pattern, channel, place, color), made) {
        p.add(egui::Shape::Mesh(mesh));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ControlRequest;
    use serde_json::Value;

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
    }

    #[test]
    fn rows_select_together_move_by_dragging_and_the_footer_sets_the_length() {
        let mut session = Session::default();
        session.view.browser = false;
        // (Docked, as wide as its steps need.)
        crate::rig::tiled(&mut session);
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
            let project = app.session.project.clone();
            let rect = |id: &str| app.last_widgets.iter().rev().find(|(widget, _)| widget == id).map(|(_, rect)| *rect);
            (project, steps::selection(&app.session), rect("rack.2.name"), rect("rack.0.step31").is_some(), rect("rack.1.name").is_some())
        };
        let names = |project: &Project| project.channels.iter().map(|c| c.name.clone()).collect::<Vec<_>>();

        send("ui.click", json!({"id": "rack.0.select"}));
        let (.., selected, _, _, _) = send("ui.click", json!({"id": "rack.2.select", "ctrl": true}));
        assert_eq!(selected, [0, 2]);
        // A row's mute light works on the selection the row is part of; another row's on its own.
        let (project, ..) = send("ui.click", json!({"id": "rack.0.mute"}));
        assert_eq!(project.channels.iter().map(|c| c.muted).collect::<Vec<_>>(), [true, false, true, false]);
        let (project, ..) = send("ui.click", json!({"id": "rack.1.mute"}));
        assert_eq!(project.channels.iter().map(|c| c.muted).collect::<Vec<_>>(), [true, true, true, false]);
        let (.., selected, _, _, _) = send("ui.click", json!({"id": "rack.3.select", "shift": true}));
        assert_eq!(selected, [2, 3], "Shift+click reaches from the focused row");
        let (.., selected, _, _, _) = send("ui.click", json!({"id": "rack.1.select", "button": "secondary"}));
        assert_eq!(selected, [0, 1, 2, 3]);
        let (.., selected, third, _, _) = send("ui.click", json!({"id": "rack.1.select"}));
        assert_eq!(selected, [1]);

        // The first row dragged to under the third: one undo step.
        let under = third.unwrap().center_bottom() + vec2(0.0, 3.0);
        let (project, ..) = send("ui.drag", json!({"from": "rack.0.name", "to": [under.x, under.y]}));
        assert_eq!(names(&project), ["Clap", "Hat", "Kick", "Snare"]);
        let (project, ..) = send("engine.execute", json!({"command": "edit.undo"}));
        assert_eq!(names(&project), ["Kick", "Clap", "Hat", "Snare"]);

        // The length steps from auto to one bar to two, and the rows show the steps.
        let (project, ..) = send("ui.click", json!({"id": "rack.length"}));
        assert_eq!(project.patterns[0].bars, 1);
        let (project, _, _, second_bar, _) = send("ui.click", json!({"id": "rack.length"}));
        assert!(project.patterns[0].bars == 2 && !second_bar, "the second bar is past the panel's edge: no control of it is on screen");
        let (_, _, _, second_bar, _) = send("ui.scroll", json!({"id": "rack.0.step15", "dx": -300}));
        assert!(second_bar, "scrolled to, its steps are there");
        send("ui.scroll", json!({"id": "rack.0.step31", "dx": 300}));
        // The wheel over the routing box moves the channel a mixer track on.
        let (project, ..) = send("ui.scroll", json!({"id": "rack.1.insert", "dy": 40}));
        assert_eq!(project.channels[1].insert, 3);

        // The header's filter leaves only the rows of the group.
        send("engine.execute", json!({"command": "channel.group", "params": {"channels": [0], "group": "Drums"}}));
        send("ui.click", json!({"id": "rack.filter"}));
        let (.., clap_shown) = send("ui.click", json!({"id": "rack.filter.2"}));
        assert!(!clap_shown && h.state().session.view.rack.filter.as_deref() == Some("Drums"));
    }

    #[test]
    fn steps_group_and_shade_by_the_beats_of_the_bar() {
        let mut project = Project::default();
        let groups = |project: &Project, steps: u32| {
            let beats = Beats::of(project);
            // The shade of each step, and whether they are evenly spaced (no gap sets the beats apart: their shade does).
            ((0..steps).map(|step| u8::from(beats.alt(step))).collect::<Vec<_>>(), beats.x(steps - 1) - beats.x(0) == (steps - 1) as f32 * STEP_PITCH)
        };
        assert_eq!(groups(&project, 16), (vec![0, 0, 0, 0, 1, 1, 1, 1, 0, 0, 0, 0, 1, 1, 1, 1], true));
        // 3/4: three beats of four steps, and the second bar starts on the first shade again.
        project.beats_per_bar = 3;
        assert_eq!(groups(&project, 24).0, [[0, 0, 0, 0, 1, 1, 1, 1, 0, 0, 0, 0]; 2].concat());
        // 6/8: six beats of two steps.
        (project.beats_per_bar, project.beat_unit) = (6, 8);
        assert_eq!(groups(&project, 12), (vec![0, 0, 1, 1, 0, 0, 1, 1, 0, 0, 1, 1], true));
        // A beat unit no file should hold still draws.
        project.beat_unit = 0;
        assert!(groups(&project, 4).1);
    }

    #[test]
    fn a_bar_of_three_four_shows_twelve_steps_and_the_row_menu_goes_by_id() {
        let mut session = Session::default();
        session.view.browser = false;
        // (Docked, as wide as its steps need.)
        crate::rig::tiled(&mut session);
        session.execute("pattern.timeSignature", &json!({"numerator": 3, "denominator": 4})).unwrap();
        session.execute("channel.step", &json!({"channel": 0, "step": 11})).unwrap();
        let mut h = egui_kittest::Harness::builder().with_size(vec2(1400.0, 860.0)).build_eframe(|_| LoopcraftApp::new(session));
        h.run_steps(3);
        let has = |h: &egui_kittest::Harness<'_, LoopcraftApp>, id: &str| h.state().widgets.iter().any(|(w, _)| w == id);
        assert!(has(&h, "rack.0.step11") && !has(&h, "rack.0.step12"));

        // What `ui.click` does with an id: a click in the middle of the rect registered under it.
        let click = |h: &mut egui_kittest::Harness<'_, LoopcraftApp>, id: &str, button: egui::PointerButton| {
            let at = h.state().widgets.iter().rev().find(|(w, _)| w == id).unwrap_or_else(|| panic!("no control '{id}' on screen")).1.center();
            h.event(egui::Event::PointerMoved(at));
            for pressed in [true, false] {
                h.event(egui::Event::PointerButton { pos: at, button, pressed, modifiers: egui::Modifiers::NONE });
            }
            h.run_steps(3);
        };
        click(&mut h, "rack.0.name", egui::PointerButton::Secondary);
        assert!(has(&h, "rack.0.menu.rename") && has(&h, "rack.0.menu.color") && has(&h, "rack.0.menu.clearNotesInThisPattern"));
        click(&mut h, "rack.0.menu.rotateRight", egui::PointerButton::Primary);
        let project = &h.state().session.project;
        let starts: Vec<u32> = project.patterns[0].notes[&project.channels[0].id].iter().map(|n| n.start).collect();
        assert_eq!(starts, [0], "the last step of the 3/4 bar wraps to the first");
        assert!(!has(&h, "rack.0.menu.rotateRight"), "choosing an item closes the menu");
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
        let mut app = LoopcraftApp::new(session).with_midi_input(Box::new(keys.clone()));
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
        let graph = egui::Id::unique("rack.graph");
        rig.h.ctx.data_mut(|d| d.insert_temp(graph, true));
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
        rig.h.ctx.data_mut(|d| d.insert_temp(graph, Graph::Pitch));
        rig.frames(4);
        rig.h.get_by_role_and_label(Role::Slider, "Pitch, step 1").focus();
        rig.frames(3);
        rig.h.key_press(egui::Key::ArrowUp);
        rig.frames(4);
        assert_eq!(notes(&rig), [(78.0, ROOT_KEY + 1), (80.0, ROOT_KEY)]);
        assert_eq!(rig.h.get_by_role_and_label(Role::Slider, "Pitch, step 1").value().as_deref(), Some("+1 semitone"));
    }
}
