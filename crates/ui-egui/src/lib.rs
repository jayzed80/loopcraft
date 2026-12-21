//! The LoopCraft egui frontend. A thin shell over [`loopcraft_engine::Session`]: panels read the
//! project and dispatch commands; nothing here owns document state. The same [`LoopcraftApp`] runs
//! in the desktop app, the web app and the headless snapshot harness, and is fully drivable through
//! [`ControlRequest`]s (commands, state inspection, synthetic pointer and keyboard input).
#![deny(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::unimplemented, clippy::todo, clippy::unreachable)]

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender};
use std::time::Duration;

use egui::{Align2, Rect, Sense, pos2, vec2};
use loopcraft_engine::pianoroll::{InputKeys, InputSource};
use loopcraft_engine::views::{self, Layout, Snap};
use loopcraft_engine::{
    COMMANDS, Held, LINKS, Session, Snapshot, prefs,
    recopts::{HeldChannel, LeadIn},
};
use loopcraft_project::{PluginKind, STEP};
use serde_json::{Value, json};

mod audioedit;
mod autocurve;
mod autoedit;
mod browser;
mod composer;
mod contributors;
mod control;
mod controllers;
mod export;
mod focus;
mod jobs;
mod markerlane;
pub mod midi;
mod midiimport;
mod mixer;
mod overview;
mod pads;
mod patterns;

#[cfg(test)]
mod perf;
mod perform;
mod piano;
mod pianotools;
mod pickers;
mod playlist;
mod plugin;
mod rack;
mod recording;
#[cfg(test)]
mod rig;
mod scripts;
mod settings;
mod surface;
mod tempolane;
#[cfg(test)]
mod tests_agent;
#[cfg(test)]
mod tests_extras;
#[cfg(test)]
mod tests_journeys;
#[cfg(test)]
mod tests_journeys2;
#[cfg(test)]
mod tests_stack;
pub mod theme;
mod toolbar;
mod welcome;
mod widgets;
mod workspace;

use theme as t;
use widgets::Icon;

/// One request on the control channel; the reply is `{"ok": true, "result": …}` or
/// `{"ok": false, "error": "…"}`.
pub struct ControlRequest {
    pub method: String,
    pub params: Value,
    pub reply: Sender<Value>,
    /// Set by whichever comes first: the app taking the request on, or its requester giving up
    /// on it (see [`ask`]). A request given up on is never carried out.
    taken: Arc<AtomicBool>,
}

impl ControlRequest {
    pub fn new(method: impl Into<String>, params: Value, reply: Sender<Value>) -> Self {
        ControlRequest { method: method.into(), params, reply, taken: Arc::default() }
    }

    /// The app takes the request on: false when its requester gave up on it first.
    pub(crate) fn take(&self) -> bool {
        !self.taken.swap(true, Ordering::AcqRel)
    }
}

/// How long a request waits for a frame to take it on. The app answers once a frame, and a frame
/// comes within a few milliseconds of being asked for, unless the window isn't being drawn.
pub const UNDRAWN_AFTER: Duration = Duration::from_secs(2);

/// How long a request the app has taken on may take to answer.
pub const ANSWER_WITHIN: Duration = Duration::from_secs(30);

/// What a requester hears when no frame took its request on in time.
pub const UNDRAWN: &str = "the window isn't being drawn (it is minimised or hidden, or the screen is off or locked), so LoopCraft can't answer until it's visible; the request was not carried out";

/// Sends one request to the app and waits for its reply, for a control channel on another thread
/// than the app's. `wake` asks the app for a frame. A request no frame takes on within
/// [`UNDRAWN_AFTER`] is given up on, and the reply says why ([`UNDRAWN`]): a window nobody can
/// see is not drawn on every system (a Wayland compositor sends it no frames), and the app answers
/// in its frames. One that was taken on is waited for up to [`ANSWER_WITHIN`].
pub fn ask(requests: &Sender<ControlRequest>, method: &str, params: Value, wake: impl Fn()) -> Value {
    ask_within(requests, method, params, wake, UNDRAWN_AFTER, ANSWER_WITHIN)
}

fn ask_within(requests: &Sender<ControlRequest>, method: &str, params: Value, wake: impl Fn(), undrawn: Duration, within: Duration) -> Value {
    let failed = |error: &str| json!({"ok": false, "error": error});
    let (reply, replies) = std::sync::mpsc::channel();
    let request = ControlRequest::new(method, params, reply);
    let taken = request.taken.clone();
    if requests.send(request).is_err() {
        return failed("the app is shutting down");
    }
    wake();
    let unanswered = || failed(&format!("the app did not answer within {} s", within.as_secs()));
    match replies.recv_timeout(undrawn) {
        Ok(reply) => return reply,
        Err(RecvTimeoutError::Disconnected) => return unanswered(),
        Err(RecvTimeoutError::Timeout) => {}
    }
    // No frame took it on: it is withdrawn, unless one does so just now.
    if !taken.swap(true, Ordering::AcqRel) {
        return failed(UNDRAWN);
    }
    replies.recv_timeout(within.saturating_sub(undrawn)).unwrap_or_else(|_| unanswered())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FileDialog {
    Open,
    Save,
    ExportWav,
    ImportAudio,
    ImportMidi,
    ExportMidi,
    /// A folder to write several files into.
    ExportFolder,
    ExportFlac,
    ExportMp3,
    ExportOgg,
    /// A folder to look for installed plugins in.
    PluginFolder,
    ExportZip,
    OpenZip,
    /// A mixer track state (`.loopmix`) to write, and one to read.
    SaveMixerState,
    OpenMixerState,
    /// A channel state (`.loopchan`) to write, and one to read.
    SaveChannelState,
    OpenChannelState,
    /// A SoundFont (`.sf2`) to read.
    OpenSoundFont,
}

impl FileDialog {
    /// The dialog for the state file `command` reads or writes, when a menu runs it: a
    /// programmatic call names its path.
    pub(crate) fn of_state(command: &str) -> Option<FileDialog> {
        Some(match command {
            "mixer.saveState" => FileDialog::SaveMixerState,
            "mixer.loadState" => FileDialog::OpenMixerState,
            "channel.saveState" => FileDialog::SaveChannelState,
            "channel.loadState" => FileDialog::OpenChannelState,
            _ => return None,
        })
    }
}

/// Supplied by the host (native dialogs on desktop); returns the chosen path.
pub type FilePicker = Box<dyn FnMut(FileDialog) -> Option<String>>;

pub use loopcraft_engine::recording::TakeFile;
pub use recording::{InputInfo, Latency, Monitored};

/// The system audio input, supplied by hosts that have one. `start` begins a take (opening the
/// device if it is not open: the moment the system may ask the user for the microphone) into
/// `file`: the host tells it the device's format (`TakeFile::begin`) and writes every channel of
/// what it hears to it as it comes, away from its audio callback. `stop` ends the take and hands
/// the file back.
pub trait AudioRecorder {
    fn start(&mut self, file: TakeFile) -> Result<(), String>;
    fn stop(&mut self) -> Result<TakeFile, String>;
    /// The loudest sample (0–1) heard since the last call while the device is open (a take,
    /// monitoring), from hosts that can say: the input meter shows it, and Options ▸ Start on
    /// input lets the song wait for it.
    fn level(&mut self) -> f32 {
        0.0
    }
    /// What the chosen input is, from hosts that can say: its channels, and its rate and latency
    /// once it has run. Asked when the audio settings change and after a take, not every frame.
    fn input(&mut self) -> Option<InputInfo> {
        None
    }
    /// Begins querying the chosen input's format without blocking the interface thread.
    /// Synchronous hosts answer immediately; desktop hosts probe on a background thread and
    /// deliver the result through [`Self::poll_input`].
    fn start_input_probe(&mut self) -> Option<Option<InputInfo>> {
        Some(self.input())
    }
    /// Finishes a background [`Self::start_input_probe`] once it has answered.
    fn poll_input(&mut self) -> Option<Option<InputInfo>> {
        None
    }
    /// Input monitoring: passes the live input on (opening the device) until handed `None`.
    fn monitor(&mut self, _to: Option<Monitored>) -> Result<(), String> {
        Err("this version of LoopCraft cannot pass its input on".into())
    }
}

/// How loud the audio input has to get to start a song that waits for it.
const INPUT_THRESHOLD: f32 = 0.05;

/// A take that began while the song waited for its input, from where the input was first heard:
/// the wait is not part of the take.
/// shortcut: a take whose song a key started (the input stayed quiet) keeps the wait at its head;
/// time the wait if recording audio is ever begun that way.
fn heard(mut audio: loopcraft_dsp::AudioBuffer) -> loopcraft_dsp::AudioBuffer {
    let loud = |i: usize| audio.channels.iter().any(|c| c.get(i).is_some_and(|s| s.abs() > INPUT_THRESHOLD));
    let first = (0..audio.frames()).find(|&i| loud(i)).unwrap_or(0);
    for channel in &mut audio.channels {
        channel.drain(..first.min(channel.len()));
    }
    audio
}

/// The system's audio devices, supplied by hosts that can choose among them. `apply` opens the
/// output as the preferences ask (falling back where the device will not) and answers with what
/// was actually opened, for display; an error leaves the app running silent.
///
/// A host may keep the output playing by itself: open it again when it would not open or its
/// device fails, and deliver each outcome through [`Self::poll`] as it comes (the desktop host
/// does, as a minimised window may draw no frame to do it in).
pub trait AudioSettingsHost {
    fn outputs(&self) -> Vec<String>;
    fn inputs(&self) -> Vec<String>;
    fn apply(&mut self, prefs: &loopcraft_engine::prefs::Prefs) -> Result<String, String>;
    /// Begins opening the output for `prefs` without blocking the interface thread. Synchronous
    /// hosts answer immediately; desktop hosts open in the background and deliver the outcome
    /// through [`Self::poll`].
    fn start_apply(&mut self, prefs: &loopcraft_engine::prefs::Prefs) -> Option<Result<String, String>> {
        Some(self.apply(prefs))
    }
    /// Finishes a background [`Self::start_apply`] once the device has opened or failed, and
    /// afterwards says, one outcome per call, when the output stopped or came back.
    fn poll(&mut self) -> Option<Result<String, String>> {
        None
    }
    /// How late what is played is heard, as far as the open output says.
    fn latency(&self) -> Option<Latency> {
        None
    }
}

/// What the operating system's own accessibility settings say, as far as the platform reports
/// them: `None` is a setting it does not report (or could not be read).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct SystemSight {
    /// A high-contrast mode or "increase contrast" is on.
    pub high_contrast: Option<bool>,
    /// How much larger the system draws its text (1.0 is as it comes).
    pub text_scale: Option<f64>,
    /// The window system already puts the text size in the window's own scale (X11 desktops that
    /// turn it into the Xft DPI). The interface is then zoomed only by what the window's scale
    /// does not carry, so the text size counts once.
    pub text_scale_in_window: bool,
    /// Animations are switched off, or "reduce motion" is on.
    pub reduce_motion: Option<bool>,
}

/// The system's accessibility settings, supplied by hosts that can read them. Interface scale,
/// high contrast and reduce motion follow them unless the user chose otherwise in Settings.
pub trait SystemSettingsHost {
    /// What the settings say now, when that differs from what was last answered (the first call
    /// answers whatever is known). Called every frame: reading the system belongs elsewhere.
    fn poll(&mut self) -> Option<SystemSight>;
    /// The first reading is still on its way (not: it came, and found nothing). The workspace is
    /// first drawn once it is in, so it is not first seen at a scale and contrast nobody chose;
    /// a reader that stalls holds it back for a moment at most.
    fn waiting(&self) -> bool {
        false
    }
}

/// Installed plugins' own editors, supplied by hosts that load plugins
/// ([`loopcraft_engine::hosting`]). A copy is named by its handle ([`loopcraft_audio::hosted::Plugin::handle`]).
pub trait PluginHost {
    /// Does what the plugins left for the interface's thread. Called every frame, and when woken
    /// while the window is hidden and nothing is drawn.
    fn idle(&mut self);
    /// Shows the editor of the copy `handle`, its window titled `title`.
    fn open_editor(&mut self, handle: u64, title: &str) -> Result<(), String>;
    fn editor_open(&self, handle: u64) -> bool;
    /// What stopped the copy `handle`, when its code crashed.
    fn stopped(&self, handle: u64) -> Option<String>;
}

/// A plugin whose editor window is open, named so that the window stays on it: a channel's
/// instrument by the channel's id, an effect by its mixer track and slot, which
/// `plugin::show_windows` follows as the project changes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PluginTarget {
    Channel(u32),
    Effect(usize, usize),
}

/// What the tempo well keeps at its right end for the marks that it turns, and on each side of its lettering.
const TEMPO_ARROWS: f32 = 10.0;
const TEMPO_PAD: f32 = 5.0;

/// The tempo's lettering: whole beats a minute large, then the thousandths small.
fn tempo_lettering(ctx: &egui::Context, tempo: f32) -> (std::sync::Arc<egui::Galley>, std::sync::Arc<egui::Galley>) {
    let thousandths = ((tempo.fract() * 1000.0).round() as u32).min(999);
    let lay = |text: String, size: f32| ctx.fonts_mut(|fonts| fonts.layout_no_wrap(text, t::display(size), t::ACCENT()));
    (lay(format!("{}", tempo.trunc().max(0.0) as u32), 19.0), lay(format!(".{thousandths:03}"), 13.0))
}

/// The tempo well's width: the widest tempo there is (999.999), the marks and room on each side,
/// as the lettering measures.
fn tempo_width(ctx: &egui::Context) -> f32 {
    let (whole, fraction) = tempo_lettering(ctx, 999.999);
    (whole.size().x + fraction.size().x + TEMPO_ARROWS + 2.0 * TEMPO_PAD).ceil()
}

/// Where the tempo's two parts go in its `well`: right-aligned before the marks, the small one
/// standing on the large one's foot.
fn tempo_places(well: Rect, whole: egui::Vec2, fraction: egui::Vec2) -> (Rect, Rect) {
    let right = well.right() - TEMPO_ARROWS - TEMPO_PAD / 2.0;
    let large = Rect::from_min_size(pos2(right - fraction.x - whole.x, well.center().y - whole.y / 2.0), whole);
    (large, Rect::from_min_size(pos2(right - fraction.x, large.bottom() - fraction.y - 2.0), fraction))
}

/// The main menu: each with its title, the first part of its commands' menu paths, and its id.
const MENUS: [(&str, &str); 8] = [
    ("File", "menu.file"),
    ("Edit", "menu.edit"),
    ("Add", "menu.add"),
    ("Patterns", "menu.patterns"),
    ("View", "menu.view"),
    ("Options", "menu.options"),
    ("Tools", "menu.tools"),
    ("Help", "menu.help"),
];

/// The frame round a floating window's panel: its sides, the strip over its title bar that the
/// window is dragged by too, and its foot.
const FRAME: egui::Margin = egui::Margin { left: 7, right: 7, top: 5, bottom: 7 };
/// How far outside a floating window its edges answer to the pointer.
const GRIP: f32 = 4.0;

/// The four workspace windows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Panel {
    Playlist,
    PianoRoll,
    Rack,
    Mixer,
}

impl Panel {
    const ALL: [Panel; 4] = [Panel::Playlist, Panel::PianoRoll, Panel::Rack, Panel::Mixer];

    fn title(self) -> &'static str {
        match self {
            Panel::Playlist => "Playlist",
            Panel::PianoRoll => "Piano roll",
            Panel::Rack => "Channel rack",
            Panel::Mixer => "Mixer",
        }
    }

    fn id(self) -> &'static str {
        match self {
            Panel::Playlist => "playlist",
            Panel::PianoRoll => "pianoRoll",
            Panel::Rack => "channelRack",
            Panel::Mixer => "mixer",
        }
    }

    /// Its title bar's height.
    pub(crate) fn header_h(self) -> f32 {
        if self == Panel::Rack { 30.0 } else { 23.0 }
    }

    /// The window key and command that shows and hides it.
    fn of_command(id: &str) -> Option<Panel> {
        Panel::ALL.into_iter().find(|p| p.command() == id)
    }

    fn command(self) -> &'static str {
        match self {
            Panel::Playlist => "view.playlist",
            Panel::PianoRoll => "view.pianoRoll",
            Panel::Rack => "view.channelRack",
            Panel::Mixer => "view.mixer",
        }
    }

    /// The layer of its window in the windows layout.
    fn layer(self) -> egui::LayerId {
        egui::LayerId::new(egui::Order::Middle, egui::Id::unique(("window", self.id())))
    }

    /// Where it floats until it is moved, from the workspace's top left corner (that of a
    /// 1920 by 1080 app window: the window is kept in the workspace as it is shown).
    fn home(self) -> Rect {
        match self {
            Panel::Playlist => Rect::from_min_size(pos2(484.0, 18.0), vec2(1126.0, 378.0)),
            Panel::Mixer => Rect::from_min_size(pos2(22.0, 482.0), vec2(1552.0, 435.0)),
            Panel::PianoRoll => Rect::from_min_size(pos2(271.0, 57.0), vec2(1000.0, 640.0)),
            Panel::Rack => Rect::from_min_size(pos2(108.0, 112.0), self.fit(vec2(580.0, 290.0))),
        }
    }

    /// The size its floating window takes when asked for `size`: no smaller than it can be used
    /// at, and for the channel rack whole steps across and whole rows down.
    fn fit(self, size: egui::Vec2) -> egui::Vec2 {
        let chrome = vec2(f32::from(FRAME.left + FRAME.right), f32::from(FRAME.top + FRAME.bottom) + self.header_h());
        match self {
            Panel::Playlist => size.max(vec2(520.0, 220.0)),
            Panel::Mixer => size.max(vec2(560.0, 400.0)),
            Panel::PianoRoll => size.max(vec2(540.0, 320.0)),
            Panel::Rack => rack::fit(size, chrome),
        }
    }
}

/// Where the workspace windows sit. Docked panels are laid out from the app window's size every
/// frame; floating ones are free windows.
pub(crate) struct Dock {
    /// Width of the rack-and-mixer column on the right.
    pub side_width: f32,
    /// Which of playlist / piano roll shows when both are docked.
    pub top_tab: Panel,
    was_open: [bool; 4],
    /// The browser's width, its splitter included.
    pub browser_w: f32,
    /// The workspace windows that are open, back to front (the windows layout), and the one a
    /// window key asked to bring forward this frame.
    order: Vec<Panel>,
    raise: Option<Panel>,
    /// The title bar of the panel being drawn: where its tools may go (left of the window keys),
    /// and the least its title needs, which its tools leave free.
    pub bar: Rect,
    pub title_min: f32,
    /// What its tools left of the bar for the title: from the end of those on the left to the
    /// start of those on the right.
    pub title: Rect,
}

impl Dock {
    /// Brings `panel` to the front of the open windows.
    fn bring_forward(&mut self, panel: Panel) {
        self.order.retain(|p| *p != panel);
        self.order.push(panel);
    }

    /// The tools of a title bar laid out from both ends: the room left for the title is noted.
    pub fn tools_end(&mut self, left: f32, right: f32) {
        self.title = Rect::from_x_y_ranges(left..=right.max(left), self.bar.y_range());
    }
}

/// The toolbar's layout cursor: slots flow left to right, in groups with a rule between them.
struct Row {
    x: f32,
    top: f32,
    height: f32,
    /// Where the row ends: a group that would run past it is left out whole.
    right: f32,
    /// The open group: its reserved background shape, where it started, and where its width is kept.
    open: Option<(egui::layers::ShapeIdx, f32, egui::Id)>,
    /// Groups that have given way to a window too narrow for the whole row.
    away: Vec<&'static str>,
}

impl Row {
    fn new(x: f32, top: f32, height: f32, right: f32, away: Vec<&'static str>) -> Row {
        Row { x, top, height, right, open: None, away }
    }

    fn slot(&mut self, w: f32, gap: f32) -> Rect {
        self.x += gap;
        let r = Rect::from_min_size(pos2(self.x, self.top), vec2(w, self.height));
        self.x += w + 3.0;
        r
    }

    /// A toolbar key's place: 30 by 33, centred on the row, 33 from the next.
    fn key(&mut self) -> Rect {
        self.slot(30.0, 0.0).shrink2(vec2(0.0, (self.height - 33.0).max(0.0) / 2.0))
    }

    fn close(&mut self, p: &egui::Painter) {
        if let Some((idx, start, width)) = self.open.take() {
            let edge = Rect::from_min_size(pos2(self.x + 1.0, self.top + 2.0), vec2(2.0, self.height - 4.0));
            p.set(idx, egui::Shape::rect_filled(edge, 0.0, t::TOOLBAR_LINE()));
            p.ctx().data_mut(|d| d.insert_temp(width, self.x - start));
            self.x += 2.0;
        }
    }

    /// Of the groups of a row (each with about the width it takes), those that give way, in
    /// `order`, until the rest fit in `room`. A `group.part` is a part of a group that gives way
    /// before the rest of it does, and takes no rule of its own.
    fn away(groups: &[(&'static str, f32)], order: &[&'static str], room: f32) -> Vec<&'static str> {
        let width = |id: &str| {
            let (group, part) = id.split_once('.').map_or((id, false), |(group, _)| (group, true));
            groups.iter().filter(|g| g.0 == id && prefs::toolbar_shown(group)).map(|g| g.1 + if part { 0.0 } else { 9.0 }).sum::<f32>()
        };
        let mut over = groups.iter().map(|g| width(g.0)).sum::<f32>() - room;
        order
            .iter()
            .take_while(|id| {
                let cut = over > 0.0;
                over -= width(id);
                cut
            })
            .copied()
            .collect()
    }

    /// Ends the open group and starts the next, `id` in `views::TOOLBARS`. False when the user has
    /// that group hidden (View ▸ Toolbars), or when the window is too narrow for it (at a large
    /// interface scale, say): nothing of it is laid out, rather than half of it cut off. How wide
    /// a group is is known from the frame before.
    fn group(&mut self, p: &egui::Painter, id: &'static str) -> bool {
        self.close(p);
        let width = egui::Id::unique(("toolbar.width", id));
        let fits = self.x + 7.0 + p.ctx().data(|d| d.get_temp::<f32>(width)).unwrap_or(0.0) <= self.right;
        let shown = fits && prefs::toolbar_shown(id) && !self.away.contains(&id);
        if shown {
            self.x += 7.0;
            self.open = Some((p.add(egui::Shape::Noop), self.x, width));
        }
        shown
    }
}

enum Confirm {
    /// Unsaved changes stand in the way of this command, which runs with these parameters.
    Unsaved(String, Value),
    Recover,
    /// The user has a preset of the name already: `preset.save` with these parameters replaces it.
    Replace(Value),
    /// Renders still run in the background, and this command (with these parameters) closes the
    /// project they came from.
    Jobs(String, Value),
}

/// The one-line text prompt (renaming).
struct Prompt {
    title: String,
    text: String,
    command: &'static str,
    params: Value,
    focused: bool,
}

#[derive(Default)]
pub(crate) struct Transport {
    pub playing: bool,
    pub tick: f64,
}

/// What is dragged out of the browser (`browser.rs` says what a drop of each does where).
pub(crate) enum DragPayload {
    /// A file on disk: its path and kind.
    File(String, String),
    Plugin(PluginKind),
    Pattern(usize),
    /// An automation clip of the project, by its index.
    Automation(usize),
}

/// A drag out of the browser: what it carries, the lettering that follows the pointer, and the
/// command letting go would run, which the panel under the pointer offers every frame.
pub(crate) struct Drag {
    pub payload: DragPayload,
    label: String,
    drop: Option<(&'static str, Value)>,
    /// Whether a panel under the pointer answered this frame, taking the drop or turning it down:
    /// either way what it covers (a mixer strip behind it) is not offered the drop.
    claimed: bool,
    /// The layer the mixer was drawn on this frame: its strips take a drop only where it is in front.
    mixer: Option<egui::LayerId>,
}

/// What a keyboard shortcut runs: a command, by id, or one of the user's scripts, by name.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Bound {
    Command(&'static str),
    Script(String),
}

pub struct LoopcraftApp {
    #[cfg(not(target_arch = "wasm32"))]
    updates: updates::Updates,
    pub session: Session,
    pub(crate) drag: Option<Drag>,
    control: Option<Receiver<ControlRequest>>,
    synthetic: Vec<egui::Event>,
    synthetic_modifiers: Option<egui::Modifiers>,
    release_modifiers: bool,
    /// Input that came after a pointer-button release in its batch: the next frames' (`pace_input`).
    waiting_input: Vec<egui::Event>,
    /// This frame's input began with some that waited.
    late_input: bool,
    /// Pending `ui.screenshot` requests: path, where to answer, and the frame capture each waits for.
    shots: Vec<(String, Sender<Value>, Capture)>,
    /// Pending `ui.widgets` requests, answered after the frame that notes the controls' values.
    widget_asks: Vec<ControlRequest>,
    /// Automation ids and rects of the controls painted this frame / last frame.
    widgets: Vec<(String, Rect)>,
    last_widgets: Vec<(String, Rect)>,
    /// The ids of the frame before last: the next ones are written into them, not allocated.
    spare_ids: Vec<String>,
    /// Which of `widgets` / `last_widgets` (by place) a scroll area has scrolled out of sight.
    clipped: Vec<usize>,
    last_clipped: Vec<usize>,
    /// How far right of its left edge the piano roll's grid was first in sight last frame: on
    /// screen, not scrolled away and not under another window. `None` with none of it in sight.
    piano_visible_offset: Option<f32>,
    /// Painted frames of workspace panels and plugin editors, keyed by their window layer.
    window_bounds: Vec<(egui::Id, Rect)>,
    /// A copy or cut this frame took something ([`Self::clipboard_keys`]).
    copied: bool,
    /// What was held as the last frame ended ([`Self::clipboard_input`]).
    clipboard_held: egui::Modifiers,
    /// Which of them (by place) are painted controls that show nothing in the hint bar.
    unhinted: Vec<usize>,
    last_unhinted: Vec<usize>,
    /// The `ui.click` that waits for its control to be scrolled into sight.
    reveal: Option<control::Reveal>,
    picker: Option<FilePicker>,
    /// The host window has no system frame: draw the window buttons and handle drag and resize.
    chrome: bool,
    styled: bool,
    fonts_ready: bool,
    /// Hint-bar text set by the hovered control; shown one frame later.
    pub(crate) hint: String,
    hint_shown: String,
    /// Last command error, shown in the hint bar until the next hint.
    pub(crate) status: String,
    /// Something to tell that is no error (what a controller is waited for, what was last
    /// tweaked): shown in the hint bar as plain lettering, until the next command.
    pub(crate) notice: String,
    pub(crate) transport: Transport,
    /// Smoothed mixer meters.
    pub(crate) meters: Vec<[f32; 2]>,
    pub(crate) mixer: mixer::State,
    /// Bumped at the start of every drag: the undo-merge key of continuous edits.
    pub(crate) gesture: u64,
    pub(crate) plugin_windows: Vec<PluginTarget>,
    /// The plugin window to bring to the front when it is next shown: the one last opened.
    pub(crate) plugin_raise: Option<PluginTarget>,
    /// The project the open plugin windows were last checked against.
    pub(crate) plugins_held: Held,
    pub(crate) piano: piano::View,
    pub(crate) playlist: playlist::View,
    /// The automation point the playlist's point menu is for, and the one its last click added.
    pub(crate) curves: autocurve::Picked,
    pub(crate) dock: Dock,
    pub(crate) browser_tab: usize,
    /// This frame's clock reading, in seconds.
    now: f64,
    /// Browser folders the user has closed.
    pub(crate) browser_closed: Vec<&'static str>,
    /// Listings of the browser folders that are open.
    pub(crate) browser_listing: browser::Listing,
    prompt: Option<Prompt>,
    confirm: Option<Confirm>,
    /// The user already answered the unsaved-changes question for the next command.
    confirmed: bool,
    recovery: bool,
    last_autosave: f64,
    /// File ▸ Exit was chosen: close the window on the next frame.
    quit: bool,
    /// Record is armed (as the session had it when the frame began): notes played on the typing
    /// keyboard and on MIDI inputs are written into the playing pattern.
    recording: bool,
    /// The lead-in the transport was in when the frame began: playing, but counting in or waiting.
    lead: LeadIn,
    /// The note-recording pass as the last frame saw it: whether one ran (over the song or the
    /// pattern), and where the playhead was.
    pass: (Option<bool>, f64),
    recording_move: Option<loopcraft_audio::RecordingMove>,
    /// Notes rounded to the next lap. Their last playable grid position is used if the take stops first.
    next_lap: Vec<(HeldChannel, Value)>,
    /// Notes held on the typing keyboard and on MIDI inputs: the note, its channel, the tick it
    /// went down (`None` when it is not to be recorded, or Record as steps wrote it then) and how
    /// hard (see [`LoopcraftApp::strike`]).
    held: Vec<(u8, HeldChannel, Option<f64>, Option<f32>)>,
    /// The MIDI channels whose sustain pedal is down, and the keys let go while one is, still
    /// sounding on their channel.
    pedal: Vec<u8>,
    sustained: Vec<(u8, HeldChannel)>,
    /// The keys and on-screen note controls down on each channel, and the pitch each sounds.
    keyed: Vec<(HeldChannel, InputKeys)>,
    /// Keys held on the rack preview's MIDI channel (see [`rack::midi`]).
    previewed: Vec<rack::Previewed>,
    /// The channel a MIDI keyboard's pitch wheel bent, while it is off its middle, and the MIDI
    /// channel of that wheel.
    bent: Option<(usize, u8)>,
    /// The shortcuts as the preferences have them, most modifiers first, and the preferences
    /// revision they were read at.
    bound: (Option<u64>, Vec<(egui::KeyboardShortcut, Bound)>),
    recorder: Option<Box<dyn AudioRecorder>>,
    pub(crate) plugin_host: Option<Box<dyn PluginHost>>,
    /// Last frame's answer to "should the audio input be captured now?".
    capture_wanted: bool,
    /// The audio take being captured: the song position (in ticks) it started at.
    take: Option<f64>,
    /// The input beside the take: its level, monitoring, the round trip ([`recording`]).
    pub(crate) rec: recording::State,
    /// The take began while the song waited for input: its head is the wait.
    waited: bool,
    /// What the renderer last reported: transport, meters, scope and load, read once a frame.
    pub(crate) heard: Snapshot,
    /// The readings of the load well in the top bar ([`toolbar`]).
    pub(crate) load_meter: toolbar::LoadMeter,
    pub(crate) settings: settings::State,
    pub(crate) controllers: controllers::State,
    /// The render strip: what it has told of and what waits for the renders to end.
    pub(crate) jobs: jobs::State,
    /// Where the keyboard is among the painted controls (see [`focus`]).
    pub(crate) focus: focus::Focus,
}

impl LoopcraftApp {
    /// Show the last update's result once the native window begins drawing.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn show_update_outcome_on_start(&mut self) {
        self.updates.startup();
    }

    pub fn new(session: Session) -> Self {
        #[cfg(test)]
        rig::scratch_data();
        LoopcraftApp {
            #[cfg(not(target_arch = "wasm32"))]
            updates: Default::default(),
            session,
            drag: None,
            control: None,
            synthetic: Vec::new(),
            synthetic_modifiers: None,
            release_modifiers: false,
            waiting_input: Vec::new(),
            late_input: false,
            shots: Vec::new(),
            widget_asks: Vec::new(),
            widgets: Vec::new(),
            last_widgets: Vec::new(),
            spare_ids: Vec::new(),
            clipped: Vec::new(),
            last_clipped: Vec::new(),
            piano_visible_offset: None,
            window_bounds: Vec::new(),
            copied: false,
            clipboard_held: egui::Modifiers::NONE,
            unhinted: Vec::new(),
            last_unhinted: Vec::new(),
            reveal: None,
            picker: None,
            chrome: false,
            styled: false,
            fonts_ready: false,
            hint: String::new(),
            hint_shown: String::new(),
            status: String::new(),
            notice: String::new(),
            transport: Transport::default(),
            meters: Vec::new(),
            mixer: mixer::State::default(),
            gesture: 0,
            plugin_windows: Vec::new(),
            plugin_raise: None,
            plugins_held: Held::default(),
            piano: piano::View::default(),
            playlist: playlist::View::default(),
            curves: autocurve::Picked::default(),
            dock: Dock {
                side_width: rack::WIDTH + 12.0,
                top_tab: Panel::Playlist,
                was_open: [false; 4],
                browser_w: t::BROWSER_W,
                order: Vec::new(),
                raise: None,
                bar: Rect::NOTHING,
                title_min: 0.0,
                title: Rect::NOTHING,
            },
            browser_tab: 0,
            now: 0.0,
            browser_closed: Vec::new(),
            browser_listing: browser::Listing::default(),
            prompt: None,
            confirm: None,
            confirmed: false,
            recovery: false,
            last_autosave: 0.0,
            quit: false,
            recording: false,
            lead: LeadIn::None,
            pass: (None, 0.0),
            recording_move: None,
            next_lap: Vec::new(),
            held: Vec::new(),
            pedal: Vec::new(),
            sustained: Vec::new(),
            keyed: Vec::new(),
            previewed: Vec::new(),
            bent: None,
            bound: (None, Vec::new()),
            recorder: None,
            plugin_host: None,
            capture_wanted: false,
            take: None,
            rec: recording::State::default(),
            waited: false,
            heard: Snapshot::default(),
            load_meter: toolbar::LoadMeter::default(),
            settings: settings::State::new(),
            controllers: controllers::State::default(),
            jobs: jobs::State::default(),
            focus: focus::Focus::default(),
        }
    }

    pub fn with_control(mut self, rx: Receiver<ControlRequest>) -> Self {
        self.control = Some(rx);
        self
    }

    /// For hosts that open the window without decorations: LoopCraft draws its own title bar.
    pub fn with_custom_chrome(mut self) -> Self {
        self.chrome = true;
        self
    }

    /// Offers to recover work left behind by a session that did not end cleanly, and keeps a
    /// recovery copy of this one. For hosts with a real user (not the snapshot harness).
    pub fn with_recovery(mut self) -> Self {
        self.recovery = true;
        if loopcraft_engine::autosave::recovery().is_some() {
            self.confirm = Some(Confirm::Recover);
        }
        self
    }

    pub fn with_file_picker(mut self, picker: FilePicker) -> Self {
        self.picker = Some(picker);
        self
    }

    /// For hosts that load installed plugins: their editors show from the plugins' windows.
    pub fn with_plugin_host(mut self, host: Box<dyn PluginHost>) -> Self {
        self.plugin_host = Some(host);
        self
    }

    /// For hosts with an audio input: Options ▸ Record audio input captures it into the playlist.
    pub fn with_audio_recorder(mut self, recorder: Box<dyn AudioRecorder>) -> Self {
        self.recorder = Some(recorder);
        self
    }

    /// For hosts with a real user and audio devices: the saved preferences apply from the start
    /// (theme and options here, the audio settings through `host`) and are kept on exit.
    pub fn with_audio_settings(mut self, host: Box<dyn AudioSettingsHost>) -> Self {
        self.session.apply_prefs(&loopcraft_engine::prefs::stored());
        self.settings.attach(host);
        self
    }

    /// For hosts that can read the system's accessibility settings: interface scale, high contrast
    /// and reduce motion follow them, from the first frame and whenever they change, unless the
    /// user set them in Settings.
    pub fn with_system_settings(mut self, host: Box<dyn SystemSettingsHost>) -> Self {
        self.settings.attach_system(host);
        self
    }

    /// For hosts with MIDI input ports: the ones switched on in the settings play the selected
    /// channel, as the typing keyboard does.
    pub fn with_midi_input(mut self, host: Box<dyn midi::MidiInputHost>) -> Self {
        self.settings.attach_midi(host);
        self
    }

    /// For hosts with MIDI output ports: the one chosen in the settings is sent the notes that
    /// play and the clock (Options ▸ Enable MIDI output, Enable MIDI master sync).
    pub fn with_midi_output(mut self, host: Box<dyn midi::MidiOutputHost>) -> Self {
        self.settings.attach_midi_output(host);
        self
    }

    /// Installs the app's fonts and active theme on `ctx` before the first pass so the first
    /// rendered frame draws the workspace immediately instead of presenting a blank frame.
    pub fn with_context(mut self, ctx: &egui::Context) -> Self {
        theme::install_fonts(ctx);
        theme::set(self.session.view.theme);
        theme::install(ctx);
        // The interface scale is LoopCraft's (Settings, or the system's): egui's own zoom keys
        // would change it behind the setting's back.
        ctx.options_mut(|options| options.zoom_with_keyboard = false);
        // Interface scale, high contrast and reduce motion as known now, before the first pass.
        settings::follow(&mut self, ctx, true);
        self.styled = true;
        self.fonts_ready = true;
        self
    }

    /// Ends the take and keeps what it captured in the playlist: the channels the input
    /// settings pick, moved earlier by the round trip ([`recording`]).
    fn end_take(&mut self) {
        let (Some(pos), Some(recorder)) = (self.take.take(), self.recorder.as_mut()) else { return };
        let (waited, stopped, saved) = (std::mem::take(&mut self.waited), recorder.stop(), loopcraft_engine::prefs::stored());
        let kept = stopped.and_then(|mut file| {
            let committed = file.read().and_then(|audio| {
                let audio = recording::chosen(audio, saved.input_channel as usize, saved.input_stereo, saved.mono_files);
                let (start, take) = self.take_plan(pos, audio.sample_rate, waited);
                self.session.commit_take(if waited { heard(audio) } else { audio }, start, &take)
            });
            match committed {
                Ok(_) => Ok(file.trouble().map(str::to_string)),
                // Kept it could not be for want of disk: what was recorded stays where it is.
                Err(loopcraft_engine::Error::Io(e)) if file.frames() > 0 => Err(format!("{e}. The take is kept as it was recorded, in {}", file.keep())),
                Err(e) => Err(e.to_string()),
            }
        });
        match kept {
            Ok(Some(trouble)) => self.status = format!("Audio recording: {trouble}"),
            Ok(None) if self.rec.clipped => self.status = "The input clipped during this take: turn it down and record the take again".into(),
            Ok(None) => self.status.clear(),
            Err(e) => self.status = format!("Audio recording: {e}"),
        }
    }

    /// The song moves: it plays, and is past any count-in or wait for input.
    fn rolling(&self) -> bool {
        self.transport.playing && self.lead == LeadIn::None
    }

    /// Audio recording: with Record armed and Options ▸ Record audio input on, capture runs for
    /// as long as the song plays, and the take lands where the song was when capture began,
    /// moved earlier by the round trip (the engine's `recording` module says what that leaves).
    /// A count-in is not captured; a wait for input is, as the input may be what ends it.
    fn record_audio(&mut self) {
        if self.session.record_audio && self.recorder.is_none() {
            self.exec("options.recordAudio", json!({"on": false}));
            self.status = "Recording audio needs an audio input: it is not available in this version of LoopCraft".into();
        }
        // A cancelled recording lets its take go, and its file with it.
        if std::mem::take(&mut self.session.live.cancelled)
            && let (Some(_), Some(recorder)) = (self.take.take(), self.recorder.as_mut())
        {
            let _ = recorder.stop();
        }
        self.follow_input();
        let waiting = self.lead == LeadIn::Input;
        if waiting && self.take.is_some() && self.rec.level > INPUT_THRESHOLD {
            self.session.with_renderer(|r| r.go());
        }
        let want = self.recording && self.session.record_audio && self.transport.playing && self.lead != LeadIn::Count;
        if want == std::mem::replace(&mut self.capture_wanted, want) {
            return;
        }
        if !want {
            self.end_take();
        } else if !self.session.song_mode {
            self.status = "Audio is recorded into the playlist: switch to song mode (L)".into();
        } else if self.recorder.is_some() {
            match self.start_capture() {
                // Read once the device is open: opening it takes a moment, and the song plays on.
                Ok(()) => {
                    // With no loop region or marker, a looping song goes round the whole song (to
                    // its End marker while Record is armed): with Loop record on, each pass is a take,
                    // as round a loop; with it off, the recording is kept whole.
                    let stack = self.session.record.loop_record;
                    let (mut pos, song) = self.session.with_renderer(|r| (r.pos_ticks(), r.song_recording_boundary().filter(|_| stack && r.looping)));
                    let explicit = self.session.looped(pos);
                    let lap = explicit.or(song.map(|(from, to)| (from.unwrap_or(0), to)));
                    // At or past the End marker the song wraps before it plays: the take starts there.
                    if let (None, Some((from, to))) = (explicit, lap)
                        && pos >= f64::from(to)
                    {
                        pos = f64::from(from);
                    }
                    (self.take, self.waited) = (Some(pos), waiting);
                    (self.rec.started, self.rec.lap, self.rec.whole, self.rec.clipped) = (self.now, lap, explicit.is_none(), false);
                }
                Err(e) => self.status = format!("Audio recording did not start: {e}. Choose an input under Options > Audio settings"),
            }
        }
    }

    /// What of `events` (after the input still waiting) a frame takes: up to and including the
    /// first pointer-button release. The rest waits for the next frames, so that a batch of input
    /// with several clicks and drags in it (a slow frame's) is seen one by one, in order, as egui
    /// tells one click or drag a frame.
    pub fn pace_input(&mut self, events: Vec<egui::Event>) -> Vec<egui::Event> {
        self.late_input = self.input_waits();
        let mut taken = std::mem::take(&mut self.waiting_input);
        taken.extend(events);
        if let Some(release) = taken.iter().position(|e| matches!(e, egui::Event::PointerButton { pressed: false, .. })) {
            self.waiting_input = taken.split_off(release + 1);
        }
        taken
    }

    /// Whether input waits for a frame to take it.
    pub fn input_waits(&self) -> bool {
        !self.waiting_input.is_empty()
    }

    /// Whether this frame takes part of a batch of input that is spread over frames: the view it
    /// was given on holds still (the playhead turns no page) until the last of it is taken.
    pub(crate) fn input_batched(&self) -> bool {
        self.late_input || self.input_waits()
    }

    /// Synthetic input queued by the control channel (the headless harness feeds it itself).
    /// Before egui sees a batch of input: the window system's copy, cut and paste stand for
    /// their keys ([`clipboard_keys`]). Not while a text field has the keyboard (it takes them) or
    /// a shortcut is being set in the settings (it waits for keys of its own and turns these away).
    ///
    /// Each gesture goes to the editor the pointer was over when it came: a frame has the pointer
    /// in one place, and the editors judge hover by the frame before; and an editor takes a key
    /// once a frame. So a batch goes in up to its first gesture (from the browser's own press of
    /// its key, when it sent one) if pointer input or Tab (which may move the keyboard into a
    /// field) comes before it, else up to the pointer input, Tab or gesture after it; the rest
    /// waits for the next frame, where it is looked at afresh (a text field the keyboard came to
    /// then takes the copy, cut and paste as they came). `events` is a frame's paced input
    /// ([`Self::pace_input`]), so all pointer input before a gesture is in it or already taken; the
    /// rest goes back to the front of the input that waits.
    pub fn clipboard_input(&mut self, ctx: &egui::Context, events: &mut Vec<egui::Event>) {
        use egui::Event;
        if ctx.text_edit_focused() || self.settings.capture.is_some() {
            return;
        }
        let Some((start, at)) = gesture(events, 0) else { return };
        let moves = |e: &Event| control::is_pointer(e) || matches!(e, Event::PointerGone | Event::Key { key: egui::Key::Tab, pressed: true, .. });
        let split = if events[..start].iter().any(moves) {
            Some(start)
        } else {
            let moved = events[at + 1..].iter().position(moves).map(|n| at + 1 + n);
            let next = gesture(events, at + 1).map(|(start, _)| start);
            moved.into_iter().chain(next).min()
        };
        if let Some(split) = split {
            let rest = events.split_off(split);
            self.waiting_input.splice(0..0, rest);
            ctx.request_repaint();
        }
        let keys = clipboard_keys(events, self.clipboard_held);
        events.extend(keys);
    }

    /// At the end of a frame: a copy or cut of ours leaves [`CLIPBOARD_TEXT`] on the system
    /// clipboard, and what is held is kept for the batch that waits ([`Self::clipboard_input`]).
    pub(crate) fn clipboard_after_frame(&mut self, ctx: &egui::Context) {
        if std::mem::take(&mut self.copied) {
            ctx.copy_text(CLIPBOARD_TEXT.into());
        }
        self.clipboard_held = ctx.input(|i| i.modifiers);
        if self.input_waits() {
            ctx.request_repaint();
        }
    }

    pub fn take_synthetic_input(&mut self) -> Vec<egui::Event> {
        let mut n = self.synthetic.iter().position(control::is_pointer).map_or(self.synthetic.len(), |i| i + 1);
        // A press straight after a release (no move between them) is the second click of a
        // double-click. egui times clicks by the frames they arrive in, so the second one comes
        // whole in the frame after the first's release: the two are one frame apart (a third of
        // a second is the most egui allows), where an event a frame would make it two.
        let button = |at: usize, down: bool| matches!(self.synthetic.get(at), Some(egui::Event::PointerButton { pressed, .. }) if *pressed == down);
        if self.release_modifiers && n > 0 && button(n - 1, true) && button(n, false) {
            n += 1;
        }
        let events: Vec<egui::Event> = self.synthetic.drain(..n).collect();
        // Modifier keys are part of the frame's input state, not of single events: hold the ones a
        // synthetic press carried until its release has been seen.
        let before = self.synthetic_modifiers;
        if std::mem::take(&mut self.release_modifiers) {
            self.synthetic_modifiers = None;
        }
        for e in &events {
            match e {
                egui::Event::PointerButton { pressed: true, modifiers, .. } => self.synthetic_modifiers = Some(*modifiers),
                egui::Event::PointerButton { pressed: false, .. } => self.release_modifiers = true,
                egui::Event::Key { modifiers, .. } | egui::Event::MouseWheel { modifiers, .. } => {
                    self.synthetic_modifiers = Some(*modifiers);
                    self.release_modifiers = true;
                }
                _ => {}
            }
        }
        // egui learns modifier state from its own event, which has to come before the press.
        if self.synthetic_modifiers != before || self.synthetic_modifiers.is_some() {
            let mut out = vec![egui::Event::ModifiersChanged(self.synthetic_modifiers.unwrap_or_default())];
            out.extend(events);
            return out;
        }
        events
    }

    /// Whether `key` is for the tool window `id`: it was pressed, the window is the one in front,
    /// and nothing with a better claim to the key is up (a field being typed in, an open menu, a
    /// prompt, a question, a picker, a drag out of the browser). The key is used up, so one press
    /// reaches one window. The four workspace windows are editors, not dialogs: floating or
    /// docked, they do not ask.
    fn keyed(&self, ctx: &egui::Context, id: egui::Id, key: egui::Key) -> bool {
        // Asked by every open window every frame: the key itself comes first.
        if !ctx.input(|i| i.key_pressed(key)) || self.prompt.is_some() || self.confirm.is_some() || self.drag.is_some() {
            return false;
        }
        if self.session.view.tools.picker.is_some() || ctx.egui_wants_keyboard_input() || egui::Popup::is_any_open(ctx) {
            return false;
        }
        // egui keeps its layers back to front, the closed ones too.
        let front =
            ctx.memory(|m| m.layer_ids().filter(|layer| layer.order == egui::Order::Middle && m.areas().is_visible(layer)).last().map(|layer| layer.id));
        front == Some(id) && ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, key))
    }

    /// Escape closes the window in front: every window asks this of itself once it is shown.
    pub(crate) fn escaped(&self, ctx: &egui::Context, id: egui::Id) -> bool {
        self.keyed(ctx, id, egui::Key::Escape)
    }

    /// Enter is the primary button of the window in front, for the windows that have one.
    pub(crate) fn entered(&self, ctx: &egui::Context, id: egui::Id) -> bool {
        self.keyed(ctx, id, egui::Key::Enter)
    }

    pub(crate) fn register(&mut self, id: &str, rect: Rect) {
        let mut kept = self.spare_ids.pop().unwrap_or_default();
        kept.clear();
        kept.push_str(id);
        self.widgets.push((kept, rect));
    }

    /// Registers a control laid out by `ui`, which may have it scrolled out of sight: a click by
    /// id on such a one scrolls it into sight first (see [`control::Reveal`]). Only a scroll area
    /// can bring a control back: one that an editor's own view has cut off is as it always was.
    pub(crate) fn register_in(&mut self, ui: &egui::Ui, id: &str, rect: Rect) {
        self.register(id, rect);
        let shown = ui.clip_rect().contains(rect.center()) || !ui.stack().iter().any(|above| above.kind() == Some(egui::UiKind::ScrollArea));
        if !shown {
            self.clipped.push(self.widgets.len().saturating_sub(1));
        }
        if let Some(reveal) = self.reveal.as_mut().filter(|reveal| reveal.id == id) {
            // In sight and at rest (scrolling eases in): the click can go there.
            reveal.ready = shown && reveal.seen == Some(rect);
            reveal.seen = Some(rect);
            if !shown {
                ui.scroll_to_rect(rect, Some(egui::Align::Center));
            }
        }
    }

    /// Runs a command; an error lands in the hint bar instead of interrupting the user.
    pub(crate) fn exec(&mut self, id: &str, params: Value) -> Option<Value> {
        self.notice.clear();
        // A MIDI import dialog opened on a file, the same one or another, starts afresh: what the
        // dialog it replaces asked for and has not run is dropped.
        if id == "view.midiImport" && params.get("path").is_some() {
            midiimport::drop_asked(self, None);
        }
        match self.session.execute(id, &params) {
            Ok(v) => {
                // A copy or cut that took something leaves text on the system clipboard, for the
                // paste that follows to reach us ([`Self::clipboard_keys`]).
                let cuts = matches!(params["op"].as_str(), Some("copy" | "cut"));
                let copies = matches!(id, "edit.copy" | "edit.cut" | "playlist.copyClips" | "playlist.cutClips" | "playlist.copyTime" | "playlist.cutTime")
                    || (id == "audio.op" && cuts);
                if copies && v["copied"].as_u64() != Some(0) {
                    self.copied = true;
                }
                // What the command did but warns about (a file it could not read or play, a setting
                // it could not save) is shown as an error would be: the command still did what it could.
                let warned: Vec<&str> =
                    v["warning"].as_str().into_iter().chain(v["warnings"].as_array().into_iter().flatten().filter_map(Value::as_str)).collect();
                self.status = warned.join("; ");
                // A plugin added by hand opens its editor. (A command from outside does not come
                // this way, and a channel made for a file is not asked to show its knobs.)
                let added = match id {
                    "channel.add" if params.get("sample").is_none() => v["id"].as_u64().map(|id| PluginTarget::Channel(id as u32)),
                    "mixer.addEffect" => {
                        let insert = params["insert"].as_u64().map_or(self.session.insert, |insert| insert as usize);
                        v["slot"].as_u64().map(|slot| PluginTarget::Effect(insert, slot as usize))
                    }
                    "plugin.addInstalled" => match (v["id"].as_u64(), v["insert"].as_u64(), v["slot"].as_u64()) {
                        (Some(id), ..) => Some(PluginTarget::Channel(id as u32)),
                        (None, Some(insert), Some(slot)) => Some(PluginTarget::Effect(insert as usize, slot as usize)),
                        _ => None,
                    },
                    _ => None,
                };
                if let Some(target) = added {
                    self.open_plugin(target);
                }
                // What a MIDI import left out of the file is said, however it was started (the
                // dialog, a drop, a one-part file the dialog imports at once, or after the question
                // about unsaved work).
                if matches!(id, "file.importMidi" | "view.midiImport")
                    && let Some(report) = midiimport::report(&v)
                {
                    self.notice = report;
                }
                Some(v)
            }
            Err(e) => {
                self.status = e.to_string();
                None
            }
        }
    }

    /// The snap grid in ticks: `auto` is the calling editor's own grid.
    pub(crate) fn snap_grid(&self, auto: u32, bar: u32) -> u32 {
        self.session.view.snap.cell(auto, self.session.project.beat_ticks(), bar)
    }

    /// Undo-merge key for the drag in progress.
    pub(crate) fn drag_key(&self, what: &str) -> String {
        format!("{what}#{}", self.gesture)
    }

    /// Menu-style invocation: commands that need a path ask the host's file dialog first.
    pub fn invoke(&mut self, id: &str) {
        self.invoke_with(id, json!({}));
    }

    /// [`Self::invoke`] with parameters (an object) that are known already: a path among them is
    /// not asked for.
    pub(crate) fn invoke_with(&mut self, id: &str, mut params: Value) {
        // Anything that throws the open project away asks first when there is unsaved work.
        // (Every demo song and starter template has a command of its own under these two ids.)
        let discards = matches!(id, "file.new" | "file.open" | "file.openZip" | "file.revert" | "file.exit" | "file.recent" | "file.restoreBackup")
            || id.starts_with("file.newFromTemplate")
            || id.starts_with("file.openDemo")
            || (id == "file.importMidi" && params["mode"] == "newProject");
        // So does anything that would leave a render in the background behind.
        if discards && self.session.jobs.busy() {
            self.confirm = Some(Confirm::Jobs(id.to_string(), params));
            return;
        }
        if discards {
            // A take in progress belongs to the project that is about to go.
            self.end_take();
        }
        if discards && self.session.dirty && !std::mem::take(&mut self.confirmed) {
            self.confirm = Some(Confirm::Unsaved(id.to_string(), params));
            return;
        }
        // In the windows layout a window key shows a hidden window, brings a covered one to the
        // front, and hides the one in front.
        if let Some(panel) = Panel::of_command(id).filter(|_| self.session.view.layout == Layout::Windows) {
            let covered = *self.panel_open(panel) && self.dock.order.last() != Some(&panel);
            if covered || self.win_frame(panel).minimised && *self.panel_open(panel) {
                (self.dock.raise, self.win_frame(panel).minimised) = (Some(panel), false);
                self.dock.bring_forward(panel);
                return;
            }
        }
        // Renaming asks for the name first.
        if id == "view.tempoTapper" {
            // The tap is timed here, where the clock is.
            self.exec(id, json!({"seconds": self.now}));
            return;
        }
        if id == "options.project" {
            let title = self.session.project.title.clone();
            self.ask("Project title", &title, "options.project", json!({}));
            return;
        }
        if id == "pattern.timeSignature" {
            let project = &self.session.project;
            let signature = format!("{}/{}", project.beats_per_bar, project.beat_unit);
            self.ask("Time signature", &signature, "pattern.timeSignature", json!({}));
            return;
        }
        if id == "file.saveAsTemplate" {
            self.ask("Template name", "", "file.saveAsTemplate", json!({}));
            return;
        }
        // Find next empty names the pattern it found, as Rename does.
        if id == "pattern.nextEmpty" && self.exec(id, params.clone()).is_none() {
            return;
        }
        if matches!(id, "pattern.set" | "pattern.nextEmpty") {
            let pattern = self.session.pattern;
            let name = self.session.project.patterns.get(pattern).map_or(String::new(), |p| p.name.clone());
            self.ask("Rename pattern", &name, "pattern.set", json!({"pattern": pattern}));
            return;
        }
        // Rendering asks how first: the export dialog picks the path once the options are set.
        if export::open(self, id) {
            return;
        }
        // A bounce asked for by hand renders in the background: the render strip shows it.
        if matches!(id, "pattern.quickRender" | "pattern.render" | "pattern.renderAndReplace" | "playlist.consolidate") {
            params["background"] = json!(true);
        }
        let dialog = match id {
            "file.open" => Some(FileDialog::Open),
            "file.saveAs" => Some(FileDialog::Save),
            "file.save" if self.session.path.is_none() => Some(FileDialog::Save),
            "file.importSample" => Some(FileDialog::ImportAudio),
            "file.importMidi" => Some(FileDialog::ImportMidi),
            "file.exportZip" => Some(FileDialog::ExportZip),
            "file.openZip" => Some(FileDialog::OpenZip),
            _ => None,
        };
        if let Some(dialog) = dialog.filter(|_| params.get("path").is_none()) {
            let Some(path) = self.pick(dialog) else { return };
            params["path"] = json!(path);
        }
        // A MIDI file is imported in more than one way: its dialog asks how, and runs this again with the answer.
        if let ("file.importMidi", None, Some(path)) = (id, params.get("mode"), params["path"].as_str()) {
            return midiimport::open(self, path);
        }
        // Clipboard commands act on the piano roll's selection (every note when nothing is selected).
        let on_selection = matches!(id, "edit.copy" | "edit.cut" | "note.duplicate");
        if on_selection && !self.piano.selected.is_empty() {
            params["indexes"] = json!(self.piano.selected);
        }
        // The ruler of the piano roll in sight sets the repeat distance independently of the note selection.
        if id == "note.duplicate"
            && self.piano_visible_offset.is_some()
            && params.get("offset").is_none()
            && let Some((from, to)) = self.session.view.piano.range
        {
            params["offset"] = json!(to.saturating_sub(from));
        }
        // A paste lands at the first bar in sight in the piano roll's grid, so scrolling places it;
        // with the grid out of sight the notes keep their places.
        if id == "edit.paste"
            && params.get("start").is_none()
            && let Some(offset) = self.piano_visible_offset
        {
            let bar = self.session.project.bar_ticks().max(1);
            params["start"] = json!((self.piano.scroll + offset / self.piano.px_per_tick) as u32 / bar * bar);
        }
        // The playlist's selection is kept here too.
        if id == "playlist.zoomSelection" {
            params["clips"] = json!(self.playlist.selected);
        }
        // These go by the snap setting, which is kept here.
        if matches!(id, "record.rest" | "tools.dumpScoreLog") {
            params["grid"] = json!(self.snap_grid(STEP, self.session.project.bar_ticks()));
        }
        let result = self.exec(id, params);
        match id {
            "file.exit" => self.quit = true,
            "edit.cut" => self.piano.selected.clear(),
            "tools.lastTweaked" => {
                let label = result.as_ref().and_then(|tweak| tweak["label"].as_str());
                self.notice = label.map_or("Nothing has been tweaked yet".into(), |l| {
                    format!("Last tweaked: {l} (right-click a control to automate it or link a controller)")
                });
            }
            "edit.paste" | "note.duplicate" => {
                if let Some(result) = result.as_ref().filter(|r| r["indexes"].is_array()) {
                    self.piano.select(piano::indexes_of(result), &self.session.project);
                }
            }
            _ => {}
        }
    }

    /// Opens the one-line prompt; on Enter `command` runs with `params` plus the typed `name`.
    pub(crate) fn ask(&mut self, title: &str, text: &str, command: &'static str, params: Value) {
        self.prompt = Some(Prompt { title: title.to_string(), text: text.to_string(), command, params, focused: false });
    }

    /// Whether `preset.save` with these parameters would replace a preset the user has.
    fn replaces_preset(&self, p: &Value) -> bool {
        let (project, session) = (&self.session.project, &self.session);
        let at = |key: &str, selected: usize| p[key].as_u64().map_or(selected, |i| i as usize);
        let plugin = if p.get("slot").is_some() {
            project.mixer.get(at("insert", session.insert)).and_then(|track| track.effects.get(at("slot", 0))).map(|fx| &fx.plugin)
        } else {
            project.channels.get(at("channel", session.channel)).map(|channel| &channel.plugin)
        };
        plugin.zip(p["name"].as_str()).is_some_and(|(plugin, name)| loopcraft_engine::userpresets::find(plugin.kind, name).is_some())
    }

    fn show_prompt(&mut self, ctx: &egui::Context) {
        let Some(mut prompt) = self.prompt.take() else { return };
        self.focus.dialog(egui::Id::unique("prompt"));
        let mut done = None;
        egui::Window::new(prompt.title.clone()).collapsible(false).resizable(false).anchor(egui::Align2::CENTER_CENTER, [0.0, -60.0]).show(ctx, |ui| {
            ui.add_space(6.0);
            let mut shown = egui::TextEdit::singleline(&mut prompt.text).desired_width(260.0).margin(egui::vec2(8.0, 6.0)).show(ui);
            let edit = shown.response;
            self.register("prompt.text", edit.rect);
            if !prompt.focused {
                // The text comes selected, so that typing replaces it.
                edit.request_focus();
                let all = egui::text::CCursorRange::two(egui::text::CCursor::new(0), egui::text::CCursor::new(prompt.text.chars().count()));
                shown.state.cursor.set_char_range(Some(all));
                shown.state.store(ui.ctx(), edit.id);
                prompt.focused = true;
            }
            ui.add_space(6.0);
            // Used up here: the answer to the prompt is not also the answer to a question it raises.
            let (enter, escape) = ui.input_mut(|i| [egui::Key::Enter, egui::Key::Escape].map(|key| i.consume_key(egui::Modifiers::NONE, key)).into());
            ui.horizontal(|ui| {
                ui.add_space(6.0);
                let ok = ui.button("   OK   ");
                self.register("prompt.ok", ok.rect);
                let cancel = ui.button(" Cancel ");
                self.register("prompt.cancel", cancel.rect);
                if ok.clicked() || enter {
                    done = Some(true);
                } else if cancel.clicked() || escape {
                    done = Some(false);
                }
            });
            ui.add_space(6.0);
        });
        match done {
            Some(true) => {
                prompt.params["name"] = json!(prompt.text.trim());
                // Saving over a preset of one's own is asked about first.
                if prompt.command == "preset.save" && self.replaces_preset(&prompt.params) {
                    self.confirm = Some(Confirm::Replace(prompt.params));
                } else {
                    self.exec(prompt.command, prompt.params);
                }
            }
            Some(false) => {}
            None => self.prompt = Some(prompt),
        }
    }

    /// The questions LoopCraft ever interrupts with: unsaved changes before they are lost, renders
    /// still running, work left behind by a session that ended badly, and a preset about to be saved over.
    fn show_confirm(&mut self, ctx: &egui::Context) {
        let Some(confirm) = self.confirm.take() else { return };
        self.focus.dialog(egui::Id::unique("confirm"));
        let (title, text, buttons): (&str, String, &[&str]) = match &confirm {
            Confirm::Unsaved(..) => ("Unsaved changes", "This project has changes that are not saved.".into(), &["Save", "Don't save", "Cancel"]),
            Confirm::Replace(params) => {
                ("Replace preset?", format!("You already have a preset called \"{}\".", params["name"].as_str().unwrap_or_default()), &["Replace", "Cancel"])
            }
            Confirm::Jobs(..) => ("Still rendering", "A render is still running in the background.".into(), &["Wait", "Cancel job", "Keep working"]),
            Confirm::Recover => {
                ("Recover your work?", "LoopCraft did not close cleanly last time. The work that was not saved has been kept.".into(), &["Recover", "Discard"])
            }
        };
        let mut picked = None;
        egui::Window::new(title).collapsible(false).resizable(false).anchor(egui::Align2::CENTER_CENTER, [0.0, -40.0]).show(ctx, |ui| {
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                ui.add_space(10.0);
                ui.label(text);
                ui.add_space(10.0);
            });
            ui.add_space(10.0);
            ui.horizontal(|ui| {
                ui.add_space(10.0);
                for (i, label) in buttons.iter().enumerate() {
                    let button = ui.button(format!("  {label}  "));
                    // The padding is for the eye: a screen reader hears the word.
                    widgets::access(self, ui, button.id, |node| node.set_label(*label));
                    self.register(&format!("confirm.{}", label.to_lowercase().replace([' ', '\''], "")), button.rect);
                    if button.clicked() {
                        picked = Some(i);
                    }
                }
            });
            ui.add_space(8.0);
        });
        let pressed = |key| ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, key));
        if picked.is_none() && pressed(egui::Key::Enter) {
            picked = Some(0);
        } else if picked.is_none() && pressed(egui::Key::Escape) {
            picked = buttons.iter().position(|label| matches!(*label, "Cancel" | "Keep working"));
        }
        match (confirm, picked) {
            (confirm, None) => self.confirm = Some(confirm),
            (Confirm::Unsaved(then, params), Some(0)) => {
                self.invoke("file.save");
                // A cancelled save dialog or a failed save leaves the project dirty: stay put.
                if !self.session.dirty {
                    self.invoke_with(&then, params);
                }
            }
            (Confirm::Unsaved(then, params), Some(1)) => {
                self.confirmed = true;
                self.invoke_with(&then, params);
            }
            (Confirm::Replace(params), Some(0)) => {
                self.exec("preset.save", params);
            }
            (Confirm::Recover, Some(0)) => {
                self.exec("file.recover", json!({}));
            }
            (Confirm::Recover, Some(_)) => {
                self.exec("file.discardRecovery", json!({}));
            }
            // The command runs once the renders have ended (`jobs::show` sees to it), or now without them.
            (Confirm::Jobs(then, params), Some(0)) => self.jobs.after = Some((then, params)),
            (Confirm::Jobs(then, params), Some(1)) => {
                let _ = self.session.cancel_jobs(None);
                self.invoke_with(&then, params);
            }
            (Confirm::Unsaved(..) | Confirm::Replace(_) | Confirm::Jobs(..), Some(_)) => {}
        }
    }

    /// Keeps the recovery copy fresh while there is unsaved work.
    fn autosave(&mut self, ctx: &egui::Context) {
        let every = self.settings.autosave_secs;
        let now = ctx.input(|i| i.time);
        if now - self.last_autosave >= every {
            self.last_autosave = now;
            if let Err(e) = self.session.autosave() {
                self.status = e.to_string();
            }
        }
        if self.session.dirty {
            ctx.request_repaint_after(std::time::Duration::from_secs_f64(every));
        }
    }

    fn show_about(&mut self, ctx: &egui::Context) {
        let mut open = self.session.view.about;
        if !open {
            return;
        }
        let id = egui::Id::unique("about");
        egui::Window::new("About LoopCraft").id(id).open(&mut open).collapsible(false).resizable(false).anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0]).show(
            ctx,
            |ui| {
                ui.add_space(8.0);
                ui.vertical_centered(|ui| {
                    ui.label(egui::RichText::new("LoopCraft").font(t::display(26.0)).color(t::ACCENT()));
                    ui.label(format!("Version {}", env!("CARGO_PKG_VERSION")));
                    ui.add_space(6.0);
                    ui.label("Beats, patterns and songs. Free and open source,");
                    ui.label("written from scratch in Rust by the ArtCraft team and community.");
                    ui.add_space(8.0);
                    for (id, label, url) in LINKS {
                        let link = ui.link(*label);
                        self.register(&format!("about.{id}"), link.rect);
                        if link.clicked() {
                            ui.ctx().open_url(egui::OpenUrl::new_tab(*url));
                        }
                    }
                    ui.add_space(8.0);
                    ui.label(egui::RichText::new("MIT OR Apache-2.0. The lettering is Roboto Condensed (SIL OFL 1.1).").color(t::TEXT_DIM()).small());
                    ui.add_space(8.0);
                    // What a bug report needs: the version, the system, the audio engine and the size of the project.
                    let (button, _) = ui.allocate_exact_size(vec2(150.0, 24.0), Sense::hover());
                    let hint = "Copies the version, the system and the state of the audio engine, for a bug report";
                    if widgets::text_button(self, ui, "about.diagnostics", button, "Copy diagnostics", false, hint)
                        && let Some(report) = self.exec("help.diagnostics", json!({}))
                    {
                        ui.ctx().copy_text(serde_json::to_string_pretty(&report).unwrap_or_default());
                        self.notice = "Diagnostics copied".into();
                    }
                });
                let section = ui.collapsing("Contributors", |ui| crate::contributors::show(self, ui));
                self.register("about.contributors", section.header_response.rect);
            },
        );
        self.session.view.about = open && !self.escaped(ctx, id);
    }

    /// Files dropped on the window: packages open, and the rest does what it does out of the
    /// browser (a project opens, a MIDI file is imported, a SoundFont gets its player, audio a sampler).
    fn dropped_files(&mut self, ctx: &egui::Context) {
        let paths: Vec<String> = ctx.input(|i| i.raw.dropped_files.iter().map(|f| f.path().to_string_lossy().into_owned()).filter(|p| !p.is_empty()).collect());
        for path in paths {
            let file = std::path::Path::new(&path);
            if file.extension().and_then(|e| e.to_str()).is_some_and(|ext| ext.eq_ignore_ascii_case("zip")) {
                self.invoke_with("file.openZip", json!({"path": path}));
            } else {
                self.open_file(&path, loopcraft_engine::library::kind_of(file));
            }
        }
    }

    /// Starts a drag out of the browser.
    pub(crate) fn start_drag(&mut self, payload: DragPayload, label: &str) {
        self.drag = Some(Drag { payload, label: label.to_string(), drop: None, claimed: false, mixer: None });
    }

    /// A panel under a drag out of the browser says what letting go there would do. Returns whether
    /// that is anything, for the panel to mark the place. Nothing means no drop there at all.
    pub(crate) fn offer_drop(&mut self, offer: impl FnOnce(&DragPayload) -> Option<(&'static str, Value)>) -> bool {
        let Some(drag) = &mut self.drag else { return false };
        drag.claimed = true;
        drag.drop = offer(&drag.payload);
        drag.drop.is_some()
    }

    /// The mixer, drawn on `layer` while something is dragged out of the browser: its strips take
    /// what is let go over them where no other window is in front of it.
    pub(crate) fn mixer_under_drag(&mut self, layer: egui::LayerId) {
        if let Some(drag) = &mut self.drag {
            drag.mixer = Some(layer);
        }
    }

    /// The drag out of the browser, once the panels have made their offers: its lettering follows
    /// the pointer, letting go runs the offer and Esc lets it fall. The mixer makes no offer of
    /// its own: an effect goes to the track whose controls are under the pointer, unless a panel in
    /// front of them answered for the place.
    fn finish_drag(&mut self, ctx: &egui::Context) {
        let Some(mut drag) = self.drag.take() else { return };
        let (pos, down, cancel) = ctx.input(|i| (i.pointer.latest_pos(), i.pointer.primary_down(), i.key_pressed(egui::Key::Escape)));
        let Some(pos) = pos.filter(|_| !cancel) else { return };
        let p = ctx.layer_painter(egui::LayerId::new(egui::Order::Tooltip, egui::Id::unique("drag")));
        let mut drop = drag.drop.take();
        // (Docked, the mixer shares the workspace's layer, which no window is over.)
        let mixer_in_front = drag.mixer.take().is_some_and(|mixer| ctx.layer_id_at(pos).is_none_or(|top| top == mixer));
        if !std::mem::take(&mut drag.claimed) && mixer_in_front {
            let strips = self.widgets.iter().filter_map(|(id, rect)| Some((id.strip_prefix("mixer.")?.split('.').next()?.parse::<usize>().ok()?, *rect)));
            let strip = strips.fold(std::collections::BTreeMap::new(), |mut all, (i, rect)| {
                all.entry(i).and_modify(|strip: &mut Rect| *strip = strip.union(rect)).or_insert(rect);
                all
            });
            if let Some((insert, rect)) = strip.into_iter().find(|(_, rect)| rect.contains(pos)) {
                drop = drag.payload.on_mixer(insert);
                if drop.is_some() {
                    p.rect_stroke(rect, 3.0, egui::Stroke::new(1.5, t::ACCENT()), egui::StrokeKind::Inside);
                }
            }
        }
        if !down {
            if let Some((command, params)) = drop {
                self.exec(command, params);
            }
            return;
        }
        ctx.set_cursor_icon(if drop.is_some() { egui::CursorIcon::Copy } else { egui::CursorIcon::NoDrop });
        let galley = p.layout_no_wrap(drag.label.clone(), t::font(12.0), t::TEXT());
        let tag = Rect::from_min_size(pos + vec2(14.0, 12.0), galley.size() + vec2(14.0, 8.0));
        p.rect_filled(tag, 3.0, t::WINDOW_TITLE());
        p.rect_stroke(tag, 3.0, t::line(if drop.is_some() { t::ACCENT() } else { t::BORDER() }), egui::StrokeKind::Inside);
        p.galley(tag.min + vec2(7.0, 4.0), galley, t::TEXT());
        self.drag = Some(drag);
    }

    /// Opens the editor window of `target`, or brings it to the front where it is already open
    /// behind another window.
    pub(crate) fn open_plugin(&mut self, target: PluginTarget) {
        if !self.plugin_windows.contains(&target) {
            self.plugin_windows.push(target);
        }
        self.plugin_raise = Some(target);
    }

    fn shortcuts(&mut self, ctx: &egui::Context) {
        // A text field keeps every key but the ones with Ctrl; a focused control keeps the bare
        // keys, which press and adjust it (the rule is `focus`'s).
        let (typing, focused) = (ctx.text_edit_focused(), ctx.egui_wants_keyboard_input());
        let revision = prefs::revision();
        if self.bound.0 != Some(revision) {
            // Each grid dispatches its own shortcuts while it has the keyboard; the playlist its quantize.
            let everywhere = COMMANDS.iter().filter(|c| c.scope.is_empty() && !loopcraft_engine::gridkeys::on_grid(c.id) && c.id != playlist::QUANTIZE);
            let commands = everywhere.filter_map(|c| Some((control::parse_shortcut(&prefs::shortcut_of(c.id))?, Bound::Command(c.id))));
            let scripts = prefs::script_shortcuts().into_iter().filter_map(|(name, keys)| Some((control::parse_shortcut(&keys)?, Bound::Script(name))));
            let mut bound: Vec<_> = commands.chain(scripts).collect();
            // Process more specific bindings first when several shortcuts arrive in one frame.
            bound.sort_by_key(|(s, _)| std::cmp::Reverse(u8::from(s.modifiers.shift) + u8::from(s.modifiers.alt) + u8::from(s.modifiers.command)));
            self.bound = (Some(revision), bound);
        }
        // A key the typing keyboard plays is the piano's, whatever letter the layout prints on it.
        let piano = self.piano_keys(ctx);
        // Lent out while the commands run: they borrow the whole app.
        let bound = std::mem::take(&mut self.bound.1);
        for (shortcut, target) in &bound {
            let shortcut = *shortcut;
            if !shortcut.modifiers.any() && piano.contains(&shortcut.logical_key) {
                continue;
            }
            // Over the playlist, cut, copy, paste and duplicate are the playlist's; over the audio editor, its own.
            if let Bound::Command(id) = target
                && (self.playlist.claims(ctx, id) || audioedit::claims(ctx, id))
            {
                continue;
            }
            // (A canvas has nothing for Space to press: there it plays, as it does with nothing focused.)
            let own = focused && !focus::passes(&shortcut) && !(self.focus.on_canvas() && shortcut.logical_key == egui::Key::Space);
            // In a text field Ctrl/Cmd+C, X and V are the field's (a browser sends their keys too).
            let field_s = typing && prefs::clipboard(&control::format_shortcut(shortcut.modifiers, shortcut.logical_key));
            let kept = if typing { !shortcut.modifiers.command || field_s } else { own };
            if kept {
                continue;
            }
            // An unbound combination must not consume the key or run a shorter binding.
            let pressed = ctx.input_mut(|i| {
                let before = i.events.len();
                i.events.retain(|e| {
                    !matches!(e, egui::Event::Key { key, pressed: true, modifiers, .. }
                        if *key == shortcut.logical_key && modifiers.matches_exact(shortcut.modifiers))
                });
                i.events.len() < before
            });
            if !pressed {
                continue;
            }
            match target {
                Bound::Command(id) => self.invoke(id),
                Bound::Script(name) => scripts::run(self, name),
            }
        }
        self.bound.1 = bound;
    }

    /// One event of the note-recording pass (the engine's `recopts` module): everything a take
    /// records is one undo step.
    fn record(&mut self, mut event: Value) {
        event["drag"] = json!("take");
        self.exec("record.pass", event);
    }

    /// Follows the pass of note recording over the playing pattern or song, so the session knows
    /// where it begins, wraps and ends: what Blend and Loop record make of that, and where in the
    /// playlist a take over the song goes, is its business. Song seeks close the interval actually
    /// played. Switching between pattern and song ends the take and starts another.
    fn record_pass(&mut self) {
        let tick = self.transport.tick;
        let on = (self.recording && self.rolling()).then_some(self.session.song_mode);
        let (was, last) = std::mem::replace(&mut self.pass, (on, tick));
        let mut movement = self.recording_move.take();
        if was.is_some() && was != on {
            let moved = movement.take();
            let end = if on.is_some() {
                // Switching modes seeks to the other timeline. Only the departure belongs to this pass.
                moved.map_or(last, |m| m.from)
            } else {
                if was == Some(true)
                    && let Some(m) = moved
                {
                    self.record_landing(m.from, m.to, m.wrapped);
                }
                self.session.with_renderer(|r| r.recording_end.take().or(r.stopped_at).unwrap_or(tick))
            };
            self.finish_held(end);
            self.write_next_lap(None);
            self.record(json!({"to": end}));
        }
        match on {
            Some(song) if was != on => {
                let from = if song { self.session.with_renderer(|r| r.recording_start.take()).unwrap_or(tick) } else { tick };
                self.record(json!({"from": from, "song": song}));
            }
            Some(false) if tick < last => {
                self.record_landing(f64::from(self.session.project.pattern_len(self.session.pattern)), 0.0, true);
            }
            _ => {}
        }
        if on == Some(true)
            && let Some(m) = movement
        {
            self.record_landing(m.from, m.to, m.wrapped);
        }
    }

    fn record_landing(&mut self, departure: f64, arrival: f64, wrapped: bool) {
        if !self.session.live.recording_pass() {
            return;
        }
        self.finish_held(departure);
        if !wrapped || !self.session.record.loop_record {
            self.write_next_lap(None);
        }
        self.record(json!({"to": departure, "from": arrival, "seek": !wrapped}));
        self.write_next_lap(Some(arrival));
    }

    /// Finish the recorded durations while leaving sounding keys and pedal ownership intact.
    fn finish_held(&mut self, end: f64) {
        for i in 0..self.held.len() {
            let (key, channel, start, vel) = &mut self.held[i];
            if let Some(start) = start.take() {
                let (key, channel, vel) = (*key, channel.clone(), *vel);
                if self.session.live.recording_pass() {
                    self.record_note(key, channel, start, end, vel);
                }
            }
        }
    }

    fn write_next_lap(&mut self, from: Option<f64>) {
        if !self.session.live.recording_pass() {
            self.next_lap.clear();
            return;
        }
        for (channel, mut note) in std::mem::take(&mut self.next_lap) {
            // A live step lands on the new lap's start, struck where the playhead is now; with no
            // next lap (a stop or a seek) the playhead never reaches it in this playback.
            match from {
                Some(from) => (note["start"], note["struck"]) = (json!(from), json!(self.transport.tick.max(from))),
                None => _ = note.as_object_mut().map(|note| note.remove("live")),
            }
            self.record_on_channel(&channel, note);
        }
    }

    fn record_on_channel(&mut self, channel: &HeldChannel, mut note: Value) {
        if let Some(index) = channel.index(&self.session.project) {
            note["channel"] = json!(index);
            self.record(note);
        }
    }

    fn record_note(&mut self, key: u8, channel: HeldChannel, start: f64, end: f64, vel: Option<f32>) {
        // Record as steps keeps to the step grid, and leaves the strike where it was played for the
        // engine to put on the step it plays as.
        let steps = self.session.record.record_steps;
        let grid = if steps { STEP } else { self.snap_grid(STEP, self.session.project.bar_ticks()) };
        let begin = snap(start as f32 + grid as f32 / 2.0, grid);
        let len = snap((end - start) as f32 + grid as f32 / 2.0, grid).max(grid);
        let mut note = json!({"start": begin, "key": key, "len": len, "vel": vel});
        // Written as its key sounds it: the step it makes does not start again as the playhead reaches it.
        if steps {
            (note["start"], note["live"]) = (json!(start), json!(true));
        }
        if self.session.song_mode
            && let Some((next, boundary)) = self.session.with_renderer(|r| r.song_recording_boundary())
            && start < f64::from(boundary)
            && begin >= boundary
        {
            let last = (boundary - 1) / grid * grid;
            note["start"] = json!(last.max(next.unwrap_or(0)));
            if next.is_some() && self.session.record.loop_record {
                self.next_lap.push((channel, note));
                return;
            }
        }
        self.record_on_channel(&channel, note);
    }

    /// A key on screen going down or up, as [`Self::input_key`] has it.
    #[cfg(test)]
    fn play(&mut self, note: u8, on: bool, vel: Option<f32>) {
        self.input_key(InputSource::Touch, note, on, vel);
    }

    /// Key `key` of `source` going down (`on`) or coming up: it plays the selected channel, at its
    /// pitch snapped to the scale when its keyboard snaps, and keeps that channel and that pitch
    /// until it is let go. A pitch held by several keys of one channel is struck by the first and
    /// ends with the last; on different channels each sounds and records its own.
    pub(crate) fn input_key(&mut self, source: InputSource, key: u8, on: bool, vel: Option<f32>) {
        let at = match self.keyed.iter().position(|(_, keys)| keys.sounding(&source, key).is_some()) {
            Some(at) => at,
            None if !on => return,
            None => {
                let Some(id) = self.session.project.channels.get(self.session.channel).map(|ch| ch.id) else { return };
                let channel = self.session.live.hold_channel(id);
                self.keyed.iter().position(|(held, _)| *held == channel).unwrap_or_else(|| {
                    self.keyed.push((channel, InputKeys::default()));
                    self.keyed.len() - 1
                })
            }
        };
        let Some((channel, keys)) = self.keyed.get_mut(at) else { return };
        let (channel, note) = (channel.clone(), keys.event(&self.session.view.piano, source, key, on));
        if keys.is_empty() {
            self.keyed.swap_remove(at);
        }
        if let Some(note) = note {
            self.strike(&channel, note, on, vel);
        }
    }

    /// Pitch `note` going down (`on`) or coming up on `channel`. While a MIDI keyboard's sustain
    /// pedal is down a key let go keeps sounding (and recording) until the pedal lifts
    /// ([`Self::pedal`]); struck again, it ends and starts over. `vel` (0–1) is how hard the key
    /// was struck; keys with no touch leave it to the engine.
    fn strike(&mut self, channel: &HeldChannel, note: u8, on: bool, vel: Option<f32>) {
        let sustained = self.sustained.iter().position(|s| s.0 == note && s.1 == *channel).map(|at| self.sustained.swap_remove(at));
        if on && sustained.is_some() {
            self.sound(channel, note, false, None);
        } else if !on && !self.pedal.is_empty() && self.held.iter().any(|held| held.0 == note && held.1 == *channel) {
            self.sustained.push((note, channel.clone()));
            return;
        }
        self.sound(channel, note, on, vel);
    }

    /// The sustain pedal of MIDI channel `channel` went down, or came up: with no pedal down any
    /// more, the keys they held end.
    fn pedal(&mut self, channel: u8, down: bool) {
        self.pedal.retain(|c| *c != channel);
        if down {
            self.pedal.push(channel);
        } else if self.pedal.is_empty() {
            for (key, channel) in std::mem::take(&mut self.sustained) {
                self.sound(&channel, key, false, None);
            }
        }
    }

    /// A key going down or up as [`Self::strike`] has it, the pedal aside. With Record armed and a
    /// pattern or the song playing, what is played is written into the selected pattern (over
    /// the song, through its clip where the take began: [`Self::record_pass`]), snapped to the grid; what
    /// else a key does while recording (starting a song that waits for input, step edit) is the
    /// engine's `record.key`. With Record as steps on, the strike is written as it goes down,
    /// where it was played (the engine puts it on the nearest step), and its release writes nothing;
    /// one struck outside the take is not written at all.
    fn sound(&mut self, channel: &HeldChannel, note: u8, on: bool, vel: Option<f32>) {
        let (tick, rolling, now) = (self.transport.tick, self.rolling(), self.now);
        let grid = self.snap_grid(STEP, self.session.project.bar_ticks());
        let key = |channel: usize| json!({"channel": channel, "key": note, "on": on, "vel": vel, "seconds": now, "grid": grid});
        match (on, self.held.iter().position(|h| h.0 == note && h.1 == *channel)) {
            (true, None) => {
                let Some(index) = channel.index(&self.session.project) else { return };
                let held = channel.clone();
                self.exec("record.key", key(index));
                // Playback that started in this frame's input (this key ending a wait for input, an
                // external clock's Start or Continue, Space) opens the take now, for this note.
                if self.recording && !self.rolling() {
                    let (playing, at, lead) = self.session.with_renderer(|r| (r.playing, r.pos_ticks(), r.leading()));
                    if playing && lead == LeadIn::None {
                        (self.transport, self.lead) = (Transport { playing, tick: at }, lead);
                        self.record_pass();
                    }
                }
                // Only into an open take: not one a wrap ended earlier this frame (Loop record off).
                let mut start = (self.recording && self.rolling() && self.session.live.recording_pass()).then_some(self.transport.tick);
                // Record as steps writes the strike now, and nothing when the key is let go.
                if self.session.record.record_steps
                    && let Some(at) = start.take()
                {
                    self.record_note(note, held.clone(), at, at, vel);
                }
                self.held.push((note, held, start, vel));
            }
            (false, Some(at)) => {
                let (note, channel, start, vel) = self.held.remove(at);
                let Some(index) = channel.index(&self.session.project) else {
                    self.session.live.release_key();
                    return;
                };
                self.exec("record.key", key(index));
                if self.recording
                    && rolling
                    && self.session.live.recording_pass()
                    && let Some(start) = start
                {
                    self.record_note(note, channel, start, tick, vel);
                }
            }
            _ => {}
        }
    }

    /// Notes from the MIDI inputs play and record as the typing keyboard's do, at their own
    /// velocity through their port's curve (Settings ▸ MIDI), whether or not the typing keyboard
    /// is on; those on the performance pads' or the rack preview's MIDI channel launch pads or play
    /// the rack's channels in turn instead. The sustain pedal holds keys let go, the pitch wheel
    /// bends the selected channel and key pressure goes to its hosted instrument. Controllers move what they are linked to (a
    /// linked wheel or pedal then neither bends nor holds); an external clock moves the transport.
    fn midi_input(&mut self) {
        let events = self.settings.midi_events();
        self.route_midi(events, None);
    }

    /// When draining old connections, disabled ports may only release keys and lift sustain.
    fn route_midi(&mut self, events: Vec<(Arc<str>, midi::MidiEvent)>, enabled: Option<&std::collections::BTreeSet<String>>) {
        // The wheel bends the selected channel: one bent before goes back to its middle.
        if let Some((old, _)) = self.bent.filter(|(old, _)| *old != self.session.channel) {
            self.bent = None;
            self.exec("channel.bend", json!({"channel": old, "amount": 0}));
        }
        // shortcut: notes are taken once a frame, so they sound up to a frame late; hand them to
        // the renderer from the MIDI thread when that is too loose.
        let (mut moved, mut pressed, mut bend) = (Vec::<(midi::MidiControl, usize)>::new(), Vec::<(usize, Option<u8>, f32)>::new(), None);
        let mut routing = None;
        for (port, event) in events {
            let disabled = enabled.is_some_and(|ports| !ports.contains(&*port));
            if disabled {
                match event {
                    midi::MidiEvent::Note(note) if note.vel == 0 => {}
                    midi::MidiEvent::Control(control) if control.pedal() == Some(false) => {
                        self.pedal(control.channel, false);
                        continue;
                    }
                    _ => continue,
                }
            }
            match event {
                midi::MidiEvent::Note(note) if rack::release(self, &port, note) || perform::midi(self, note) || rack::midi(self, &port, note) => {}
                midi::MidiEvent::Note(note) => {
                    if disabled && !self.owns_melodic_note(&port, note) {
                        continue;
                    }
                    let vel = prefs::velocity_of(&port).apply(note.vel);
                    if note.vel > 0 {
                        self.settings.struck.insert(port.clone(), note.vel);
                    }
                    self.input_key(InputSource::Midi(port, note.channel), note.key, vel > 0, Some(f32::from(vel) / 127.0));
                }
                midi::MidiEvent::Control(control) => {
                    let routing = routing.get_or_insert_with(|| controllers::Routing::new(self));
                    let route = routing.route(&self.session.project, &control);
                    if route.sent {
                        // A sweep is many messages: only where each controller stands by now is
                        // acted on, in the order they first moved, as long as nothing is learned
                        // in between (that can change what the rest of the sweep moves).
                        let at = (control.channel, control.cc, routing.learned);
                        match moved.iter_mut().find(|(m, learned)| (m.channel, m.cc, *learned) == at) {
                            Some(m) => m.0 = control,
                            None => moved.push((control, routing.learned)),
                        }
                    }
                    match (route.linked, control.pedal()) {
                        (false, Some(down)) => self.pedal(control.channel, down),
                        (false, None) => bend = control.bend().map(|amount| (amount, control.channel)).or(bend),
                        // Taken by a link, the pedal lets go of what it held and the wheel of its bend.
                        (true, Some(_)) if self.pedal.contains(&control.channel) => self.pedal(control.channel, false),
                        (true, None) if control.bend().is_some() && self.bent.is_some_and(|(_, wheel)| wheel == control.channel) => {
                            bend = bend.or(Some((0.0, control.channel)));
                        }
                        (true, _) => {}
                    }
                }
                midi::MidiEvent::Pressure { channel, key, value } => {
                    let source = InputSource::Midi(port, channel);
                    // Pressure on a held key goes to the channel and the pitch it sounds.
                    let held = key.and_then(|k| self.keyed.iter().find_map(|(ch, keys)| Some((ch.index(&self.session.project), keys.sounding(&source, k)?))));
                    let (target, mapped) = held.map_or((None, None), |(target, mapped)| (target, Some(mapped)));
                    let (channel, key) = (target.unwrap_or(self.session.channel), mapped.or(key));
                    pressed.retain(|p| (p.0, p.1) != (channel, key));
                    pressed.push((channel, key, value));
                }
                midi::MidiEvent::Sync { message, micros } => controllers::clocked(self, message, micros),
            }
        }
        if let Some((amount, wheel)) = bend {
            let channel = self.session.channel;
            self.bent = (amount != 0.0).then_some((channel, wheel));
            self.exec("channel.bend", json!({"channel": channel, "amount": amount, "drag": "wheel"}));
        }
        for (channel, key, amount) in pressed {
            self.exec("channel.pressure", json!({"channel": channel, "key": key, "amount": amount, "drag": "pressure"}));
        }
        controllers::moved(self, &moved.into_iter().map(|(control, _)| control).collect::<Vec<_>>());
    }

    /// What the keyboards do this frame. A shortcut cell that is waiting for its combination
    /// takes the computer keyboard whole.
    fn keyboards(&mut self, ctx: &egui::Context) {
        self.forget_said();
        if !settings::capture(self, ctx) {
            self.shortcuts(ctx);
            focus::keys(self, ctx);
            self.typing_keyboard(ctx);
        }
        if !self.settings.midi_reconnect_pending(&self.session) {
            self.midi_input();
        }
    }

    fn owns_melodic_note(&self, port: &Arc<str>, note: midi::MidiNote) -> bool {
        let source = InputSource::Midi(port.clone(), note.channel);
        self.keyed.iter().any(|(_, keys)| keys.sounding(&source, note.key).is_some())
    }

    /// The computer keyboard as a two-octave piano for the selected channel: Z S X D C… from C5,
    /// Q 2 W 3 E… from C6 (see [`Self::input_key`]). The keys are where those are on a US keyboard,
    /// whatever the system's layout prints on them, so QWERTZ and AZERTY play the same shape.
    fn typing_keyboard(&mut self, ctx: &egui::Context) {
        if !self.session.typing_keyboard || ctx.text_edit_focused() {
            return;
        }
        let events: Vec<(u8, bool)> = ctx.input(|i| {
            i.events
                .iter()
                .filter_map(|e| match e {
                    egui::Event::Key { key, physical_key, pressed, repeat: false, modifiers } if !modifiers.any() => {
                        Some((typing_note(*key, *physical_key)?, *pressed))
                    }
                    _ => None,
                })
                .collect()
        });
        for (offset, pressed) in events {
            self.input_key(InputSource::Typing, loopcraft_project::ROOT_KEY + offset, pressed, None);
        }
    }

    /// The keys pressed this frame that the typing keyboard plays, by the name they are pressed
    /// under: a shortcut with no modifier on one of those (L where Colemak prints it on the U
    /// key) leaves it to the piano.
    fn piano_keys(&self, ctx: &egui::Context) -> Vec<egui::Key> {
        if !self.session.typing_keyboard || ctx.text_edit_focused() {
            return Vec::new();
        }
        ctx.input(|i| {
            i.events
                .iter()
                .filter_map(|e| match e {
                    egui::Event::Key { key, physical_key, pressed: true, modifiers, .. } if !modifiers.any() => typing_note(*key, *physical_key).map(|_| *key),
                    _ => None,
                })
                .collect()
        })
    }

    /// Cuts the piano grid drawn last frame down to what is on screen, then cuts away every
    /// workspace window above it: the leftmost part left is [`Self::piano_visible_offset`].
    fn piano_visible_offset(&self, ctx: &egui::Context) -> Option<f32> {
        let grid = ctx.read_response(egui::Id::unique("piano.grid"))?;
        let clipped = grid.interact_rect.intersect(ctx.content_rect());
        if !clipped.is_positive() {
            return None;
        }
        ctx.memory(|m| {
            let mut visible = vec![clipped];
            // Only workspace windows above the grid cover it for paste placement.
            for layer in m.layer_ids().skip_while(|l| *l != grid.layer_id).skip(1).filter(|l| m.areas().is_visible(l)) {
                let Some(&(_, cover)) = self.window_bounds.iter().find(|(id, _)| *id == layer.id) else { continue };
                let mut next = Vec::new();
                for rect in visible {
                    let overlap = rect.intersect(cover);
                    if overlap.is_positive() {
                        let middle = rect.with_min_x(overlap.left()).with_max_x(overlap.right());
                        next.extend(
                            [
                                rect.with_max_x(overlap.left()),
                                rect.with_min_x(overlap.right()),
                                middle.with_max_y(overlap.top()),
                                middle.with_min_y(overlap.bottom()),
                            ]
                            .into_iter()
                            .filter(Rect::is_positive),
                        );
                    } else {
                        next.push(rect);
                    }
                }
                visible = next;
            }
            visible.iter().map(|r| r.left() - grid.rect.left()).reduce(f32::min)
        })
    }

    /// Forgets the peaks held when the mixer tracks may have been renumbered since: before the
    /// frame's meter levels are taken, and again before the strips are drawn, as a control request
    /// or a shortcut may have moved them in between. The meters falling back are by place too:
    /// renumbered, they would hold the old peaks again.
    pub(crate) fn follow_mixer(&mut self) {
        if self.mixer.follow(self.session.mixer_edits()) {
            self.meters.clear();
        }
    }

    fn begin_frame(&mut self, ctx: &egui::Context) {
        self.now = ctx.input(|i| i.time);
        self.playlist.take_quantize(ctx, self.settings.capture.is_some());
        self.focus.begin(ctx);
        let wanted = self.session.view.theme;
        if !self.styled || wanted != theme::current() {
            if !self.styled {
                theme::install_fonts(ctx);
            }
            theme::set(wanted);
            theme::install(ctx);
            self.styled = true;
        }
        self.spare_ids.extend(self.last_widgets.drain(..).map(|(id, _)| id));
        std::mem::swap(&mut self.last_widgets, &mut self.widgets);
        self.last_clipped.clear();
        std::mem::swap(&mut self.last_clipped, &mut self.clipped);
        self.piano_visible_offset = self.piano_visible_offset(ctx);
        self.window_bounds.clear();
        self.last_unhinted.clear();
        std::mem::swap(&mut self.last_unhinted, &mut self.unhinted);
        self.hint_shown = std::mem::take(&mut self.hint);
        // The spectra are asked for by the analyser editors that are open (`plugin::spectrum`).
        let windows = &self.plugin_windows;
        self.heard.spectra.retain(|(insert, slot, _)| windows.contains(&PluginTarget::Effect(*insert, *slot)));
        let record = self.session.with_renderer(|r| {
            r.snapshot(&mut self.heard);
            self.recording_move = r.take_recording_move();
            r.take_record()
        });
        // The song passed a record marker: recording starts there.
        if record && !self.session.live.armed {
            // Only arms: a stop marker may have stopped the song since, and it stays stopped.
            self.exec("transport.record", json!({"on": true, "play": false}));
        }
        let playing = self.heard.playing;
        self.transport = Transport { playing, tick: self.heard.tick };
        self.piano.open_held &= playing;
        (self.lead, self.recording) = (self.heard.lead, self.session.live.armed);
        self.follow_mixer();
        self.meters.resize(self.heard.peaks.len(), [0.0; 2]);
        // The meters fall back slowly, unless motion is reduced: then they show the level as it is.
        let fall = if t::eases() { 0.86 } else { 0.0 };
        for (m, p) in self.meters.iter_mut().zip(&self.heard.peaks) {
            for (m, p) in m.iter_mut().zip(p) {
                *m = if playing { p.max(*m * fall) } else { *m * fall };
            }
        }
        self.mixer.hold(&self.meters);
        if playing || self.meters.iter().flatten().any(|m| *m > 1e-3) {
            ctx.request_repaint();
        }
    }

    /// A command in the main menu (`menu.<command id>`). A switch that is on shows it, and Last
    /// tweaked names the parameter. Returns whether it was chosen.
    fn menu_command(&mut self, ui: &mut egui::Ui, c: &'static loopcraft_engine::Command, label: &str) -> bool {
        let session = &self.session;
        let checked = session.checked(c.id).or_else(|| session.controllers.checked(c.id)).or_else(|| loopcraft_engine::workspace::checked(c.id));
        let tweaked = session.controllers.last_tweaked.as_ref().filter(|_| c.id == "tools.lastTweaked").map(|tweak| format!("{label}: {}", tweak.label));
        let (shortcut, mark) = (prefs::shortcut_of(c.id), checked.map_or(widgets::Mark::None, widgets::Mark::Tick));
        let row = widgets::MenuRow::new(tweaked.as_deref().unwrap_or(label)).shortcut(&shortcut).mark(mark);
        widgets::menu_entry(self, ui, "menu", c.id, label, row, true)
    }

    /// File ▸ Recent (`menu.file.sub.recent`): the projects last opened or saved, newest first
    /// (`menu.file.recent.<n>`), one whose file is gone dimmed, and Clear list
    /// (`menu.file.recent.clear`). Returns what `file.recent` is to be run with for the entry
    /// chosen, and whether that opens a project.
    fn recent_menu(&mut self, ui: &mut egui::Ui) -> Option<(Value, bool)> {
        let mut chosen = None;
        let entry = widgets::sub_menu(ui, "Recent", |ui| {
            let recent = prefs::recent_projects();
            for (n, path) in recent.iter().enumerate() {
                let (file, there) = (std::path::Path::new(path), std::path::Path::new(path).is_file());
                let name = file.file_name().map_or(path.as_str().into(), |name| name.to_string_lossy());
                let folder = file.parent().map_or_else(Default::default, |folder| folder.to_string_lossy());
                let mut label = egui::text::LayoutJob::default();
                let lettering = |color| egui::TextFormat { font_id: t::font(13.0), color, ..Default::default() };
                label.append(&name, 0.0, lettering(if there { t::TEXT() } else { t::TEXT_DIM() }));
                label.append(if there { folder.as_ref() } else { "no longer there" }, 12.0, lettering(t::TEXT_DIM()));
                if widgets::menu_entry(self, ui, "menu.file.recent", &n.to_string(), &name, widgets::MenuRow::new(label), true) {
                    chosen = Some((json!({"index": n}), there));
                }
            }
            if !recent.is_empty() {
                ui.separator();
            }
            let clear = if recent.is_empty() { "No recent projects" } else { "Clear list" };
            if widgets::menu_item(self, ui, "menu.file.recent", "clear", clear, !recent.is_empty()) {
                chosen = Some((json!({"clear": true}), false));
            }
        });
        widgets::submenu(self, ui, "menu.file.sub.recent", "Recent", &entry);
        chosen
    }

    /// The user's own templates, under the starters in File ▸ New from template
    /// (`menu.file.template.<n>`, in the order `file.templates` lists them). Returns the name of the
    /// one chosen.
    fn template_menu(&mut self, ui: &mut egui::Ui) -> Option<String> {
        let yours = loopcraft_engine::bounce::templates();
        if !yours.is_empty() {
            ui.separator();
        }
        // However many there are, they scroll inside the window.
        widgets::menu_scroll(ui, "menu.file.templates", |ui| {
            let mut chosen = None;
            for (n, name) in yours.into_iter().enumerate() {
                if widgets::menu_entry(self, ui, "menu.file.template", &n.to_string(), &name, widgets::MenuRow::new(name.as_str()), true) {
                    chosen = Some(name);
                }
            }
            chosen
        })
    }

    /// The main menu: each bar entry is `menu.<name>`, a command in it `menu.<command id>`, a
    /// submenu `menu.<name>.sub.<submenu>`, an instrument of the Add menu `menu.add.<kind>` and a
    /// link of the Help menu `menu.<link id>`.
    fn menus(&mut self, ui: &mut egui::Ui) {
        let mut chosen: Option<&'static str> = None;
        let mut add_kind: Option<PluginKind> = None;
        let mut add_installed: Option<Value> = None;
        let mut recent = None;
        let mut template = None;
        egui::MenuBar::new().ui(ui, |ui| {
            for (top, id) in MENUS {
                // Every menu and its submenus scroll when the window is too short for them, so a
                // click on a scroll bar must not close them (their entries close them themselves
                // when chosen).
                let config = egui::containers::menu::MenuConfig::find(ui).close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside);
                let button = egui::containers::menu::MenuButton::new(egui::RichText::new(top).font(t::font(t::BODY))).config(config);
                let (bar, _) = button.ui(ui, |ui| {
                    let mut subs: Vec<&str> = Vec::new();
                    // The Add menu's instruments scroll by themselves, under its few commands.
                    let scrolls = top != "Add";
                    let mut entries = |ui: &mut egui::Ui| {
                        for c in COMMANDS.iter() {
                            let Some(rest) = c.menu.strip_prefix(top).and_then(|r| r.strip_prefix('/')) else { continue };
                            match rest.split_once('/') {
                                None => {
                                    if self.menu_command(ui, c, rest) {
                                        chosen = Some(c.id);
                                    }
                                    // What was open before sits right under Open.
                                    if c.id == "file.open" {
                                        recent = self.recent_menu(ui).or(recent.take());
                                    }
                                }
                                Some((sub, _)) if !subs.contains(&sub) => {
                                    subs.push(sub);
                                    let sub_id = format!("{id}.sub.{}", widgets::menu_id(sub));
                                    let entry = widgets::sub_menu(ui, sub, |ui| {
                                        let mut leaves = |ui: &mut egui::Ui| {
                                            for c in COMMANDS.iter() {
                                                if let Some(leaf) = c
                                                    .menu
                                                    .strip_prefix(top)
                                                    .and_then(|r| r.strip_prefix('/'))
                                                    .and_then(|r| r.strip_prefix(sub))
                                                    .and_then(|r| r.strip_prefix('/'))
                                                    && self.menu_command(ui, c, leaf)
                                                {
                                                    chosen = Some(c.id);
                                                }
                                            }
                                        };
                                        if scrolls {
                                            widgets::menu_scroll(ui, &sub_id, leaves);
                                        } else {
                                            leaves(ui);
                                        }
                                        if (top, sub) == ("Tools", "Scripts") {
                                            scripts::menu(self, ui);
                                        }
                                        if (top, sub) == ("File", "New from template") {
                                            template = self.template_menu(ui).or(template.take());
                                        }
                                    });
                                    widgets::submenu(self, ui, &sub_id, sub, &entry);
                                }
                                Some(_) => {}
                            }
                        }
                        if top == "Help" {
                            #[cfg(not(target_arch = "wasm32"))]
                            if widgets::menu_item(self, ui, "menu", "help.checkForUpdates", "Check for Updates…", true) {
                                self.updates.check(ui.ctx());
                                ui.close();
                            }
                            for (link, label, url) in LINKS {
                                if widgets::menu_item(self, ui, "menu", link, label, true) {
                                    ui.ctx().open_url(egui::OpenUrl::new_tab(*url));
                                }
                            }
                        }
                    };
                    if scrolls {
                        widgets::menu_scroll(ui, id, entries);
                    } else {
                        entries(ui);
                    }
                    if top == "Add" {
                        // The picker is in the View menu too: one command, two places.
                        if let Some(c) = COMMANDS.iter().find(|c| c.id == "view.pluginPicker")
                            && self.menu_command(ui, c, c.label)
                        {
                            chosen = Some(c.id);
                        }
                        // The instruments, built in and installed, scroll as one list.
                        (add_kind, add_installed) = widgets::menu_scroll(ui, id, |ui| {
                            let mut kind = None;
                            for k in loopcraft_engine::workspace::visible_kinds().into_iter().filter(|k| k.is_generator()) {
                                if widgets::menu_item(self, ui, id, k.id(), &workspace::kind_label(k), true) {
                                    kind = Some(k);
                                }
                            }
                            (kind, widgets::installed_instruments(self, ui, id))
                        });
                    }
                });
                self.register(id, bar.rect);
                self.focus.entry(&bar, top, focus::Menu::Bar);
            }
        });
        if let Some(id) = chosen {
            self.invoke(id);
        }
        if let Some(kind) = add_kind {
            self.exec("channel.add", json!({"kind": kind.id()}));
        }
        if let Some(plugin) = add_installed {
            self.exec("plugin.addInstalled", json!({"plugin": plugin}));
        }
        match recent {
            // Opening one throws the open project away: unsaved work is asked about first.
            Some((params, true)) => self.invoke_with("file.recent", params),
            // One that is gone is taken off the list, and the hint bar says so.
            Some((params, false)) => drop(self.exec("file.recent", params)),
            None => {}
        }
        // (It replaces the open project too, so unsaved work is asked about first.)
        if let Some(name) = template {
            self.invoke_with("file.newFromTemplate", json!({"template": name, "own": true}));
        }
    }

    /// Minimize, maximize and close at the right end of the bar (custom chrome only). Returns the
    /// x where they begin, so the bar's own controls stop short of them.
    fn window_buttons(&mut self, ui: &egui::Ui, bar: Rect) -> f32 {
        if !self.chrome {
            return bar.right();
        }
        const W: f32 = 42.0;
        let p = ui.painter().clone();
        let ctx = ui.ctx().clone();
        let maximized = ctx.input(|i| i.viewport().maximized.unwrap_or(false));
        for (i, (id, hint)) in [("window.minimize", "Minimize"), ("window.maximize", "Maximize / restore"), ("window.close", "Close")].into_iter().enumerate() {
            let r = Rect::from_min_max(pos2(bar.right() - W * (3 - i) as f32, bar.top()), pos2(bar.right() - W * (2 - i) as f32, bar.top() + 28.0));
            let resp = widgets::hit(self, ui, id, r, Sense::click(), hint);
            let close = i == 2;
            if resp.hovered() {
                p.rect_filled(r, 0.0, if close { t::RECORD() } else { widgets::tint(t::TOOLBAR(), 0.16) });
            }
            let stroke = egui::Stroke::new(1.2, if resp.hovered() && close { egui::Color32::WHITE } else { t::TEXT() });
            let (c, s) = (r.center(), 4.5);
            match i {
                0 => {
                    p.line_segment([c + vec2(-s, 0.0), c + vec2(s, 0.0)], stroke);
                }
                1 if maximized => {
                    p.rect_stroke(Rect::from_center_size(c + vec2(-1.0, 1.0), vec2(8.0, 8.0)), 1.0, stroke, egui::StrokeKind::Middle);
                    p.line_segment([c + vec2(-2.0, -5.0), c + vec2(5.0, -5.0)], stroke);
                    p.line_segment([c + vec2(5.0, -5.0), c + vec2(5.0, 2.0)], stroke);
                }
                1 => {
                    p.rect_stroke(Rect::from_center_size(c, vec2(2.0 * s, 2.0 * s)), 1.5, stroke, egui::StrokeKind::Middle);
                }
                _ => {
                    p.line_segment([c + vec2(-s, -s), c + vec2(s, s)], stroke);
                    p.line_segment([c + vec2(-s, s), c + vec2(s, -s)], stroke);
                }
            }
            if resp.clicked() {
                match i {
                    0 => ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(true)),
                    1 => ctx.send_viewport_cmd(egui::ViewportCommand::Maximized(!maximized)),
                    _ => self.invoke("file.exit"),
                }
            }
        }
        bar.right() - W * 3.0
    }

    /// With custom chrome the window has no system frame: its edges resize it.
    fn resize_edges(&mut self, ctx: &egui::Context, full: Rect) {
        use egui::viewport::ResizeDirection as D;
        const EDGE: f32 = 5.0;
        let (pos, pressed, maximized) = ctx.input(|i| (i.pointer.hover_pos(), i.pointer.primary_pressed(), i.viewport().maximized.unwrap_or(false)));
        let Some(pos) = pos.filter(|_| self.chrome && !maximized) else { return };
        let (n, s, w, e) = (pos.y < full.top() + EDGE, pos.y > full.bottom() - EDGE, pos.x < full.left() + EDGE, pos.x > full.right() - EDGE);
        let (direction, cursor) = match (n, s, w, e) {
            (true, _, true, _) => (D::NorthWest, egui::CursorIcon::ResizeNwSe),
            (true, _, _, true) => (D::NorthEast, egui::CursorIcon::ResizeNeSw),
            (_, true, true, _) => (D::SouthWest, egui::CursorIcon::ResizeNeSw),
            (_, true, _, true) => (D::SouthEast, egui::CursorIcon::ResizeNwSe),
            (true, ..) => (D::North, egui::CursorIcon::ResizeVertical),
            (_, true, ..) => (D::South, egui::CursorIcon::ResizeVertical),
            (_, _, true, _) => (D::West, egui::CursorIcon::ResizeHorizontal),
            (_, _, _, true) => (D::East, egui::CursorIcon::ResizeHorizontal),
            _ => return,
        };
        ctx.set_cursor_icon(cursor);
        if pressed {
            ctx.send_viewport_cmd(egui::ViewportCommand::BeginResize(direction));
        }
    }

    /// The project panel at the start of the bar: the file over the project's title, and a key
    /// that names the project.
    fn project_panel(&mut self, ui: &egui::Ui, p: &egui::Painter, panel: Rect) {
        widgets::sunken(p, panel, 5.0, t::INSET());
        let file = self.session.path.as_deref().and_then(|path| std::path::Path::new(path).file_name()).and_then(|f| f.to_str()).unwrap_or("untitled");
        let title = &self.session.project.title;
        let text = Rect::from_min_max(panel.min + vec2(8.0, 0.0), pos2(panel.right() - 30.0, panel.bottom()));
        let clip = p.with_clip_rect(text);
        let dirty = if self.session.dirty { " •" } else { "" };
        clip.text(text.left_top() + vec2(0.0, 2.0), Align2::LEFT_TOP, format!("[{file}]{dirty}"), t::font(13.0), t::TEXT_DIM());
        clip.text(text.left_bottom() - vec2(0.0, 2.0), Align2::LEFT_BOTTOM, if title.is_empty() { "New project" } else { title }, t::font(14.0), t::TEXT());
        let key = Rect::from_center_size(pos2(panel.right() - 15.0, panel.center().y), egui::Vec2::splat(widgets::MIN_HIT + 2.0));
        if widgets::bare_button(self, ui, "options.project", key, Icon::Settings, false, t::TEXT_DIM(), "Project settings: name the project").clicked() {
            self.invoke("options.project");
        }
    }

    /// The hint bar at the end of the bar's lower row: the last error, a notice, the lead-in, or
    /// what the control under the pointer does; at rest, how far into the song the playhead is.
    fn hint_bar(&self, p: &egui::Painter, well: Rect) {
        widgets::sunken(p, well, 5.0, t::INSET());
        let inner = well.shrink2(vec2(8.0, 0.0));
        let lead = match self.lead {
            LeadIn::None => "",
            LeadIn::Count => "Counting in before recording",
            LeadIn::Input if self.recording => "Waiting for input: the first note or sound starts recording",
            LeadIn::Input => "Waiting for input: the first note starts playback",
        };
        let (text, color) = if !self.status.is_empty() {
            (self.status.clone(), t::RECORD())
        } else if !self.notice.is_empty() {
            (self.notice.clone(), t::TEXT())
        } else if !lead.is_empty() {
            (lead.to_string(), t::ACCENT())
        } else if !self.hint_shown.is_empty() {
            (self.hint_shown.clone(), t::TEXT())
        } else {
            let secs = self.session.secs_at(self.transport.tick);
            (format!("{}:{:02}:{:02}", (secs / 60.0) as u32, (secs % 60.0) as u32, (secs.fract() * 100.0) as u32), t::TEXT_DIM())
        };
        widgets::label(p, inner, &text, 12.5, color);
    }

    /// The right-click menu of the count-in switch: how many bars it counts, the one chosen marked.
    /// Agents click an entry as `options.precount.menu.2Bars`.
    fn precount_menu(&mut self, resp: &egui::Response) {
        let chosen = self.session.record.precount_bars;
        let mut picked = None;
        resp.context_menu(|ui| {
            for (bars, label) in [(1, "1 bar"), (2, "2 bars"), (3, "3 bars"), (4, "4 bars")] {
                let row = widgets::MenuRow::new(label).mark(widgets::Mark::Radio(bars == chosen));
                if widgets::menu_entry(self, ui, "options.precount.menu", &widgets::menu_id(label), label, row, true) {
                    picked = Some(bars);
                }
            }
        });
        if let Some(bars) = picked {
            self.exec("options.precount", json!({"bars": bars}));
        }
    }

    /// The top bar, two rows read left to right. Row one: the project panel, the transport,
    /// tempo, the metronome and recording switches, the song position, the output monitor and
    /// the engine's load, undo and redo, quick actions, and the window buttons (custom chrome). Row
    /// two: the menus, master volume and pitch, the song position slider, typing keyboard and step edit,
    /// snap, the pattern selector, the window shortcuts and the hint bar. Its empty space drags
    /// the window.
    fn toolbar(&mut self, ui: &mut egui::Ui, rect: Rect) {
        self.focus.panel();
        let p = ui.painter().clone();
        let ctx = ui.ctx().clone();
        let (upper, lower) = rect.split_top_bottom_at_y(rect.top() + 41.0);
        // Flat: the upper row a step lighter than the lower, no gradient.
        p.rect_filled(upper, 0.0, widgets::tint(t::TOOLBAR(), 0.03));
        p.rect_filled(lower, 0.0, t::TOOLBAR());
        p.line_segment([upper.left_bottom() + vec2(0.0, 0.5), upper.right_bottom() + vec2(0.0, 0.5)], t::line(t::TOOLBAR_LINE()));
        p.line_segment([rect.left_bottom() - vec2(0.0, 1.0), rect.right_bottom() - vec2(0.0, 1.0)], egui::Stroke::new(2.0, t::TOOLBAR_LINE()));
        if self.chrome {
            // It says nothing of its own: the hint bar under the pointer keeps naming the project.
            self.register_in(ui, "window.titlebar", rect);
            // No stop for the keyboard: the bar does nothing a key could ask of it. Its empty part
            // moves the window, and a double-click there maximises it.
            craft_window::title_bar::empty_area(ui, rect);
        }
        let project = self.session.project.clone();
        let on = |app: &LoopcraftApp, id: &str| app.session.checked(id) == Some(true);
        // The window's own buttons keep the right end of the upper row.
        let (y1, y2, right) = (rect.top() + 3.0, rect.top() + 45.0, rect.right() - 4.0);
        let right_one = self.window_buttons(ui, rect) - 4.0;
        let panel = Rect::from_min_size(pos2(rect.left() + 4.0, y1 + 1.0), vec2(304.0, 36.0));
        self.project_panel(ui, &p, panel);

        // Row one: the groups by about what each takes, and the order they give way in when the
        // window is too narrow for all of them, the least needed first.
        const ROW_ONE: [(&str, f32); 8] = [
            ("transport", 130.0),
            ("tempo", 72.0),
            ("metronome", 195.0),
            ("position", 128.0),
            ("monitor", 292.0),
            ("monitor.graph", 20.0),
            ("history", 63.0),
            ("actions", 195.0),
        ];
        let order = ["monitor.graph", "monitor", "actions", "history", "metronome", "position"];
        let away = Row::away(&ROW_ONE, &order, right_one - panel.right());
        let mut row = Row::new(panel.right() + 2.0, y1, 38.0, right_one, away);
        if row.group(&p, "transport") {
            // PAT over SONG, play and stop in one capsule; record beside it.
            let capsule = row.slot(100.0, 0.0).shrink2(vec2(0.0, 1.0));
            widgets::sunken(&p, capsule, 5.0, t::INSET());
            let mode = Rect::from_min_size(capsule.min, vec2(35.0, capsule.height()));
            let play = Rect::from_min_max(pos2(mode.right(), capsule.top()), pos2(mode.right() + 31.0, capsule.bottom()));
            for x in [mode.right(), play.right()] {
                p.line_segment([pos2(x, capsule.top() + 7.0), pos2(x, capsule.bottom() - 7.0)], t::line(t::TOOLBAR_LINE()));
            }
            let resp = widgets::hit(self, ui, "transport.mode", mode, Sense::click(), "Pattern / song mode (L)");
            let song = self.session.song_mode;
            for (i, (text, lit)) in [("PAT", !song), ("SONG", song)].into_iter().enumerate() {
                let half = Rect::from_min_size(pos2(mode.left() + 3.0, mode.top() + 3.0 + 15.0 * i as f32), vec2(mode.width() - 6.0, 14.0));
                if lit {
                    widgets::lit(&p, half, 2.0, 0.0);
                }
                p.text(half.center(), Align2::CENTER_CENTER, text, t::font(10.5), if lit { t::TEXT_DARK() } else { t::TEXT_DIM() });
            }
            widgets::access(self, ui, resp.id, |node| node.set_value(if song { "Song" } else { "Pattern" }));
            if resp.clicked() {
                self.exec("transport.mode", json!({}));
            }
            let playing = self.transport.playing;
            let hint = widgets::shortcut_hint("Play", "transport.play");
            if widgets::bare_button(self, ui, "transport.play", play.shrink(3.0), Icon::Play, playing, t::TEXT(), &hint).clicked() {
                self.exec("transport.play", json!({}));
            }
            let stop = Rect::from_min_max(pos2(play.right(), capsule.top()), capsule.max).shrink(3.0);
            let resp = widgets::bare_button(self, ui, "transport.stop", stop, Icon::Stop, false, t::TEXT(), "Stop: right-click to remember the start position");
            if resp.clicked() {
                self.exec("transport.stop", json!({}));
            }
            let remember = on(self, "options.rememberStart");
            resp.context_menu(|ui| {
                let row = widgets::MenuRow::new("Remember start position").mark(widgets::Mark::Tick(remember));
                if widgets::menu_entry(self, ui, "transport.stop.menu", "rememberStart", "Remember start position", row, true) {
                    self.exec("options.rememberStart", json!({}));
                }
            });
            let recording = self.recording;
            let hint = "Record: typing-keyboard and MIDI notes go into the playing pattern; with Options > Record audio input, the input is recorded into the playlist in song mode";
            let record = row.slot(27.0, 0.0).shrink2(vec2(0.0, 5.0));
            if widgets::bare_button(self, ui, "transport.record", record, Icon::Record, recording, t::RECORD(), hint).clicked() {
                self.exec("transport.record", json!({}));
            }
        }
        if row.group(&p, "tempo") {
            let tempo = row.slot(tempo_width(&ctx), 0.0).shrink2(vec2(0.0, 2.0));
            let resp = widgets::hit(
                self,
                ui,
                "transport.tempo",
                tempo,
                Sense::click_and_drag(),
                "Tempo: drag or scroll wheel to change (Shift: fine), right-click for presets, half speed, tap tempo or automation",
            );
            widgets::sunken(&p, tempo, 5.0, t::INSET_DARK());
            // Whole beats large, the thousandths small, and a mark that it turns up and down.
            let (whole, fraction) = tempo_lettering(&ctx, project.tempo);
            let (at, after) = tempo_places(tempo, whole.size(), fraction.size());
            let clip = p.with_clip_rect(tempo);
            clip.galley(at.min, whole, t::ACCENT());
            clip.galley(after.min, fraction, t::ACCENT());
            for (y, up) in [(tempo.center().y - 4.0, true), (tempo.center().y + 4.0, false)] {
                let tip = if up { -2.0 } else { 2.0 };
                let x = tempo.right() - 5.0;
                p.add(egui::Shape::convex_polygon(vec![pos2(x - 2.5, y - tip), pos2(x + 2.5, y - tip), pos2(x, y + tip)], t::TEXT_DIM(), egui::Stroke::NONE));
            }
            let mut tempo_cmd: Option<(&'static str, Value)> = None;
            resp.context_menu(|ui| {
                let menu = "transport.tempo.menu";
                if widgets::menu_item(self, ui, menu, "tapTempo", "Tap tempo", true) {
                    tempo_cmd = Some(("view.tempoTapper", json!({})));
                }
                let half_label =
                    if self.session.half_speed_suspended().is_some() { "Half speed (suspended while audio recording is armed)" } else { "Half speed" };
                let half_row =
                    widgets::MenuRow::new(half_label).mark(self.session.checked("transport.halfSpeed").map_or(widgets::Mark::None, widgets::Mark::Tick));
                if widgets::menu_entry(self, ui, menu, "halfSpeed", half_label, half_row, true) {
                    tempo_cmd = Some(("transport.halfSpeed", json!({})));
                }
                for (label, command, params) in mixer::target_items(json!({"type": "tempo"})) {
                    if widgets::menu_item(self, ui, menu, &widgets::menu_id(label), label, true) {
                        tempo_cmd = Some((command, params));
                    }
                }
                ui.separator();
                let presets = widgets::sub_menu(ui, "Presets", |ui| {
                    for bpm in [70, 80, 90, 100, 110, 120, 128, 130, 140, 150, 160, 170, 174, 180, 190, 200, 210, 220] {
                        let label = format!("{bpm} BPM");
                        if widgets::menu_item(self, ui, menu, &format!("preset.{bpm}"), &label, true) {
                            tempo_cmd = Some(("transport.tempo", json!({"bpm": bpm})));
                        }
                    }
                });
                widgets::submenu(self, ui, "transport.tempo.menu.sub.presets", "Presets", &presets);
                if widgets::menu_item(self, ui, menu, "halve", "Halve tempo", true) {
                    tempo_cmd = Some(("transport.tempo", json!({"bpm": (project.tempo * 0.5).clamp(10.0, 522.0)})));
                }
                if widgets::menu_item(self, ui, menu, "double", "Double tempo", true) {
                    tempo_cmd = Some(("transport.tempo", json!({"bpm": (project.tempo * 2.0).clamp(10.0, 522.0)})));
                }
            });
            match tempo_cmd {
                // The tap is timed by `invoke`.
                Some(("view.tempoTapper", _)) => self.invoke("view.tempoTapper"),
                Some((command, params)) => drop(self.exec(command, params)),
                None => {}
            }
            widgets::access(self, ui, resp.id, |node| focus::slider(node, (project.tempo - 10.0) / 512.0, Some(format!("{:.3} BPM", project.tempo))));
            // Mouse wheel adjusts BPM by 1 per line notch (0.1 with Shift, reading x when egui maps Shift-scroll horizontally).
            if resp.hovered() {
                let line = ui.ctx().options(|o| o.input_options.line_scroll_speed).max(1.0);
                let notches: Vec<f32> = ui.input(|i| {
                    i.events
                        .iter()
                        .filter_map(|ev| match ev {
                            egui::Event::MouseWheel { unit, delta, modifiers, .. } => {
                                let shift = modifiers.shift;
                                let d = if shift && delta.y == 0.0 { delta.x } else { delta.y };
                                let turns = match unit {
                                    egui::MouseWheelUnit::Line => d,
                                    egui::MouseWheelUnit::Point => d / line,
                                    egui::MouseWheelUnit::Page => d * 3.0,
                                };
                                (turns != 0.0).then_some(turns * if shift { 0.1 } else { 1.0 })
                            }
                            _ => None,
                        })
                        .collect()
                });
                let mut bpm = project.tempo;
                for delta in notches {
                    bpm = (bpm + delta).clamp(10.0, 522.0);
                    self.exec("transport.tempo", json!({"bpm": bpm}));
                }
            }
            // An arrow key is a beat a minute.
            let nudged = self.focus.nudge(ui, &resp).and_then(focus::Nudge::pixels);
            if let Some(d) = widgets::drag_amount(ui, &resp, 1.0).or(nudged) {
                let key = self.drag_key("tempo");
                self.exec("transport.tempo", json!({"bpm": project.tempo + d * 0.5, "drag": key}));
            }
        }
        if row.group(&p, "metronome") {
            for (id, glyph, label) in [
                ("options.metronome", Icon::Metronome, "Metronome: right-click to choose the sound"),
                ("options.startOnInput", Icon::Hourglass, "Start on input: Play waits for the first note (or, recording, a sound)"),
                ("options.precount", Icon::Stopwatch, "Recording precount: bars are counted in before recording; right-click to choose how many"),
                ("options.blendNotes", Icon::Blend, "Blend recorded notes: a new take adds to the notes already there"),
                ("options.loopRecord", Icon::Loop, "Loop record: the pattern keeps looping while recording"),
                ("transport.panic", Icon::Panic, "Stop sound"),
            ] {
                let lit = on(self, id);
                let resp = widgets::icon_button(self, ui, id, row.key(), glyph, lit, t::KNOB_MARK(), &widgets::shortcut_hint(label, id));
                if resp.clicked() {
                    self.exec(id, json!({}));
                }
                if id == "options.metronome" {
                    resp.context_menu(|ui| {
                        let current = self.session.with_renderer(|r| r.click_sound);
                        for sound in loopcraft_audio::ClickSound::ALL {
                            let label = format!("{sound:?}");
                            let row = widgets::MenuRow::new(label.as_str()).mark(widgets::Mark::Radio(sound == current));
                            if widgets::menu_entry(self, ui, "options.metronome.menu", &label, &label, row, true) {
                                self.exec(id, json!({"sound": sound}));
                            }
                        }
                    });
                }
                if id == "options.precount" {
                    self.precount_menu(&resp);
                }
            }
        }
        if row.group(&p, "position") {
            // A place in the song goes by the signature in force there; one in a pattern by the project's own.
            let (tick, bars) = (self.transport.tick.max(0.0) as u32, project.bars());
            let metre = if self.session.song_mode { *bars.at(tick) } else { bars.base };
            let time = format!("{}:{:02}:{:02}", metre.bar_of(tick) + 1, metre.offset(tick) / STEP + 1, metre.offset(tick) % STEP);
            let clock = row.slot(128.0, 0.0).shrink2(vec2(0.0, 1.0));
            widgets::readout(self, ui, "transport.position", clock, "Position", &time, "Position: where the playhead is, as bar, step and tick");
            widgets::sunken(&p, clock, 5.0, t::INSET_DARK());
            let digits = t::ACCENT();
            p.with_clip_rect(clock).text(clock.right_center() + vec2(-9.0, 3.0), Align2::RIGHT_CENTER, &time, t::font(28.0), digits);
            p.text(clock.right_top() + vec2(-9.0, 2.0), Align2::RIGHT_TOP, "B:S:T", t::font(8.0), t::TEXT_DIM());
        }
        if row.group(&p, "monitor") {
            let graph = !row.away.contains(&"monitor.graph");
            let slots = [row.slot(86.0, 0.0), row.slot(77.0, 0.0), row.slot(if graph { 140.0 } else { 120.0 }, 0.0)];
            self.output_monitor(ui, &p, slots, graph);
        }
        if row.group(&p, "history") {
            for (id, glyph, enabled, label) in
                [("edit.undo", Icon::Undo, self.session.can_undo(), "Undo"), ("edit.redo", Icon::Redo, self.session.can_redo(), "Redo")]
            {
                let color = if enabled { t::KNOB_MARK() } else { t::TEXT_DIM().gamma_multiply(0.5) };
                if widgets::icon_button(self, ui, id, row.key(), glyph, false, color, &widgets::shortcut_hint(label, id)).clicked() {
                    self.exec(id, json!({}));
                }
            }
        }
        if row.group(&p, "actions") {
            for (id, glyph, label) in [
                ("edit.cut", Icon::Cut, "Cut the selected notes"),
                ("options.recordAudio", Icon::Mic, "Record audio input: recording takes the audio input into the playlist"),
                ("help.index", Icon::Help, "Help: the manual"),
                ("file.save", Icon::Save, "Save the project"),
                ("file.export", Icon::Export, "Export the song as a WAV file"),
                ("options.files", Icon::Info, "Project info and file settings"),
            ] {
                let lit = on(self, id);
                if widgets::icon_button(self, ui, id, row.key(), glyph, lit, t::KNOB_MARK(), &widgets::shortcut_hint(label, id)).clicked() {
                    match LINKS.iter().find(|link| link.0 == id) {
                        Some((.., url)) => ctx.open_url(egui::OpenUrl::new_tab(*url)),
                        None => self.invoke(id),
                    }
                }
            }
        }
        row.close(&p);

        // Row two: the menus, on a panel of their own as wide as their names.
        let face = t::font(t::BODY);
        let names: f32 = MENUS.iter().map(|menu| p.layout_no_wrap(menu.0.to_string(), face.clone(), t::TEXT()).size().x + 7.0).sum();
        let menus = Rect::from_min_size(pos2(rect.left() + 4.0, y2 + 1.0), vec2(names + 8.0, 32.0));
        widgets::raised(&p, menus, 5.0, t::WINDOW_TITLE(), false);
        let mut menu_ui = ui.new_child(egui::UiBuilder::new().max_rect(menus.shrink2(vec2(4.0, 4.0))));
        menu_ui.spacing_mut().button_padding.x = 3.0;
        menu_ui.spacing_mut().item_spacing.x = 1.0;
        self.menus(&mut menu_ui);
        const ROW_TWO: [(&str, f32); 7] =
            [("volume", 30.0), ("volume.pitch", 39.0), ("seek", 190.0), ("modes", 63.0), ("snap", 92.0), ("patterns", 170.0), ("windows", 195.0)];
        let away = Row::away(&ROW_TWO, &["seek", "modes", "volume.pitch", "volume"], right - menus.right() - 120.0);
        let mut row = Row::new(menus.right() + 2.0, y2, 33.0, right, away);
        if row.group(&p, "volume") {
            let level = mixer::gain_to_fader(project.mixer.first().map_or(1.0, |m| m.volume));
            if let Some(to) = widgets::knob(self, ui, "master.volume", row.slot(30.0, 0.0), level, 0.8, "Master volume") {
                let key = self.drag_key("master.volume");
                self.exec("mixer.set", json!({"insert": 0, "volume": mixer::fader_to_gain(to), "drag": key}));
            }
            widgets::access(self, ui, egui::Id::unique("master.volume"), |node| node.set_value(mixer::db_reading(mixer::fader_to_gain(level))));
            if !row.away.contains(&"volume.pitch") {
                self.master_pitch(ui, row.slot(36.0, 2.0));
            }
        }
        if row.group(&p, "seek") {
            let well = row.slot(190.0, 0.0);
            let len = if self.session.song_mode { project.song_len() } else { project.pattern_len(self.session.pattern) }.max(1) as f32;
            let at = (self.transport.tick as f32 / len).clamp(0.0, 1.0);
            let resp = widgets::hit(self, ui, "transport.seek", well, Sense::click_and_drag(), "Song position: drag or click to move the playhead");
            let track = Rect::from_center_size(well.center(), vec2(well.width() - 12.0, 2.0));
            p.rect_filled(track, 1.0, t::TOOLBAR_LINE());
            p.rect_filled(track.with_max_x(track.left() + track.width() * at), 1.0, t::ACCENT().gamma_multiply(0.6));
            let thumb = Rect::from_center_size(pos2(track.left() + track.width() * at, track.center().y), vec2(7.0, 15.0));
            widgets::raised(&p, thumb, 2.0, widgets::mix(t::BUTTON(), t::HAIRLINE(), widgets::hover(&p, &resp)), resp.dragged());
            widgets::access(self, ui, resp.id, |node| focus::slider(node, at, None));
            let to = match self.focus.nudge(ui, &resp) {
                Some(nudge) => Some(nudge.of(at, 0.0)),
                None => resp.interact_pointer_pos().filter(|_| resp.dragged() || resp.clicked()).map(|ptr| (ptr.x - track.left()) / track.width()),
            };
            if let Some(to) = to {
                self.exec("transport.seek", json!({"tick": (to.clamp(0.0, 1.0) * len) as u32}));
            }
        }
        if row.group(&p, "modes") {
            for (id, glyph, label) in [
                ("options.typingKeyboard", Icon::Keyboard, "Typing keyboard to piano"),
                ("options.stepEdit", Icon::StepEdit, "Step edit: notes played while recording is armed go in at the cursor, which steps on"),
            ] {
                let lit = on(self, id);
                if widgets::icon_button(self, ui, id, row.key(), glyph, lit, t::KNOB_MARK(), &widgets::shortcut_hint(label, id)).clicked() {
                    self.exec(id, json!({}));
                }
            }
        }
        if row.group(&p, "snap") {
            let magnet = row.slot(18.0, 0.0);
            let snap_rect = Rect::from_min_size(pos2(row.slot(68.0, 0.0).left(), y2 + 5.5), vec2(68.0, 22.0));
            let resp = widgets::hit(self, ui, "snap", magnet.union(snap_rect), Sense::click(), "Snap: what edits align to. Click for the next setting");
            let near = widgets::hover(&p, &resp);
            widgets::icon(&p, Icon::Magnet, Rect::from_center_size(magnet.center(), egui::Vec2::splat(15.0)), widgets::mix(t::TEXT_DIM(), t::TEXT(), near));
            widgets::sunken(&p, snap_rect, 3.0, t::INSET());
            let snap = self.session.view.snap;
            widgets::label(&p, snap_rect.shrink2(vec2(7.0, 0.0)), snap.label(), 13.0, t::TEXT());
            widgets::caret(&p, snap_rect.right_center() - vec2(9.0, 0.0), widgets::mix(t::TEXT_DIM(), t::ACCENT(), near));
            widgets::access(self, ui, resp.id, |node| node.set_value(snap.label()));
            if resp.clicked() {
                self.session.view.snap = snap.next();
            }
        }
        if row.group(&p, "patterns") {
            if widgets::bare_button(self, ui, "pattern.prev", row.slot(14.0, 0.0), Icon::Left, false, t::TEXT_DIM(), "Previous pattern").clicked() {
                self.exec("pattern.select", json!({"delta": -1}));
            }
            let name = row.slot(104.0, 0.0).shrink2(vec2(0.0, 1.0));
            let hint = "Pattern selector: click to pick. In the list, drag a pattern to another place, right-click it for more";
            let resp = widgets::hit(self, ui, "pattern.picker", name, Sense::click(), hint);
            widgets::sunken(&p, name, 5.0, widgets::mix(t::INSET_DARK(), t::HAIRLINE(), 0.25 * widgets::hover(&p, &resp)));
            let label = project.patterns.get(self.session.pattern).map_or("", |pat| pat.name.as_str());
            p.with_clip_rect(name.shrink2(vec2(6.0, 0.0))).text(name.right_center() - vec2(9.0, 0.0), Align2::RIGHT_CENTER, label, t::display(21.0), t::TEXT());
            widgets::access(self, ui, resp.id, |node| {
                node.set_role(egui::accesskit::Role::ComboBox);
                node.set_value(label);
            });
            patterns::picker(self, &resp);
            if widgets::bare_button(self, ui, "pattern.next", row.slot(14.0, 0.0), Icon::Right, false, t::TEXT_DIM(), "Next pattern").clicked() {
                self.exec("pattern.select", json!({"delta": 1}));
            }
            let hint = widgets::shortcut_hint("New pattern", "pattern.add");
            if widgets::bare_button(self, ui, "pattern.add", row.slot(20.0, 0.0), Icon::Plus, false, t::TEXT(), &hint).clicked() {
                self.exec("pattern.add", json!({}));
            }
        }
        if row.group(&p, "windows") {
            let v = self.session.view.clone();
            for (id, glyph, open, label) in [
                ("view.playlist", Icon::Playlist, v.playlist, "View playlist"),
                ("view.pianoRoll", Icon::PianoRoll, v.piano_roll, "View piano roll"),
                ("view.channelRack", Icon::Rack, v.channel_rack, "View channel rack"),
                ("view.mixer", Icon::Mixer, v.mixer, "View mixer"),
                ("view.browser", Icon::Browser, v.browser, "View browser"),
                ("view.pluginPicker", Icon::Plug, v.tools.picker.is_some(), "Plugin picker"),
            ] {
                // An open window lights its key's glyph, not the key: there are often several.
                let glyph_color = if open { t::ACCENT() } else { t::KNOB_MARK() };
                let resp = widgets::icon_button(self, ui, id, row.key(), glyph, false, glyph_color, &widgets::shortcut_hint(label, id));
                widgets::access(self, ui, resp.id, |node| node.set_toggled(open.into()));
                if resp.clicked() {
                    self.invoke(id);
                }
            }
        }
        row.close(&p);
        let well = Rect::from_min_max(pos2(row.x + 7.0, y2 + 1.0), pos2(right, y2 + 33.0));
        if well.width() > 60.0 {
            self.hint_bar(&p, well);
            if !self.status.is_empty() {
                ui.interact(well, egui::Id::unique("hint.status"), Sense::hover()).on_hover_text(&self.status);
            }
        }
    }

    /// The output monitor: the scope, the master's peaks, and the engine's load well (with its
    /// graph when `graph`).
    fn output_monitor(&mut self, ui: &egui::Ui, p: &egui::Painter, [scope, peaks, load]: [Rect; 3], graph: bool) {
        let scope = scope.shrink2(vec2(0.0, 2.5));
        widgets::sunken(p, scope, 5.0, t::INSET_DARK());
        let n = self.heard.scope.len().max(2) as f32;
        let at = |(i, s): (usize, &f32)| {
            pos2(scope.left() + 4.0 + (scope.width() - 8.0) * i as f32 / n, scope.center().y - s.clamp(-1.0, 1.0) * (scope.height() / 2.0 - 3.0))
        };
        let trace: Vec<egui::Pos2> = self.heard.scope.iter().enumerate().map(at).collect();
        if trace.len() > 1 {
            p.with_clip_rect(scope).add(egui::Shape::line(trace, egui::Stroke::new(1.2, t::LED())));
        } else {
            p.line_segment([scope.left_center() + vec2(4.0, 0.0), scope.right_center() - vec2(4.0, 0.0)], egui::Stroke::new(1.2, t::LED().gamma_multiply(0.6)));
        }
        // Left over right, each as long as its peak reads on the meters' scale.
        let peaks = peaks.shrink2(vec2(0.0, 7.5));
        widgets::sunken(p, peaks, 4.0, t::INSET_DARK());
        for (i, level) in self.meters.first().copied().unwrap_or_default().into_iter().enumerate() {
            let frac = widgets::meter_frac(20.0 * level.max(1e-6).log10());
            let lane = Rect::from_min_size(peaks.min + vec2(4.0, 4.0 + 8.0 * i as f32), vec2((peaks.width() - 8.0) * frac, 4.0));
            if frac > 0.0 {
                p.rect_filled(lane, 1.0, if frac > 0.89 { t::RECORD() } else { t::METER_LOW() });
            }
        }
        self.load_well(ui, p, load.shrink2(vec2(0.0, 2.5)), graph);
    }

    /// A panel's body, and its tools in its title bar (`ui` has both: the bar is its top, the
    /// room for tools in it `self.dock.bar`).
    fn show_panel(&mut self, panel: Panel, ui: &mut egui::Ui) {
        let whole = ui.max_rect();
        let body = whole.with_min_y(self.dock.bar.bottom());
        let below = |ui: &mut egui::Ui| ui.new_child(egui::UiBuilder::new().max_rect(body).id_salt("body"));
        match panel {
            // These two lay out their tool strips themselves: the piano roll's wraps under the bar.
            Panel::Playlist => playlist::show(self, ui),
            Panel::PianoRoll => {
                piano::show(self, ui);
                // What the roll did to the notes itself, it has brought its selection in line with.
                self.piano.held.keep(&self.session.project);
            }
            Panel::Mixer => mixer::show(self, &mut below(ui)),
            Panel::Rack => {
                rack::tools(self, ui);
                let mut ui = below(ui);
                ui.set_clip_rect(body.intersect(ui.clip_rect()));
                ui.painter().rect_filled(body, 0.0, t::RACK());
                egui::ScrollArea::both().id_salt("rack.scroll").auto_shrink(false).show(&mut ui, |ui| rack::show(self, ui));
            }
        }
    }

    fn panel_open(&mut self, panel: Panel) -> &mut bool {
        let v = &mut self.session.view;
        match panel {
            Panel::Playlist => &mut v.playlist,
            Panel::PianoRoll => &mut v.piano_roll,
            Panel::Rack => &mut v.channel_rack,
            Panel::Mixer => &mut v.mixer,
        }
    }

    /// Whether `panel` floats over the desk (when it is open) instead of sitting docked in it.
    pub(crate) fn floating(&mut self, panel: Panel) -> &mut bool {
        let floating = &mut self.session.view.floating;
        match panel {
            Panel::Playlist => &mut floating.playlist,
            Panel::PianoRoll => &mut floating.piano_roll,
            Panel::Rack => &mut floating.channel_rack,
            Panel::Mixer => &mut floating.mixer,
        }
    }

    /// What a panel's title says after its name: where in the project it is (the arrangement the
    /// playlist shows and the pattern it places, the channel the piano roll edits), each part
    /// followed by a chevron.
    fn crumbs(&self, panel: Panel) -> Vec<String> {
        let project = &self.session.project;
        let pattern = project.patterns.get(self.session.pattern).map_or(String::new(), |pat| pat.name.clone());
        let channel = project.channels.get(self.session.channel).map_or(String::new(), |ch| ch.name.clone());
        match panel {
            Panel::Playlist => {
                let arrangement = project.arrangements.get(project.arrangement).map_or("", |a| a.name.as_str());
                vec![format!("{} \u{2013} {arrangement}", panel.title()), pattern]
            }
            Panel::PianoRoll => vec![format!("{} \u{2013} {channel}", panel.title())],
            Panel::Rack | Panel::Mixer => vec![panel.title().to_string()],
        }
    }

    /// A panel, docked or floating, in `rect`: its title bar (the panel's own tools, its title
    /// and tabs, its window keys) over its `body` (none while it is folded). Returns whether its
    /// title was double-clicked.
    fn panel(&mut self, ui: &mut egui::Ui, rect: Rect, tabs: &[Panel], active: Panel, body: bool) -> bool {
        self.focus.panel();
        // Ctrl+F6 lands on the tab that is shown, not on the first of them nor on the tools before it.
        let entered = self.focus.take_entry();
        let header = Rect::from_min_size(rect.min, vec2(rect.width(), active.header_h()));
        let p = ui.painter().with_clip_rect(header);
        p.rect_filled(header, egui::CornerRadius { nw: 3, ne: 3, sw: 0, se: 0 }, t::WINDOW_TITLE());
        p.line_segment([header.left_bottom() - vec2(0.0, 0.5), header.right_bottom() - vec2(0.0, 0.5)], t::line(t::BORDER()));
        // The tools go between the left end and the window keys, leaving the title room for the
        // names of the tabs.
        let names: f32 = tabs.iter().map(|tab| p.layout_no_wrap(tab.title().to_string(), t::display(t::TITLE), t::TEXT()).size().x + 18.0).sum();
        let keys = if self.session.view.layout == Layout::Windows { 66.0 } else { 46.0 };
        self.dock.bar = Rect::from_min_max(header.min + vec2(6.0, 0.0), pos2(header.right() - keys, header.bottom()));
        self.dock.title_min = names;
        // The title is laid out first, where the tools left it room the frame before: to the
        // keyboard the tab comes first, then the window keys, the tools and the body.
        let bar = self.dock.bar;
        let kept = egui::Id::unique(("panel.title", active.id()));
        let (left, right) = ui.ctx().data(|d| d.get_temp::<(f32, f32)>(kept)).unwrap_or_default();
        self.dock.tools_end(bar.left() + left, bar.right() - right);
        let flip = self.panel_title(ui, header, tabs, active, entered);
        self.dock.tools_end(bar.left(), bar.right());
        let mut child = ui.new_child(egui::UiBuilder::new().max_rect(if body { rect } else { header }).id_salt(("dock", active.id())));
        child.set_clip_rect(child.max_rect().intersect(ui.clip_rect()));
        self.show_panel(active, &mut child);
        let room = (self.dock.title.left() - bar.left(), bar.right() - self.dock.title.right());
        if room != (left, right) {
            ui.ctx().data_mut(|d| d.insert_temp(kept, room));
            ui.ctx().request_repaint();
        }
        flip
    }

    /// The title bar's lettering and keys: the tab of each panel docked here (the one in front
    /// first, with where it is as a trail of chevrons), then the window keys: in the windows
    /// layout minimise, maximise or float, and close; tiled, float or dock, and close. Returns
    /// whether the title was double-clicked.
    fn panel_title(&mut self, ui: &egui::Ui, header: Rect, tabs: &[Panel], active: Panel, entered: bool) -> bool {
        let mut flip = false;
        let room = self.dock.title.intersect(header);
        let p = ui.painter().with_clip_rect(room);
        let mut x = room.left() + 8.0;
        // The one in front first, with its trail; the others after it.
        for &tab in std::iter::once(&active).chain(tabs.iter().filter(|tab| **tab != active)) {
            let front = tab == active;
            let parts = if front { self.crumbs(tab) } else { vec![tab.title().to_string()] };
            // Leave the other editor's tab visible when the active editor has a long title.
            let mut tab_room = room;
            if front && tabs.len() > 1 {
                let name = p.layout_no_wrap(tab.title().to_string(), t::display(t::TITLE), t::TEXT()).size().x;
                tab_room.max.x -= self.dock.title_min - name - 18.0;
            }
            let p = p.with_clip_rect(tab_room);
            let start = x;
            for part in &parts {
                let galley = p.layout_no_wrap(part.clone(), t::display(t::TITLE), if front { t::TEXT() } else { t::TEXT_DIM() });
                let width = galley.size().x;
                p.galley(pos2(x, header.center().y - galley.size().y / 2.0), galley, t::TEXT());
                x += width;
                if front && tab != Panel::Rack && tab != Panel::Mixer {
                    let c = pos2(x + 10.0, header.center().y);
                    p.add(egui::Shape::line(vec![c + vec2(-2.0, -4.0), c + vec2(2.0, 0.0), c + vec2(-2.0, 4.0)], egui::Stroke::new(1.3, t::TEXT_DIM())));
                    x += 20.0;
                } else {
                    x += 6.0;
                }
            }
            x = x.min(tab_room.right()).max(start);
            let r = Rect::from_x_y_ranges(start - 4.0..=(x - 2.0).max(start + widgets::MIN_HIT - 4.0), header.y_range());
            let hint = if tabs.len() > 1 {
                "Show this window in front of the others docked with it"
            } else {
                "Drag the window's edges to resize it; float or close it at the right"
            };
            let resp = widgets::hit(self, ui, &format!("panel.{}.tab", tab.id()), r, Sense::click(), hint);
            widgets::access(self, ui, resp.id, |node| {
                node.set_role(egui::accesskit::Role::Tab);
                node.set_label(tab.title());
                node.set_selected(front);
            });
            if entered && front {
                resp.request_focus();
            }
            if tabs.len() > 1 && front {
                p.line_segment([r.left_bottom() + vec2(3.0, -1.5), r.right_bottom() + vec2(-3.0, -1.5)], egui::Stroke::new(2.0, t::ACCENT()));
            }
            if resp.clicked() {
                self.dock.top_tab = tab;
            }
            flip |= resp.double_clicked() && front;
            x += 10.0;
        }
        let p = ui.painter().with_clip_rect(header);
        let floating = *self.floating(active);
        let windows = self.session.view.layout == Layout::Windows;
        let float = match (windows, floating) {
            (true, true) => "Maximise this window in the workspace",
            (false, true) => "Dock this window",
            (_, false) => "Float this window",
        };
        let keys = [("close", "Close this window"), ("float", float), ("minimize", "Minimise this window to its title bar, or restore it")];
        for (i, (what, hint)) in keys.into_iter().take(if windows { 3 } else { 2 }).enumerate() {
            // The marks are small; what answers to the pointer is all the room there is between them.
            let r = Rect::from_center_size(pos2(header.right() - 13.0 - 20.0 * i as f32, header.center().y), egui::Vec2::splat(widgets::MIN_HIT));
            let resp = widgets::hit(self, ui, &format!("panel.{}.{what}", active.id()), r, Sense::click(), hint);
            widgets::access(self, ui, resp.id, |node| node.set_label(format!("{} {}", hint.trim_end_matches(" this window"), active.title())));
            let stroke = egui::Stroke::new(1.3, if resp.hovered() { t::TEXT() } else { t::TEXT_DIM() });
            let c = r.center();
            if i == 2 {
                p.line_segment([c + vec2(-4.0, 0.0), c + vec2(4.0, 0.0)], stroke);
                if resp.clicked() {
                    let folded = &mut self.win_frame(active).minimised;
                    *folded = !*folded;
                }
            } else if i == 0 {
                p.line_segment([c + vec2(-4.0, -4.0), c + vec2(4.0, 4.0)], stroke);
                p.line_segment([c + vec2(-4.0, 4.0), c + vec2(4.0, -4.0)], stroke);
                if resp.clicked() {
                    *self.panel_open(active) = false;
                }
            } else {
                p.rect_stroke(Rect::from_center_size(c + vec2(1.5, -1.5), vec2(7.0, 7.0)), 1.0, stroke, egui::StrokeKind::Middle);
                p.rect_stroke(Rect::from_center_size(c + vec2(-1.5, 1.5), vec2(7.0, 7.0)), 1.0, stroke, egui::StrokeKind::Middle);
                if resp.clicked() {
                    *self.floating(active) = !floating;
                    self.win_frame(active).minimised = false;
                }
            }
        }
        flip
    }

    /// A docked panel: frame, title bar and body laid into `rect`, so it follows the window size.
    fn docked(&mut self, ui: &mut egui::Ui, rect: Rect, tabs: &[Panel], active: Panel) {
        let radius = t::RADIUS;
        ui.painter().rect_filled(rect, radius, t::WINDOW());
        let mut framed = ui.new_child(egui::UiBuilder::new().max_rect(rect));
        // The corners are the frame's: what is drawn inside keeps to them.
        framed.set_clip_rect(rect.shrink(1.0).intersect(ui.clip_rect()));
        self.panel(&mut framed, rect.shrink(1.0), tabs, active, true);
        ui.painter().rect_stroke(rect, radius, t::line(t::BORDER()), egui::StrokeKind::Inside);
    }

    /// The tiled layout: the playlist (and piano roll, as tabs) filling the left, the channel rack
    /// over the mixer in a column on the right, each following the app window as it resizes. The
    /// divider between them drags the column wider or narrower. A window that floats is left to
    /// [`Self::window`].
    fn tiled(&mut self, ui: &mut egui::Ui, ws: Rect, open: impl Fn(Panel) -> bool) {
        // A window that was just opened comes to the front of its tab group.
        if open(Panel::PianoRoll) && !self.dock.was_open[Panel::PianoRoll as usize] {
            self.dock.top_tab = Panel::PianoRoll;
        } else if open(Panel::Playlist) && !self.dock.was_open[Panel::Playlist as usize] {
            self.dock.top_tab = Panel::Playlist;
        }
        for p in Panel::ALL {
            self.dock.was_open[p as usize] = open(p);
        }
        let floating = Panel::ALL.map(|p| *self.floating(p));
        let docked = |p: Panel| open(p) && !floating[p as usize];
        let (rack, mixer) = (docked(Panel::Rack), docked(Panel::Mixer));
        let main: Vec<Panel> = [Panel::Playlist, Panel::PianoRoll].into_iter().filter(|p| docked(*p)).collect();

        const GAP: f32 = 4.0;
        let area = ws.shrink(GAP);
        let (mut side, mut rest) = (None, None);
        match (rack || mixer, !main.is_empty()) {
            (true, true) => {
                let width = self.dock.side_width.clamp(260.0, (area.width() - 320.0).max(260.0));
                let (left, _) = area.split_left_right_at_x(area.right() - width - GAP);
                let handle = Rect::from_min_max(pos2(left.right(), area.top()), pos2(left.right() + GAP, area.bottom()));
                let resp = widgets::hit(self, ui, "dock.split", handle, Sense::drag(), "Drag to resize the panels");
                if resp.hovered() || resp.dragged() {
                    ui.ctx().set_cursor_icon(egui::CursorIcon::ResizeHorizontal);
                    ui.painter().rect_filled(handle.shrink2(vec2(1.0, 0.0)), 1.0, t::ACCENT().gamma_multiply(0.6));
                }
                if resp.dragged() {
                    self.dock.side_width = width - resp.drag_delta().x;
                }
                (rest, side) = (Some(left), Some(Rect::from_min_max(pos2(handle.right(), area.top()), area.max)));
            }
            (true, false) => side = Some(area),
            (false, true) => rest = Some(area),
            (false, false) => {}
        }
        if let Some(side) = side {
            match (rack, mixer) {
                (true, true) => {
                    // The rack takes the height its channels need, up to 55% of the column.
                    let wanted = rack::height(&self.session, ui.ctx()) + Panel::Rack.header_h();
                    let (top, bottom) = side.split_top_bottom_at_y(side.top() + wanted.min(side.height() * 0.55));
                    self.docked(ui, top, &[Panel::Rack], Panel::Rack);
                    self.docked(ui, Rect::from_min_max(bottom.min + vec2(0.0, GAP), bottom.max), &[Panel::Mixer], Panel::Mixer);
                }
                (true, false) => self.docked(ui, side, &[Panel::Rack], Panel::Rack),
                _ => self.docked(ui, side, &[Panel::Mixer], Panel::Mixer),
            }
        }
        if let Some(rest) = rest {
            let active = if main.contains(&self.dock.top_tab) { self.dock.top_tab } else { main.first().copied().unwrap_or(Panel::Playlist) };
            self.docked(ui, rest, &main, active);
        }
    }

    /// Where a floating window's rect may go in the workspace `ws`: its left edge in it and at
    /// least 100 points of it in sight at the right, its top in it and 30 points above the foot.
    fn held(rect: Rect, ws: Rect) -> Rect {
        let x = rect.left().clamp(ws.left(), (ws.right() - 100.0).max(ws.left()));
        let y = rect.top().clamp(ws.top(), (ws.bottom() - 30.0).max(ws.top()));
        Rect::from_min_size(pos2(x, y), rect.size())
    }

    /// Opens the workspace window of `panel` (unfolded) and brings it to the front.
    pub(crate) fn show_window(&mut self, panel: Panel) {
        *self.panel_open(panel) = true;
        self.win_frame(panel).minimised = false;
        self.dock.raise = Some(panel);
        self.dock.bring_forward(panel);
        if panel == Panel::PianoRoll || panel == Panel::Playlist {
            self.dock.top_tab = panel;
        }
    }

    /// The frame of a workspace window: where it floats and whether it is folded.
    pub(crate) fn win_frame(&mut self, panel: Panel) -> &mut views::Frame {
        let frames = &mut self.session.view.frames;
        match panel {
            Panel::Playlist => &mut frames.playlist,
            Panel::PianoRoll => &mut frames.piano_roll,
            Panel::Rack => &mut frames.channel_rack,
            Panel::Mixer => &mut frames.mixer,
        }
    }

    /// A workspace window over the workspace `ws`: `maximised` it fills it (no frame, no edges),
    /// else it floats where it was left, framed. Minimised, it is folded to its title bar in
    /// place. Only its title bar drags it, and a double-click there maximises it or lets it float
    /// again; its edges and corners resize it. A press anywhere in it brings it to the front.
    fn window(&mut self, ctx: &egui::Context, ws: Rect, panel: Panel, maximised: bool) {
        let frame = *self.win_frame(panel);
        // Where it starts out, in a workspace smaller than that of a 1920 by 1080 window, in
        // proportion; and never larger than the workspace.
        let k = (ws.size() / vec2(1711.0, 997.0)).min(egui::Vec2::splat(1.0));
        let home = panel.home();
        let home = Rect::from_min_size(ws.min + home.min.to_vec2() * k, panel.fit(home.size() * k));
        let kept = frame.rect.map_or(home, |[x, y, w, h]| Rect::from_min_size(ws.min + vec2(x, y), vec2(w, h)));
        let floated = Self::held(Rect::from_min_size(kept.min, kept.size().min(ws.size()).max(egui::Vec2::splat(GRIP * 8.0))), ws);
        let inset = if maximised { egui::Margin::ZERO } else { FRAME };
        let bar = f32::from(inset.top) + panel.header_h();
        let mut rect = if maximised { ws } else { floated };
        if frame.minimised {
            rect.set_height(bar + f32::from(inset.bottom).min(2.0));
        }
        let grip = if maximised || frame.minimised { 0.0 } else { GRIP };
        let layer = panel.layer();
        if self.dock.raise == Some(panel) {
            ctx.move_to_top(layer);
        }
        let mut moved: Option<Rect> = None;
        let mut flip = false;
        egui::Area::new(layer.id).order(egui::Order::Middle).fixed_pos(rect.min - egui::Vec2::splat(grip)).constrain(false).show(ctx, |ui| {
            let (outer, _) = ui.allocate_exact_size(rect.size() + egui::Vec2::splat(2.0 * grip), Sense::hover());
            let rect = outer.shrink(grip);
            self.window_bounds.push((layer.id, rect));
            if let Some(at) = ui.input(|i| i.pointer.any_pressed().then_some(i.pointer.interact_pos()).flatten())
                && ctx.layer_id_at(at) == Some(layer)
            {
                self.dock.bring_forward(panel);
            }
            let radius = if maximised { 0.0 } else { t::RADIUS_PANEL };
            if !maximised {
                ui.painter().add(ui.style().visuals.window_shadow.as_shape(rect, radius));
            }
            ui.painter().rect_filled(rect, radius, if maximised { t::WINDOW() } else { t::WINDOW_TITLE() });
            // The title bar takes the drag and the double-click; the keys on it take their clicks.
            let strip = Rect::from_min_size(rect.min, vec2(rect.width(), bar));
            let id = format!("panel.{}.titlebar", panel.id());
            self.register_in(ui, &id, strip);
            let grab = ui.interact(strip, egui::Id::unique(&id), Sense::click_and_drag());
            let foot = if frame.minimised { 0.0 } else { f32::from(inset.bottom) };
            let inner = Rect::from_min_max(rect.min + vec2(f32::from(inset.left), f32::from(inset.top)), rect.max - vec2(f32::from(inset.right), foot));
            let mut child = ui.new_child(egui::UiBuilder::new().max_rect(inner).id_salt(("window", panel.id())));
            child.set_clip_rect(inner.intersect(ui.clip_rect()));
            flip = self.panel(&mut child, inner, &[panel], panel, !frame.minimised) || grab.double_clicked();
            if !maximised {
                ui.painter().rect_stroke(rect, radius, t::line(t::BORDER()), egui::StrokeKind::Inside);
            }
            if grab.dragged() && !maximised && !flip {
                moved = Some(floated.translate(grab.drag_delta()));
            }
            if grip > 0.0 {
                moved = self.edges(ui, panel, rect).or(moved);
            }
        });
        if flip {
            *self.floating(panel) = maximised;
            self.win_frame(panel).minimised = false;
        }
        if let Some(to) = moved {
            let to = Self::held(to, ws).translate(-ws.min.to_vec2());
            self.win_frame(panel).rect = Some([to.left(), to.top(), to.width(), to.height()]);
        }
    }

    /// The edges and corners of a floating window, which resize it: its new rect while one is
    /// dragged. Each edge answers a little outside the window and a little inside; the one
    /// opposite stays put. A window is no smaller than its panel allows, and the channel rack
    /// takes whole steps and rows.
    fn edges(&mut self, ui: &egui::Ui, panel: Panel, rect: Rect) -> Option<Rect> {
        use egui::CursorIcon as C;
        const IN: f32 = 2.0;
        const CORNER: f32 = 8.0;
        // Which edges a zone moves (left, top, right, bottom), and its pointer.
        let zones = [
            ("w", [true, false, false, false], C::ResizeHorizontal),
            ("e", [false, false, true, false], C::ResizeHorizontal),
            ("n", [false, true, false, false], C::ResizeVertical),
            ("s", [false, false, false, true], C::ResizeVertical),
            ("nw", [true, true, false, false], C::ResizeNwSe),
            ("se", [false, false, true, true], C::ResizeNwSe),
            ("ne", [false, true, true, false], C::ResizeNeSw),
            ("sw", [true, false, false, true], C::ResizeNeSw),
        ];
        let mut resized = None;
        for (name, [left, top, right, bottom], cursor) in zones {
            let reach = if name.len() == 2 { CORNER } else { IN };
            let span = |lo: bool, hi: bool, a: f32, b: f32| match (lo, hi) {
                (true, _) => a - GRIP..=a + reach,
                (_, true) => b - reach..=b + GRIP,
                _ => a + CORNER..=b - CORNER,
            };
            let zone = Rect::from_x_y_ranges(span(left, right, rect.left(), rect.right()), span(top, bottom, rect.top(), rect.bottom()));
            let resp = ui.interact(zone, egui::Id::unique(("window.edge", panel.id(), name)), Sense::drag());
            if resp.hovered() || resp.dragged() {
                ui.ctx().set_cursor_icon(cursor);
            }
            if resp.dragged() {
                let d = resp.drag_delta();
                let mut to = rect;
                (to.min.x, to.min.y) = (to.min.x + if left { d.x } else { 0.0 }, to.min.y + if top { d.y } else { 0.0 });
                (to.max.x, to.max.y) = (to.max.x + if right { d.x } else { 0.0 }, to.max.y + if bottom { d.y } else { 0.0 });
                let size = panel.fit(to.size());
                // The edge that moved gives way; the one opposite stays where it was.
                if left {
                    to.min.x = to.max.x - size.x;
                } else {
                    to.max.x = to.min.x + size.x;
                }
                if top {
                    to.min.y = to.max.y - size.y;
                } else {
                    to.max.y = to.min.y + size.y;
                }
                resized = Some(to);
            }
        }
        resized
    }

    /// The workspace windows in the layout the view asks for (see [`Layout`]), then the tool
    /// windows over them.
    fn windows(&mut self, ui: &mut egui::Ui, ws: Rect) {
        let ctx = ui.ctx().clone();
        let view = self.session.view.clone();
        let open = |p: Panel| match p {
            Panel::Playlist => view.playlist,
            Panel::PianoRoll => view.piano_roll,
            Panel::Rack => view.channel_rack,
            Panel::Mixer => view.mixer,
        };
        let tiled = view.layout == Layout::Tiled;
        // (As the frame began: a window floated or docked this frame moves in the next.)
        let floating = Panel::ALL.map(|p| *self.floating(p));
        if tiled {
            self.tiled(ui, ws, open);
        }
        // The windows that are open, back to front: one just opened comes to the front.
        self.dock.order.retain(|p| open(*p));
        let opened: Vec<Panel> = Panel::ALL.into_iter().filter(|p| open(*p) && !self.dock.order.contains(p)).collect();
        self.dock.order.extend(opened);
        for panel in [Panel::Playlist, Panel::Mixer, Panel::PianoRoll, Panel::Rack] {
            if open(panel) && (!tiled || floating[panel as usize]) {
                self.window(&ctx, ws, panel, !tiled && !floating[panel as usize]);
            }
        }
        self.dock.raise = None;

        let frame = egui::Frame::new()
            .fill(t::WINDOW())
            .stroke(t::line(t::BORDER()))
            .corner_radius(t::RADIUS_PANEL as u8)
            .shadow(ctx.global_style().visuals.window_shadow);
        plugin::show_windows(self, &ctx, ws, frame);
        // Plugin editors use an egui Window with no outer frame margin.
        ctx.memory(|m| {
            for target in &self.plugin_windows {
                let id = plugin::window_id(*target);
                if let Some(rect) = m.area_rect(id) {
                    self.window_bounds.push((id, rect));
                }
            }
        });
        settings::show(self, &ctx, ws, frame);
        export::show(self, &ctx, ws, frame);
        midiimport::show(self, &ctx, ws, frame);
        pickers::show(self, &ctx, ws, frame);
        workspace::show(self, &ctx, ws, frame);
        controllers::show(self, &ctx, ws, frame);
        surface::show(self, &ctx, ws, frame);
        composer::show(self, &ctx, ws, frame);
        pianotools::show(self, &ctx, ws, frame);
        audioedit::show(self, &ctx, ws, frame);
        autoedit::show(self, &ctx, ws, frame);
        welcome::show(self, &ctx, ws, frame);
        jobs::show(self, &ctx, ws);
        perform::show(self, &ctx, ws, frame);
    }

    fn frame(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();
        // Before anything is drawn: the theme's high contrast, reduce motion and scale as the
        // preferences and the system's settings have them now. The workspace is first drawn once
        // the system's first answer is in (or has been waited for a moment), and at the scale it
        // brings: one that arrives in a pass takes from the next, which this pass was not
        // measured for.
        let rescaled = settings::follow(self, &ctx, false);
        if settings::hold_workspace(self, &ctx, rescaled) {
            return;
        }
        self.record_pass();
        self.keyboards(&ctx);
        self.midi_output();
        self.record_audio();
        let full = ui.max_rect();
        let (bar, mut ws) = full.split_top_bottom_at_y(full.top() + t::TOOLBAR_H);
        workspace::desk(ui.painter(), ws);
        // First, as it is the first thing read: the keyboard walks the controls in the order they are laid out.
        self.toolbar(ui, bar);
        if self.session.view.browser {
            // The browser, then its splitter: 6 points with a dark line down its right side.
            let width = self.dock.browser_w.clamp(150.0, (ws.width() * 0.5).max(150.0));
            let (side, rest) = ws.split_left_right_at_x(ws.left() + width);
            let (side, split) = side.split_left_right_at_x(side.right() - 6.0);
            ws = rest;
            let mut child = ui.new_child(egui::UiBuilder::new().max_rect(side));
            self.focus.panel();
            browser::show(self, &mut child, side);
            let resp = widgets::hit(self, ui, "dock.browser", split, Sense::drag(), "Drag to resize the browser");
            ui.painter().rect_filled(split, 0.0, t::WORKSPACE());
            ui.painter().rect_filled(Rect::from_min_max(pos2(split.right() - 2.0, split.top()), split.max), 0.0, t::BORDER());
            if resp.hovered() || resp.dragged() {
                ctx.set_cursor_icon(egui::CursorIcon::ResizeHorizontal);
            }
            if resp.dragged() {
                self.dock.browser_w = width + resp.drag_delta().x;
            }
        }
        self.dropped_files(&ctx);
        // File > Exit run as a command from outside (`invoke` has seen to its own): it gets the
        // question about unsaved changes too.
        if std::mem::take(&mut self.session.view.tools.exit) && !self.quit {
            self.invoke("file.exit");
        }
        if self.quit {
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        }
        self.windows(ui, ws);
        self.finish_drag(&ctx);
        self.show_prompt(&ctx);
        self.show_confirm(&ctx);
        if self.recovery {
            self.autosave(&ctx);
        }
        self.show_about(&ctx);
        self.resize_edges(&ctx, full);
        self.focus.end(&ctx);
        if let Some(request) = self.focus.wanted() {
            self.synthetic.push(request);
            ctx.request_repaint();
        }
    }
}

impl eframe::App for LoopcraftApp {
    fn on_exit(&mut self) {
        #[cfg(not(target_arch = "wasm32"))]
        self.updates.finish();
        // The window closed mid-take: the recording is still written to disk.
        self.end_take();
        // Options switched from the toolbar and the menus are remembered too.
        if self.settings.persistent() {
            self.exec("options.set", json!({}));
        }
        // A clean exit: whatever was unsaved was let go on purpose.
        if self.recovery {
            loopcraft_engine::autosave::clear();
        }
    }

    fn raw_input_hook(&mut self, ctx: &egui::Context, raw_input: &mut egui::RawInput) {
        let mut events = std::mem::take(&mut raw_input.events);
        events.extend(self.take_synthetic_input());
        let mut events = self.pace_input(events);
        self.clipboard_input(ctx, &mut events);
        raw_input.events = events;
        if self.input_waits() {
            ctx.request_repaint();
        }
    }

    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        #[cfg(not(target_arch = "wasm32"))]
        if self.updates.installing() {
            // Keep control commands from changing the saved document while files are replaced.
            // Once ready, retain macOS's application-quit path for the deferred restart.
            if self.updates.ready() {
                craft_quit::on_close_request(ctx);
            } else if ctx.input(|i| i.viewport().close_requested()) {
                ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            }
            return;
        }
        self.begin_frame(ctx);
        // Here rather than in `ui`, which does not run while the window is hidden: a plugin's
        // editor that covers it whole still needs its timers and events.
        if let Some(host) = self.plugin_host.as_mut() {
            host.idle();
        }
        self.drain_control(ctx);
        self.collect_screenshots(ctx);
        if !self.synthetic.is_empty() {
            ctx.request_repaint();
        }
        // The system's own close button gets the same question as File > Exit. Here rather than in
        // `ui`, which does not run while the window is minimised.
        if ctx.input(|i| i.viewport().close_requested()) && (self.session.dirty || self.session.jobs.busy()) && !self.quit {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            self.invoke("file.exit");
        }
        // Last, so it sees the CancelClose above: on macOS the app quits through AppKit, as closing
        // the window there can crash.
        craft_quit::on_close_request(ctx);
    }

    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        // Fonts set this frame are usable from the next one: draw nothing until then.
        if !self.fonts_ready {
            self.fonts_ready = true;
            ui.ctx().request_repaint();
            return;
        }
        #[cfg(not(target_arch = "wasm32"))]
        if self.updates.show(ui.ctx(), !self.session.dirty && !self.session.jobs.busy() && !self.transport.playing) {
            return;
        }
        self.frame(ui);
        self.clipboard_after_frame(ui.ctx());
    }
}

/// The settings an editor's own snap picker offers after Main. Their place is their automation id
/// (`<picker>.<n>`), so a new one goes at the end.
const SNAPS: [Snap; 13] = [
    Snap::Auto,
    Snap::Step,
    Snap::Beat,
    Snap::Bar,
    Snap::None,
    Snap::HalfBeat,
    Snap::SixthStep,
    Snap::QuarterStep,
    Snap::ThirdStep,
    Snap::HalfStep,
    Snap::SixthBeat,
    Snap::QuarterBeat,
    Snap::ThirdBeat,
];

/// An editor's own snap picker: `local` is its setting, `None` while it follows the toolbar's
/// (Main). The picker and its command share an id.
pub(crate) fn snap_picker(app: &mut LoopcraftApp, ui: &egui::Ui, id: &str, rect: Rect, local: Option<Snap>) {
    let shown = local.map_or_else(|| format!("Main: {}", app.session.view.snap.label()), |snap| snap.label().to_string());
    let options: Vec<&str> = std::iter::once("Main").chain(SNAPS.iter().map(|snap| snap.label())).collect();
    let current = local.and_then(|snap| SNAPS.iter().position(|s| *s == snap)).map_or(0, |at| at + 1);
    let hint = "Snap in this window: a grid of its own, or Main to follow the toolbar's";
    if let Some(n) = widgets::dropdown(app, ui, id, rect, &shown, &options, Some(current), hint) {
        app.exec(id, json!({"snap": n.checked_sub(1).and_then(|at| SNAPS.get(at))}));
    }
}

/// Ticks per pixel-independent helpers shared by the playlist and the piano roll.
pub(crate) fn snap(tick: f32, grid: u32) -> u32 {
    ((tick.max(0.0) / grid as f32).floor() as u32).saturating_mul(grid)
}

/// The ticks between the lines an editor draws: its snap grid's `cell`, or, when snap is off or the
/// cell's lines would sit closer than 7 points, the least multiple of the cell that is also one of
/// its adaptive grid's `line`, so every line drawn is still one an edit snaps to.
pub(crate) fn drawn_grid(cell: u32, line: u32, px_per_tick: f32) -> u32 {
    let (cell, line) = (cell.max(1), line.max(1));
    if cell > 1 && cell as f32 * px_per_tick >= 7.0 {
        return cell;
    }
    let (mut a, mut b) = (cell, line);
    while b != 0 {
        (a, b) = (b, a % b);
    }
    (cell / a).saturating_mul(line)
}

/// How strongly a grid line is drawn.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Mark {
    /// A bar line on the drawn grid.
    Bar,
    /// A beat on the drawn grid, or a bar line between its lines (on a grid of several bars).
    Beat,
    /// A line of the drawn grid between the beats.
    Sub,
}

/// The lines an editor draws over ticks `from..=to` of a stretch in one signature that starts on
/// the bar line `origin`, its bars and beats `bar` and `beat` ticks long: the drawn grid ([`drawn_grid`])
/// counted from `origin` as the snap counts its cells, and every bar line, on that grid or not.
pub(crate) fn grid_marks(origin: u32, (from, to): (u32, u32), (bar, beat): (u32, u32), lines: u32) -> impl Iterator<Item = (u32, Mark)> {
    let (bar, beat, lines) = (bar.max(1), beat.max(1), lines.max(1));
    let every = move |gap: u32| {
        let first = from.saturating_sub(origin).div_ceil(gap);
        let end = to.checked_sub(origin).map_or(0, |span| (span / gap).saturating_add(1));
        (first..end).map(move |k| origin.saturating_add(k.saturating_mul(gap)))
    };
    let between = every(lines).filter(move |at| !(at - origin).is_multiple_of(bar));
    let between = between.map(move |at| (at, if ((at - origin) % bar).is_multiple_of(beat) { Mark::Beat } else { Mark::Sub }));
    between.chain(every(bar).map(move |at| (at, if (at - origin).is_multiple_of(lines) { Mark::Bar } else { Mark::Beat })))
}

/// The lines the last frame painted across the whole height of an editor's `grid`: where, and in what colour.
#[cfg(test)]
pub(crate) fn painted_grid(out: &egui::FullOutput, grid: egui::Rect) -> Vec<(f32, egui::Color32)> {
    let full = |p: [egui::Pos2; 2]| p[0].x == p[1].x && p[0].y <= grid.top() && p[1].y >= grid.bottom();
    out.shapes
        .iter()
        .filter_map(|s| match &s.shape {
            egui::Shape::LineSegment { points, stroke } if full(*points) => Some((points[0].x, stroke.color)),
            _ => None,
        })
        .collect()
}

/// Auto scrolling: turns an editor's page (`scroll`, in ticks, `page` of them wide) when the
/// playhead leaves it, or with `smooth` on scrolls every frame so the playhead stays mid-page
/// (from the start until it gets there). Reduce motion turns pages whatever `smooth` says.
pub(crate) fn follow(scroll: &mut f32, tick: f32, page: f32, bar: u32, smooth: bool) {
    if smooth && t::eases() {
        *scroll = (tick - page / 2.0).max(0.0);
    } else if tick < *scroll || tick >= *scroll + page {
        let bar_start = (tick / bar as f32).floor() * bar as f32;
        *scroll = if tick - bar_start < page { bar_start } else { tick };
    }
}

/// The semitone above C5 that a key of the typing keyboard plays: `key` is the name the layout
/// gives it, `physical` its place on a US keyboard (none for a key sent by name, from the control
/// channel or a test: its name is its place). `None` for a key that plays nothing, and for a
/// keypad digit that moves the cursor with Num Lock off (it has a digit's place).
fn typing_note(key: egui::Key, physical: Option<egui::Key>) -> Option<u8> {
    use egui::Key as K;
    let moves = [K::ArrowDown, K::ArrowLeft, K::ArrowRight, K::ArrowUp, K::Home, K::End, K::PageUp, K::PageDown, K::Insert, K::Delete];
    if moves.contains(&key) {
        return None;
    }
    let key = physical.unwrap_or(key);
    const KEYS: [(K, u8); 25] = [
        (K::Z, 0),
        (K::S, 1),
        (K::X, 2),
        (K::D, 3),
        (K::C, 4),
        (K::V, 5),
        (K::G, 6),
        (K::B, 7),
        (K::H, 8),
        (K::N, 9),
        (K::J, 10),
        (K::M, 11),
        (K::Q, 12),
        (K::Num2, 13),
        (K::W, 14),
        (K::Num3, 15),
        (K::E, 16),
        (K::R, 17),
        (K::Num5, 18),
        (K::T, 19),
        (K::Num6, 20),
        (K::Y, 21),
        (K::Num7, 22),
        (K::U, 23),
        (K::I, 24),
    ];
    KEYS.iter().find(|(k, _)| *k == key).map(|&(_, offset)| offset)
}

#[cfg(test)]
mod tests {
    use super::*;

    const BEAT: u32 = loopcraft_project::PPQ;

    #[test]
    fn a_dense_grid_thins_to_lines_it_still_snaps_to() {
        // Wide enough: the cell itself. Snap off, or too dense: the adaptive grid, or the least
        // multiple of the cell on it (1/6 beat at 0.4 points a tick: 48, not the 24 Line has).
        assert_eq!([drawn_grid(24, 12, 1.0), drawn_grid(1, 12, 1.0), drawn_grid(1, 768, 9.0)], [24, 12, 768]);
        assert_eq!([drawn_grid(16, 24, 0.4), drawn_grid(32, 96, 0.2), drawn_grid(24, 96, 0.2), drawn_grid(0, 0, 0.0)], [48, 96, 96, 1]);
        for (cell, line, ppt) in [(16, 24, 0.4), (32, 12, 0.1), (24, 768, 0.01), (36, 1152, 0.01)] {
            let drawn = drawn_grid(cell, line, ppt);
            assert!(drawn.is_multiple_of(cell) && drawn as f32 * ppt >= 7.0, "{cell} at {ppt}: {drawn}");
        }
    }

    #[test]
    fn grid_marks_count_from_the_section_and_keep_every_bar() {
        let marks = |origin, span, bar_beat, lines| grid_marks(origin, span, bar_beat, lines).collect::<Vec<_>>();
        // 3/32 (bars of 36, beats of 12) on steps: the lines run on across the bars, which keep
        // their own lines, strong only where a step lands on one.
        let short = marks(0, (0, 144), (36, 12), 24);
        let mut lines: Vec<u32> = short.iter().map(|(at, _)| *at).collect();
        lines.sort_unstable();
        assert_eq!(lines, [0, 24, 36, 48, 72, 96, 108, 120, 144]);
        assert_eq!(short.iter().filter(|(_, m)| *m == Mark::Bar).map(|(at, _)| *at).collect::<Vec<_>>(), [0, 72, 144]);
        // After a signature change at 1000 the grid counts from there; only the span is drawn.
        assert_eq!(
            marks(1000, (1010, 1100), (36, 12), 24),
            [(1024, Mark::Beat), (1048, Mark::Beat), (1096, Mark::Beat), (1036, Mark::Beat), (1072, Mark::Bar)]
        );
        // Two bars a cell in 4/4: every other bar line is a guide; beats and subdivisions inside.
        assert_eq!(marks(0, (0, 1536), (384, 96), 768).iter().filter(|(_, m)| *m == Mark::Bar).count(), 3);
        assert_eq!(marks(0, (0, 400), (384, 96), 768), [(0, Mark::Bar), (384, Mark::Beat)]);
        assert_eq!(marks(0, (0, 96), (384, 96), 48), [(48, Mark::Sub), (96, Mark::Beat), (0, Mark::Bar)]);
        // Nothing before the section, and no overflow at the end of time.
        assert!(marks(500, (0, 400), (384, 96), 24).is_empty());
        assert_eq!(marks(0, (u32::MAX - 10, u32::MAX), (1, 1), 1).len(), 10);
    }

    /// An input that "hears" a short ramp at this level, or cannot be opened; the take it writes.
    struct Input(bool, std::rc::Rc<std::cell::Cell<f32>>, Option<TakeFile>);

    impl AudioRecorder for Input {
        fn start(&mut self, mut file: TakeFile) -> Result<(), String> {
            if !self.0 {
                return Err("no audio input device".into());
            }
            file.begin(1, 48000);
            self.2 = Some(file);
            Ok(())
        }

        fn stop(&mut self) -> Result<TakeFile, String> {
            let mut file = self.2.take().ok_or("no take is being recorded")?;
            file.write(&(0..480).map(|i| i as f32 / 480.0).collect::<Vec<_>>());
            Ok(file)
        }

        fn level(&mut self) -> f32 {
            self.1.get()
        }
    }

    /// An app whose project is "saved" in its own temporary folder, at 120 BPM: 250 frames a tick.
    fn app(name: &str) -> (LoopcraftApp, std::path::PathBuf) {
        let dir = std::env::temp_dir().join(format!("loopcraft-ui-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let mut app = LoopcraftApp::new(Session::default());
        app.session.path = Some(dir.join("song.loopproj").to_string_lossy().into_owned());
        app.exec("transport.tempo", json!({"bpm": 120}));
        (app, dir)
    }

    /// The audio device plays `frames`, and the next frame of the app begins: it sees the
    /// transport and Record as the session has them, and follows the recording pass.
    /// Renders `frames` and returns their peak.
    fn advance(app: &mut LoopcraftApp, frames: usize) -> f32 {
        let (playing, tick, lead, movement, peak) = app.session.with_renderer(|r| {
            let mut out = vec![0.0; frames * 2];
            r.render(&mut out);
            (r.playing, r.pos_ticks(), r.leading(), r.take_recording_move(), out.iter().fold(0.0f32, |m, s| m.max(s.abs())))
        });
        app.recording_move = movement;
        (app.transport, app.lead, app.recording) = (Transport { playing, tick }, lead, app.session.live.armed);
        app.record_pass();
        peak
    }

    /// Advances `ticks` ticks (of 250 audio frames each): whether a voice started in any of them.
    fn starts(app: &mut LoopcraftApp, ticks: usize) -> bool {
        let mut rose = false;
        for _ in 0..ticks {
            let before = app.session.with_renderer(|r| r.voice_count());
            advance(app, 250);
            rose |= app.session.with_renderer(|r| r.voice_count()) > before;
        }
        rose
    }

    /// (start, key, len) of the first channel's notes in the first pattern, in order.
    fn notes(app: &LoopcraftApp) -> Vec<(u32, u8, u32)> {
        let project = &app.session.project;
        let mut notes: Vec<_> = project.patterns[0].notes.get(&project.channels[0].id).into_iter().flatten().map(|n| (n.start, n.key, n.len)).collect();
        notes.sort_unstable();
        notes
    }

    /// A plugin host that counts how often it is given the interface's thread.
    struct Idles(std::rc::Rc<std::cell::Cell<usize>>);

    impl PluginHost for Idles {
        fn idle(&mut self) {
            self.0.set(self.0.get() + 1);
        }

        fn open_editor(&mut self, _handle: u64, _title: &str) -> Result<(), String> {
            Ok(())
        }

        fn editor_open(&self, _handle: u64) -> bool {
            false
        }

        fn stopped(&self, _handle: u64) -> Option<String> {
            None
        }
    }

    #[test]
    fn plugins_keep_running_while_the_window_is_hidden() {
        let idles = std::rc::Rc::new(std::cell::Cell::new(0));
        let mut app = LoopcraftApp::new(Session::default()).with_plugin_host(Box::new(Idles(idles.clone())));
        // What eframe runs for a window that is covered or minimised: `logic`, and no `ui`.
        let _ = egui::Context::default().run_logic(&egui::RawInput::default(), |ctx| {
            eframe::App::logic(&mut app, ctx, &mut eframe::Frame::_new_kittest());
        });
        assert!(idles.get() > 0);
    }

    #[test]
    fn the_typing_keyboard_maps_the_us_rows_and_ignores_every_other_key() {
        use egui::Key as K;
        let notes: Vec<_> =
            [K::Z, K::S, K::X, K::M, K::Q, K::Num2, K::W, K::Y, K::Num7, K::U, K::I].into_iter().map(|key| typing_note(key, Some(key))).collect();
        assert_eq!(notes, [0, 1, 2, 11, 12, 13, 14, 21, 22, 23, 24].map(Some));
        for key in [K::A, K::F, K::K, K::L, K::O, K::P, K::Num1, K::Num4, K::Num8, K::Num0, K::Escape, K::Space, K::Enter, K::F1, K::Comma] {
            assert_eq!((typing_note(key, Some(key)), typing_note(key, None)), (None, None), "{key:?} plays nothing");
        }
        // Keypad 2, 3, 6, 7 with Num Lock off move the cursor, though they are where digits are.
        for (key, place) in [(K::ArrowDown, K::Num2), (K::PageDown, K::Num3), (K::ArrowRight, K::Num6), (K::Home, K::Num7), (K::Delete, K::Z)] {
            assert_eq!(typing_note(key, Some(place)), None, "{key:?} plays nothing");
        }
        // A number-row key plays by its place whatever the layout prints on it (AZERTY's " on 3).
        assert_eq!(typing_note(K::Num2, Some(K::Num2)), Some(13));
        assert_eq!(typing_note(K::Quote, Some(K::Num3)), Some(15));
    }

    #[test]
    fn the_typing_keyboard_plays_where_the_key_is_whatever_the_layout_prints_on_it() {
        use egui::Key as K;
        let mut h = egui_kittest::Harness::builder().with_size(egui::vec2(1200.0, 800.0)).build_eframe(|_| LoopcraftApp::new(Session::default()));
        h.run_steps(3);
        let strike = |h: &mut egui_kittest::Harness<'_, LoopcraftApp>, key: K, physical_key: Option<K>| {
            let stroke = |pressed| egui::Event::Key { key, physical_key, pressed, repeat: false, modifiers: egui::Modifiers::NONE };
            h.event(stroke(true));
            h.run_steps(2);
            let held: Vec<u8> = h.state().held.iter().map(|&(note, ..)| note).collect();
            h.event(stroke(false));
            h.run_steps(2);
            assert!(h.state().held.is_empty(), "{key:?} let go ends its note");
            held
        };
        let root = loopcraft_project::ROOT_KEY;
        // QWERTY: the letter is the place.
        assert_eq!(strike(&mut h, K::Z, Some(K::Z)), [root]);
        assert_eq!(strike(&mut h, K::Y, Some(K::Y)), [root + 21]);
        // QWERTZ prints Y bottom left and Z in the top row: the bottom-left key is still C5, the top-row one A6.
        assert_eq!(strike(&mut h, K::Y, Some(K::Z)), [root]);
        assert_eq!(strike(&mut h, K::Z, Some(K::Y)), [root + 21]);
        // AZERTY prints A where Q is and W where Z is.
        assert_eq!(strike(&mut h, K::A, Some(K::Q)), [root + 12]);
        assert_eq!(strike(&mut h, K::W, Some(K::Z)), [root]);
        // A key sent by name has no place: its name is taken. A key off the piano plays nothing.
        assert_eq!(strike(&mut h, K::X, None), [root + 2]);
        assert!(strike(&mut h, K::Q, Some(K::A)).is_empty());
        assert!(strike(&mut h, K::A, None).is_empty());
        // Keypad 2 with Num Lock off is Down, not C♯6.
        assert!(strike(&mut h, K::ArrowDown, Some(K::Num2)).is_empty());

        // Colemak prints L, Pattern / song mode's key, where U is: that key plays B6 and the mode stays.
        let song = h.state().session.song_mode;
        assert_eq!(strike(&mut h, K::L, Some(K::U)), [root + 23]);
        assert_eq!(h.state().session.song_mode, song, "the piano key is not the shortcut");
        // Where L is on a US keyboard it plays nothing, so it is the shortcut there.
        assert!(strike(&mut h, K::L, Some(K::L)).is_empty());
        assert_ne!(h.state().session.song_mode, song);
        // With the typing keyboard off every key is a shortcut again.
        h.state_mut().session.typing_keyboard = false;
        assert!(strike(&mut h, K::L, Some(K::U)).is_empty());
        assert_eq!(h.state().session.song_mode, song);
    }

    #[test]
    fn charcoal_is_the_default_theme_and_every_theme_draws_the_whole_desk() {
        use loopcraft_engine::Theme;
        assert_eq!((Session::default().view.theme, loopcraft_engine::prefs::Prefs::default().theme), (Theme::Charcoal, Theme::Charcoal));
        for theme in Theme::ALL {
            let mut session = Session::default();
            session.view.theme = theme;
            // Every docked panel, and a floating one: their title bars carry their tools.
            (session.view.piano_roll, session.view.mixer, session.view.floating.mixer) = (true, true, true);
            let mut h =
                egui_kittest::Harness::builder().with_size(egui::vec2(1600.0, 900.0)).build_eframe(move |_| LoopcraftApp::new(session).with_custom_chrome());
            h.run_steps(4);
            assert_eq!(theme::current(), theme);
            let drawn = |id: &str| h.state().last_widgets.iter().any(|(drawn, _)| drawn == id);
            for id in
                ["transport.play", "master.volume", "window.close", "panel.pianoRoll.tab", "piano.tool.draw", "rack.filter", "rack.swing", "panel.mixer.float"]
            {
                assert!(drawn(id), "{theme:?}: {id} is not drawn");
            }
        }
    }

    #[test]
    fn the_tempo_well_holds_the_widest_tempo_with_room_for_its_marks() {
        let ctx = egui::Context::default();
        theme::install_fonts(&ctx);
        for _ in 0..2 {
            ctx.run_ui(egui::RawInput::default(), |_| {}).textures_delta.clear();
        }
        let well = Rect::from_min_size(pos2(100.0, 4.0), vec2(tempo_width(&ctx), 34.0));
        for tempo in [999.999, 126.0, 60.5, 10.0] {
            let (whole, fraction) = tempo_lettering(&ctx, tempo);
            let (a, b) = tempo_places(well, whole.size(), fraction.size());
            let room = well.with_max_x(well.right() - TEMPO_ARROWS);
            assert!(room.contains_rect(a.union(b)), "{tempo}: {:?} is not inside {room:?}", a.union(b));
        }
    }

    #[test]
    fn tempo_wheel_normalizes_line_and_point_units() {
        let mut rig = rig::Rig::with(Session::default(), 0.1);
        rig.run("transport.tempo", json!({"bpm": 120.0}));
        let pos = rig.rect("transport.tempo").center();
        let line = rig.h.ctx.options(|o| o.input_options.line_scroll_speed).max(1.0);
        let wheel = |unit, delta, shift| egui::Event::MouseWheel {
            unit,
            delta,
            phase: egui::TouchPhase::Move,
            modifiers: if shift { egui::Modifiers::SHIFT } else { egui::Modifiers::NONE },
            source: egui::MouseWheelSource::Unknown,
        };
        rig.h.event(egui::Event::PointerMoved(pos));
        rig.frames(2);
        // Batched line notches match separate line notches (+2 BPM).
        rig.h.input_mut().events.push(wheel(egui::MouseWheelUnit::Line, vec2(0.0, 2.0), false));
        rig.frames(2);
        assert!((rig.app().session.project.tempo - 122.0).abs() < 1e-3);
        rig.h.event(wheel(egui::MouseWheelUnit::Line, vec2(0.0, 1.0), false));
        rig.frames(1);
        rig.h.event(wheel(egui::MouseWheelUnit::Line, vec2(0.0, 1.0), false));
        rig.frames(2);
        assert!((rig.app().session.project.tempo - 124.0).abs() < 1e-3);
        // Equivalent point-based scrolling matches 1 line notch, and small events stay proportional.
        rig.h.event(wheel(egui::MouseWheelUnit::Point, vec2(0.0, -line), false));
        rig.frames(2);
        assert!((rig.app().session.project.tempo - 123.0).abs() < 1e-3);
        rig.h.event(wheel(egui::MouseWheelUnit::Point, vec2(0.0, line * 0.25), false));
        rig.frames(2);
        assert!((rig.app().session.project.tempo - 123.25).abs() < 1e-3);
        // Shift reads from each event (0.1 BPM per notch), and idle frames leave tempo unchanged.
        rig.h.input_mut().events.extend([wheel(egui::MouseWheelUnit::Line, vec2(0.0, 1.0), true), wheel(egui::MouseWheelUnit::Line, vec2(0.0, 1.0), false)]);
        rig.frames(3);
        let settled = rig.app().session.project.tempo;
        assert!((settled - 124.35).abs() < 1e-2, "got {settled}");
        rig.frames(4);
        assert_eq!(rig.app().session.project.tempo, settled);
    }

    #[test]
    fn start_on_input_waits_for_the_first_note_or_sound() {
        let (mut app, dir) = app("start-on-input");
        app.exec("options.startOnInput", json!({}));

        // Unarmed, the first note starts playback and sounds, and the pattern gains nothing.
        app.exec("transport.play", json!({}));
        advance(&mut app, 48000);
        assert!(app.transport.playing && app.transport.tick == 0.0 && app.lead == LeadIn::Input && !app.rolling(), "Play waits unarmed");
        app.play(60, true, None);
        let peak = advance(&mut app, 12000);
        assert!(app.rolling() && app.transport.tick == 48.0 && peak > 0.0, "the note starts the song and sounds: {peak}");
        app.play(60, false, None);
        assert!(notes(&app).is_empty());
        app.exec("transport.stop", json!({}));
        advance(&mut app, 0);

        app.exec("transport.record", json!({}));
        app.exec("transport.play", json!({}));
        advance(&mut app, 48000);
        assert!(app.transport.playing && app.transport.tick == 0.0 && app.lead == LeadIn::Input && !app.rolling(), "Play waits");

        // The first note starts the song and is recorded where the song started.
        app.play(60, true, None);
        advance(&mut app, 12000);
        assert!(app.rolling() && app.transport.tick == 48.0);
        app.play(60, false, None);
        assert_eq!(notes(&app), [(0, 60, 48)]);
        app.exec("transport.stop", json!({}));
        advance(&mut app, 0);

        // Play and a tap whose press and release all arrive in one frame: the tap is recorded too.
        assert!(!app.transport.playing);
        app.exec("transport.play", json!({}));
        app.play(62, true, None);
        app.play(62, false, None);
        advance(&mut app, 12000);
        assert!(app.rolling() && notes(&app).iter().any(|n| n.0 == 0 && n.1 == 62), "{:?}", notes(&app));
        app.exec("transport.stop", json!({}));
        advance(&mut app, 0);

        // So does a sound on the audio input; the take starts where it was heard, not where the wait began.
        let loud = std::rc::Rc::new(std::cell::Cell::new(0.0));
        app = app.with_audio_recorder(Box::new(Input(true, loud.clone(), None)));
        let channels = app.session.project.channels.len();
        app.exec("tools.recordAudio", json!({}));
        for _ in 0..3 {
            advance(&mut app, 4800);
            app.record_audio();
            assert!(app.lead == LeadIn::Input && app.take == Some(0.0) && app.waited, "listening, and the song waits in the quiet");
        }
        loud.set(0.5);
        app.record_audio();
        advance(&mut app, 24000);
        assert!(app.rolling() && app.transport.tick == 96.0);
        app.record_audio();
        app.exec("transport.stop", json!({}));
        advance(&mut app, 0);
        app.record_audio();
        let project = app.session.project.clone();
        let (take, clip) = (project.channels.last().unwrap(), project.clips.last().unwrap());
        assert_eq!((project.channels.len(), take.name.as_str(), clip.start), (channels + 1, "Take 1", 0));
        // The ramp reaches the threshold at its 25th frame.
        assert_eq!(app.session.sample(&take.plugin.sample).unwrap().frames(), 480 - 25);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_part_recorded_at_half_speed_plays_back_in_time_at_the_tempo_it_was_saved_with() {
        let (mut app, dir) = app("half-speed");
        assert_eq!(app.exec("transport.halfSpeed", json!({})), Some(json!({"on": true, "active": true, "suspended": null})));
        app.exec("transport.record", json!({}));
        app.exec("transport.play", json!({}));
        advance(&mut app, 0);
        // Two strikes a second (48000 frames) apart, at half of 120 BPM: a quarter note apart.
        for key in [60, 62] {
            app.play(key, true, None);
            advance(&mut app, 4800);
            app.play(key, false, None);
            advance(&mut app, 48000 - 4800);
        }
        assert_eq!(notes(&app), [(0, 60, STEP), (BEAT, 62, STEP)]);
        assert_eq!((app.session.project.tempo, app.session.inspect()["transport"]["half_speed"].clone()), (120.0, json!(true)));
        app.exec("transport.stop", json!({}));
        app.exec("transport.record", json!({"on": false}));

        // At full speed the second strike comes half a second (24000 frames) after the first.
        app.exec("transport.halfSpeed", json!({"on": false}));
        app.exec("transport.play", json!({}));
        advance(&mut app, 24000);
        assert_eq!(app.transport.tick, f64::from(BEAT));
        app.exec("transport.stop", json!({}));

        // Half speed is no part of the project: saved on and opened again, the tempo is 120 BPM.
        app.exec("transport.halfSpeed", json!({"on": true}));
        std::fs::create_dir_all(&dir).unwrap();
        assert!(app.exec("file.save", json!({})).is_some(), "{}", app.status);
        let mut reopened = Session::default();
        reopened.execute("file.open", &json!({"path": app.session.path})).unwrap();
        assert!(reopened.project.tempo == 120.0 && !reopened.half_speed && notes(&LoopcraftApp::new(reopened)) == [(0, 60, STEP), (BEAT, 62, STEP)]);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn record_can_start_a_take_and_stop_can_disarm_it() {
        let (mut app, _) = app("record-plays");
        app.exec("options.playOnRecord", json!({"on": true}));
        for (disarms, key) in [(true, 60), (false, 64)] {
            app.exec("options.disarmOnStop", json!({"on": disarms}));
            app.exec("transport.record", json!({}));
            advance(&mut app, 0);
            assert!(app.rolling() && !app.session.song_mode, "Record started the pattern");
            app.play(key, true, None);
            advance(&mut app, 12000);
            app.play(key, false, None);
            app.exec("transport.stop", json!({}));
            advance(&mut app, 0);
            assert_eq!((app.session.live.armed, app.recording), (!disarms, !disarms), "disarm on stop: {disarms}");
            app.exec("transport.record", json!({"on": false}));
        }
        assert_eq!(notes(&app), [(0, 60, 48), (0, 64, 48)], "both phrases are in the selected pattern");
    }

    #[test]
    fn a_record_marker_passed_before_a_stop_marker_leaves_the_song_stopped() {
        let (mut app, _) = app("record-marker");
        app.exec("options.playOnRecord", json!({"on": true}));
        app.exec("transport.mode", json!({"mode": "song"}));
        app.exec("playlist.addClip", json!({"start": 0}));
        app.exec("marker.add", json!({"tick": 96, "kind": "record"}));
        app.exec("marker.add", json!({"tick": 192, "kind": "stop"}));
        app.exec("transport.play", json!({}));
        // Both markers pass before the interface's next frame: one bar is 96000 frames.
        app.session.with_renderer(|r| r.render(&mut vec![0.0; 96000 * 2]));
        app.begin_frame(&egui::Context::default());
        assert!(app.session.live.armed && !app.session.with_renderer(|r| r.playing), "the marker armed Record and the song stayed stopped");

        // A Stop that disarms, between the marker and the next frame, keeps Record off.
        app.exec("transport.record", json!({"on": false}));
        app.exec("options.disarmOnStop", json!({"on": true}));
        app.exec("transport.play", json!({}));
        app.session.with_renderer(|r| r.render(&mut vec![0.0; 36000 * 2]));
        app.exec("transport.stop", json!({}));
        app.begin_frame(&egui::Context::default());
        assert!(!app.session.live.armed && !app.recording, "Stop disarmed Record and the passed marker did not arm it again");
    }

    #[test]
    fn step_edit_writes_played_chords_at_the_cursor_on_the_snap_grid() {
        let (mut app, _) = app("step-edit");
        app.exec("options.stepEdit", json!({}));
        app.session.view.snap = Snap::Beat;
        app.play(60, true, None);
        app.play(60, false, None);
        assert!(notes(&app).is_empty(), "only with Record armed");

        app.exec("transport.record", json!({}));
        advance(&mut app, 0);
        for (key, on) in [(60, true), (64, true), (60, false), (64, false), (67, true), (67, false)] {
            app.play(key, on, Some(0.5));
        }
        assert_eq!(notes(&app), [(0, 60, BEAT), (0, 64, BEAT), (BEAT, 67, BEAT)]);
        assert!(app.held.is_empty() && app.session.live.step == 2 * BEAT);
        // The rest key moves on by the same grid.
        app.invoke("record.rest");
        app.play(72, true, None);
        app.play(72, false, None);
        assert_eq!(notes(&app).last(), Some(&(3 * BEAT, 72, BEAT)));
    }

    #[test]
    fn record_as_steps_turns_a_held_key_into_one_step() {
        let (mut app, _) = app("record-steps");
        app.exec("options.recordSteps", json!({"on": true}));
        app.exec("transport.record", json!({}));
        // Whatever the snap, the strike goes on the step nearest where it was played.
        for snap in [Snap::Beat, Snap::Bar] {
            app.session.view.snap = snap;
            app.exec("transport.play", json!({}));
            // 250 frames a tick: struck two ticks before the third step, let go at the seventh.
            advance(&mut app, 0);
            advance(&mut app, 250 * (2 * STEP as usize - 2));
            app.play(38, true, Some(0.5));
            advance(&mut app, 250 * (4 * STEP as usize + 2));
            app.play(38, false, None);
            app.exec("transport.stop", json!({}));
            advance(&mut app, 0);
            assert_eq!(notes(&app), [(2 * STEP, 38, STEP)], "{snap:?}");
            let id = app.session.project.channels[0].id;
            assert_eq!(app.session.project.patterns[0].notes[&id][0].vel, 0.5);
        }

        // The strike is written as it goes down: stopping before the key is let go keeps it, once.
        app.exec("transport.play", json!({}));
        advance(&mut app, 0);
        advance(&mut app, 250 * (5 * STEP as usize));
        app.play(40, true, Some(0.75));
        app.exec("transport.stop", json!({}));
        advance(&mut app, 0);
        app.play(40, false, None);
        assert_eq!(notes(&app), [(2 * STEP, 38, STEP), (5 * STEP, 40, STEP)]);
        let id = app.session.project.channels[0].id;
        assert!(app.held.is_empty() && app.session.project.patterns[0].notes[&id].iter().any(|n| n.key == 40 && n.vel == 0.75));
    }

    #[test]
    fn a_struck_step_sounds_once_and_plays_on_the_next_lap() {
        let (mut app, _) = app("record-steps-once");
        app.exec("options.recordSteps", json!({"on": true}));
        app.exec("transport.record", json!({}));
        app.exec("transport.play", json!({}));
        let voices = |app: &LoopcraftApp| app.session.with_renderer(|r| r.voice_count());
        // 250 frames a tick: struck two ticks before the third step, which it is written on.
        advance(&mut app, 0);
        advance(&mut app, 250 * (2 * STEP as usize - 2));
        app.play(38, true, Some(0.5));
        let struck = voices(&app);
        assert!(struck >= 1 && notes(&app) == [(2 * STEP, 38, STEP)], "the key sounds and the step is written");
        advance(&mut app, 250 * 6);
        assert!(voices(&app) <= struck, "the playhead passing the step starts no second voice");
        app.play(38, false, None);
        // The next lap plays the step as written: from four ticks before it to four after.
        advance(&mut app, 250 * (384 + 44 - 52));
        let before = voices(&app);
        advance(&mut app, 250 * 8);
        assert!(voices(&app) > before, "the step plays on the next lap");
    }

    #[test]
    fn a_strike_just_before_the_wrap_sounds_once_on_the_first_step() {
        let (mut app, _) = app("record-steps-wrap");
        app.exec("options.recordSteps", json!({"on": true}));
        app.exec("transport.record", json!({}));
        app.exec("transport.play", json!({}));
        advance(&mut app, 0);
        advance(&mut app, 250 * 382);
        app.play(38, true, Some(0.5));
        assert_eq!(notes(&app), [(0, 38, STEP)], "two ticks before the end: the first step");
        assert!(!starts(&mut app, 12), "the wrap starts no second voice");
        app.play(38, false, None);
        advance(&mut app, 250 * 366);
        assert!(starts(&mut app, 12), "a lap later it plays");

        // Blend off: the step is a note of the lap it was written for, so stopping early in that lap keeps it.
        app.exec("transport.stop", json!({}));
        app.exec("options.blendNotes", json!({"on": false}));
        app.exec("transport.play", json!({}));
        advance(&mut app, 0);
        advance(&mut app, 250 * 382);
        app.play(40, true, Some(0.5));
        app.play(40, false, None);
        advance(&mut app, 250 * 8);
        app.exec("transport.stop", json!({}));
        advance(&mut app, 0);
        assert_eq!(notes(&app), [(0, 40, STEP)]);
        app.exec("transport.record", json!({"on": false}));
        app.exec("transport.play", json!({}));
        advance(&mut app, 250 * 372);
        assert!(starts(&mut app, 24), "replayed, it plays on every lap");
    }

    #[test]
    fn a_live_step_queued_for_a_song_loop_sounds_once_and_plays_on_the_next_lap() {
        let (mut app, _) = app("record-steps-song-loop");
        // A channel that plays 50 ms late: at 120 BPM, about ten ticks.
        app.exec("channel.settings", json!({"channel": 0, "offset": 50}));
        app.exec("options.recordSteps", json!({"on": true}));
        app.exec("transport.mode", json!({"mode": "song"}));
        app.exec("playlist.addClip", json!({"start": 0}));
        app.exec("transport.loop", json!({"start": 0, "end": 384}));
        app.exec("transport.record", json!({}));
        app.exec("transport.play", json!({}));
        advance(&mut app, 0);
        advance(&mut app, 250 * 382);
        app.play(38, true, Some(0.5));
        assert!(notes(&app).is_empty(), "written when the loop goes round");
        advance(&mut app, 250 * 4);
        assert_eq!(notes(&app), [(0, 38, STEP)]);
        assert!(!starts(&mut app, 24), "the step's late start does not sound the key again");
        app.play(38, false, None);
        advance(&mut app, 250 * (384 - 26 - 6));
        assert!(starts(&mut app, 24), "the next lap plays it");
    }

    #[test]
    fn a_live_step_stays_where_song_playback_reaches() {
        // A clip that plays the pattern from its sixth tick, under a loop over its last three beats
        // or an End marker: the strike is a step the loop or the song still plays, and a step the
        // playhead does not reach stays.
        for looping in [true, false] {
            let (mut app, _) = app("record-steps-song-interval");
            app.exec("channel.step", json!({"channel": 0, "step": 4}));
            app.exec("options.recordSteps", json!({"on": true}));
            app.exec("transport.mode", json!({"mode": "song"}));
            app.exec("playlist.addClip", json!({"start": 0}));
            let (offset, from, strike) = if looping { (6, 96, 380) } else { (18, 330, 364) };
            app.exec("playlist.setClip", json!({"clip": 0, "offset": offset}));
            if looping {
                app.exec("transport.loop", json!({"start": 96, "end": 384}));
            } else {
                app.exec("marker.add", json!({"tick": 366, "kind": "end"}));
                app.session.with_renderer(|r| r.looping = false);
            }
            app.exec("transport.record", json!({}));
            app.exec("transport.seek", json!({"tick": from}));
            app.exec("transport.play", json!({}));
            advance(&mut app, 0);
            advance(&mut app, 250 * (strike - from) as usize);
            app.play(38, true, Some(0.5));
            app.play(38, false, None);
            advance(&mut app, 250 * 6);
            app.exec("transport.stop", json!({}));
            advance(&mut app, 0);
            // Looping, it goes round to the loop's start: the step there is the pattern's sixth (song tick 114).
            // Up to the End marker at 366, the last step the song plays is the pattern's sixteenth (song tick 342).
            let step = if looping { 5 * STEP } else { 15 * STEP };
            assert_eq!(notes(&app), [(4 * STEP, loopcraft_project::ROOT_KEY, STEP), (step, 38, STEP)], "looping {looping}");
            app.exec("transport.record", json!({"on": false}));
            app.exec("transport.seek", json!({"tick": step - offset - 12}));
            app.exec("transport.play", json!({}));
            advance(&mut app, 0);
            assert!(starts(&mut app, 18), "replayed, it plays (looping {looping})");
        }
    }

    #[test]
    fn record_as_steps_writes_only_strikes_inside_the_take() {
        let (mut app, _) = app("record-steps-take");
        app.exec("channel.step", json!({"channel": 0, "step": 0}));
        let first = vec![(0, loopcraft_project::ROOT_KEY, STEP)];
        app.exec("options.recordSteps", json!({"on": true}));
        app.exec("options.startOnInput", json!({"on": true}));
        app.exec("transport.record", json!({}));
        let steps = app.session.history().0.len();
        let take = |app: &mut LoopcraftApp| {
            app.exec("transport.play", json!({}));
            advance(app, 0);
            // The song waits: this strike starts it, on the first step, and opens the take.
            app.play(38, true, Some(0.5));
            app.play(38, false, None);
            advance(app, 250 * 4 * STEP as usize);
            app.play(40, true, Some(0.5));
            app.play(40, false, None);
        };
        take(&mut app);
        app.exec("transport.stop", json!({}));
        advance(&mut app, 0);
        assert_eq!(notes(&app), [(0, 38, STEP), (4 * STEP, 40, STEP)]);
        assert_eq!((app.session.history().0.len(), app.session.history().0.last()), (steps + 1, Some(&"Record notes")), "the take is one undo step");
        app.exec("edit.undo", json!({}));
        assert_eq!(notes(&app), first);
        take(&mut app);
        app.invoke("transport.cancelRecording");
        advance(&mut app, 0);
        assert_eq!(notes(&app), first, "cancelling takes back the strike that started the song too");

        // A key down before Record is armed, or in the count-in, is let go of later in the take: it writes nothing.
        app.exec("options.startOnInput", json!({"on": false}));
        app.exec("transport.record", json!({"on": false}));
        app.play(41, true, Some(0.5));
        app.exec("options.precount", json!({"on": true}));
        app.exec("transport.record", json!({"on": true}));
        app.exec("transport.play", json!({}));
        advance(&mut app, 0);
        app.play(42, true, Some(0.5));
        advance(&mut app, 96000 + 250 * STEP as usize);
        assert!(app.rolling() && app.pass.0.is_some(), "the count-in is over and the take runs");
        app.play(41, false, None);
        app.play(42, false, None);
        app.exec("transport.stop", json!({}));
        advance(&mut app, 0);
        assert_eq!(notes(&app), first);

        // Loop record off: the frame the pass wraps in ends the take, and a strike in it is not written.
        app.exec("options.precount", json!({"on": false}));
        app.exec("options.loopRecord", json!({"on": false}));
        app.exec("transport.play", json!({}));
        advance(&mut app, 0);
        advance(&mut app, 250 * 380);
        advance(&mut app, 250 * 8);
        assert!(!app.session.live.armed && app.recording && app.transport.playing, "Record let go in this frame");
        app.play(43, true, Some(0.5));
        app.play(43, false, None);
        assert_eq!(notes(&app), first);
    }

    #[test]
    fn a_recording_pass_follows_blend_and_loop_record_and_can_be_cancelled() {
        let (mut app, dir) = app("pass");
        app.exec("note.add", json!({"start": 0, "key": 59}));
        app.exec("options.blendNotes", json!({"on": false}));
        app.exec("transport.record", json!({}));
        app.exec("transport.play", json!({}));
        let steps = app.session.history().0.len();
        // One bar is 96000 frames. Lap one: a note over the first two steps.
        advance(&mut app, 0);
        app.play(62, true, None);
        advance(&mut app, 12000);
        app.play(62, false, None);
        assert_eq!(notes(&app), [(0, 59, STEP), (0, 62, 48)], "what was there stays until the pass is over it");
        // Lap two replaces lap one with the note played in it.
        advance(&mut app, 90000);
        assert!(app.transport.tick == 24.0 && notes(&app) == [(0, 62, 48)], "the wrap closed the first lap");
        app.play(64, true, None);
        advance(&mut app, 6000);
        app.play(64, false, None);
        advance(&mut app, 90000);
        assert_eq!(notes(&app), [(24, 64, STEP)]);
        assert_eq!(app.session.history().0.len(), steps + 1, "the take is one undo step");

        // Cancelling takes back the whole pass, including a key still held at Stop.
        app.play(69, true, None);
        advance(&mut app, 6000);
        app.invoke("transport.cancelRecording");
        advance(&mut app, 0);
        app.play(69, false, None);
        assert!(notes(&app) == [(0, 59, STEP)] && !app.transport.playing && app.recording);

        // Loop record off: the first wrap ends the recording, and the song plays on.
        app.exec("options.blendNotes", json!({"on": true}));
        app.exec("options.loopRecord", json!({"on": false}));
        app.exec("transport.play", json!({}));
        advance(&mut app, 0);
        app.play(65, true, None);
        advance(&mut app, 6000);
        app.play(65, false, None);
        advance(&mut app, 93000);
        advance(&mut app, 0);
        assert!(!app.recording && app.transport.playing);
        app.play(67, true, None);
        advance(&mut app, 6000);
        app.play(67, false, None);
        assert_eq!(notes(&app), [(0, 59, STEP), (0, 65, STEP)], "nothing more is written");

        // A cancelled audio take is let go: no channel, no clip, no file.
        app = app.with_audio_recorder(Box::new(Input(true, Default::default(), None)));
        let channels = app.session.project.channels.len();
        app.exec("tools.recordAudio", json!({}));
        advance(&mut app, 4800);
        app.record_audio();
        assert!(app.recording && app.take.is_some());
        app.invoke("transport.cancelRecording");
        app.record_audio();
        advance(&mut app, 0);
        app.record_audio();
        let files = std::fs::read_dir(dir.join("recordings")).map_or(0, Iterator::count);
        assert!(app.take.is_none() && app.session.project.channels.len() == channels && app.session.project.clips.is_empty() && files == 0);
    }

    #[test]
    fn a_take_over_the_song_lands_where_playback_began_and_grows_a_clip_placed_there() {
        let (mut app, _) = app("song-take");
        app.exec("pattern.length", json!({"bars": 1}));
        let bar = app.session.project.bar_ticks();
        let clips = |app: &LoopcraftApp| app.session.project.clips.iter().map(|c| (c.track, c.start, c.len)).collect::<Vec<_>>();
        app.exec("transport.mode", json!({"mode": "song"}));
        app.exec("transport.record", json!({}));
        let steps = app.session.history().0.len();
        // One bar is 96000 frames: from bar 3, a note at its start and one at the start of bar 4.
        let perform = |app: &mut LoopcraftApp| {
            app.exec("transport.seek", json!({"tick": 2 * bar}));
            app.exec("transport.play", json!({}));
            advance(app, 1000);
            app.play(60, true, None);
            advance(app, 12000);
            app.play(60, false, None);
            advance(app, 84000);
            app.play(62, true, None);
            advance(app, 24000);
            app.play(62, false, None);
            advance(app, 84000);
            assert!(app.transport.playing && app.transport.tick > f64::from(4 * bar), "the song plays on past its end while recording");
            app.exec("transport.stop", json!({}));
            advance(app, 0);
        };
        perform(&mut app);
        assert_eq!(notes(&app), [(0, 60, 48), (bar, 62, BEAT)], "at their places from where playback began");
        assert_eq!(clips(&app), [(0, 2 * bar, bar + BEAT)]);
        assert_eq!(app.session.history().0.len(), steps + 1);

        // Replayed, the song sounds from bar 3 on and not before.
        app.exec("transport.record", json!({"on": false}));
        app.exec("transport.seek", json!({"tick": 0}));
        app.exec("transport.play", json!({}));
        let peak = |app: &mut LoopcraftApp, frames: usize| {
            app.session.with_renderer(|r| {
                let mut out = vec![0.0; frames * 2];
                r.render(&mut out);
                out.iter().fold(0.0f32, |m, s| m.max(s.abs()))
            })
        };
        assert_eq!(peak(&mut app, 2 * 96000 - 4800), 0.0);
        assert!(peak(&mut app, 24000) > 0.01, "the first note sounds at bar 3");
        peak(&mut app, 96000 - 19200);
        assert!(peak(&mut app, 12000) > 0.01, "the note beyond the fixed pattern length sounds at bar 4");
        app.exec("transport.stop", json!({}));

        app.exec("edit.undo", json!({}));
        assert!(notes(&app).is_empty() && clips(&app).is_empty(), "one undo takes the take back");

        // An empty clip prepared on a chosen track is recorded into and grows, with no second clip.
        app.exec("transport.record", json!({"on": true}));
        app.exec("playlist.addClip", json!({"track": 4, "start": 2 * bar}));
        perform(&mut app);
        assert_eq!(notes(&app), [(0, 60, 48), (bar, 62, BEAT)]);
        assert_eq!(clips(&app), [(4, 2 * bar, bar + BEAT)]);
        app.exec("transport.record", json!({"on": false}));
        app.exec("transport.seek", json!({"tick": 3 * bar}));
        app.exec("transport.play", json!({}));
        assert!(peak(&mut app, 12000) > 0.01);
    }

    #[test]
    fn stopping_commits_held_and_sustained_notes_once() {
        let (mut app, _) = app("held-take");
        app.exec("transport.mode", json!({"mode": "song"}));
        app.exec("transport.record", json!({}));
        app.exec("options.startOnInput", json!({}));
        app.exec("transport.seek", json!({"tick": 768}));
        app.exec("transport.play", json!({}));
        advance(&mut app, 1000);
        app.play(60, true, None);
        advance(&mut app, 6000);
        app.pedal(0, true);
        app.play(60, false, None);
        app.play(64, true, None);
        // Stop between UI frames, while the audio clock has advanced another step.
        app.session.with_renderer(|r| r.render(&mut vec![0.0; 12000]));
        app.exec("transport.stop", json!({}));
        advance(&mut app, 0);
        assert_eq!(app.session.project.clips[0].start, 768);
        assert_eq!(notes(&app), [(0, 60, 2 * STEP), (STEP, 64, STEP)]);
        app.pedal(0, false);
        app.play(64, false, None);
        app.exec("edit.undo", json!({}));
        assert!(notes(&app).is_empty() && app.session.project.clips.is_empty());
    }

    #[test]
    fn punching_out_past_the_last_clip_finishes_the_note_before_playback_wraps() {
        let (mut app, _) = app("punch-out-held");
        let bar = app.session.project.bar_ticks();
        app.exec("pattern.length", json!({"bars": 1}));
        app.exec("playlist.addClip", json!({"start": 0, "len": bar}));
        app.exec("transport.mode", json!({"mode": "song"}));
        app.exec("transport.record", json!({"on": true}));
        app.exec("transport.play", json!({}));
        advance(&mut app, 0);
        app.play(60, true, None);
        app.session.with_renderer(|r| r.render(&mut vec![0.0; 2 * 120000]));
        app.exec("transport.record", json!({"on": false}));
        advance(&mut app, 1000);
        assert!(app.transport.playing && app.transport.tick < f64::from(bar));
        assert_eq!(notes(&app), [(0, 60, bar + BEAT)]);
        assert_eq!(app.session.project.clips[0].len, bar + BEAT);
        app.play(60, false, None);
        assert_eq!(notes(&app).len(), 1);
    }

    #[test]
    fn held_keys_follow_their_channel_through_a_rack_move() {
        let (mut app, _) = app("held-rack-move");
        app.exec("channel.add", json!({"kind": "triple-osc", "at": 0})).unwrap();
        let id = app.session.project.channels[0].id;
        app.exec("note.add", json!({"channel": 1, "key": 70, "start": 0}));
        app.exec("options.blendNotes", json!({"on": false}));
        app.exec("transport.mode", json!({"mode": "song"}));
        app.exec("transport.record", json!({"on": true}));
        app.exec("transport.play", json!({}));
        advance(&mut app, 0);
        app.play(60, true, None);
        app.play(64, true, None);
        app.exec("channel.moveDown", json!({"channel": 0}));
        advance(&mut app, 6000);
        assert_eq!(app.session.with_renderer(|r| r.voice_count()), 2);
        app.play(60, false, None);
        advance(&mut app, 48000);
        assert!(app.transport.playing);
        assert_eq!(app.session.with_renderer(|r| r.voice_count()), 1, "only the still-held key sounds before Stop");
        app.exec("transport.stop", json!({}));
        advance(&mut app, 0);
        app.play(64, false, None);
        assert_eq!(app.session.project.channels[1].id, id);
        assert_eq!(app.session.project.patterns[0].notes[&id].iter().map(|n| n.key).collect::<Vec<_>>(), [60, 64]);
        assert_eq!(notes(&app), [(0, 70, STEP)]);
    }

    #[test]
    fn a_removed_held_channel_cannot_record_into_its_replacement() {
        let (mut app, _) = app("held-channel-removed");
        let last = app.session.project.channels.len() - 1;
        app.exec("channel.select", json!({"channel": last}));
        app.exec("options.blendNotes", json!({"on": false}));
        app.exec("transport.mode", json!({"mode": "song"}));
        app.exec("transport.record", json!({"on": true}));
        app.exec("transport.play", json!({}));
        advance(&mut app, 0);
        app.play(60, true, None);
        app.exec("channel.remove", json!({"channel": last})).unwrap();
        app.exec("channel.add", json!({})).unwrap();
        app.exec("note.add", json!({"channel": last, "key": 70, "start": 0})).unwrap();
        advance(&mut app, 6000);
        app.play(60, false, None);
        app.exec("transport.stop", json!({}));
        advance(&mut app, 0);
        let id = app.session.project.channels[last].id;
        assert_eq!(app.session.project.patterns[0].notes[&id].iter().map(|n| n.key).collect::<Vec<_>>(), [70]);
        assert!(app.session.project.clips.is_empty());
    }

    #[test]
    fn opening_a_project_discards_the_previous_held_take() {
        let (mut app, dir) = app("held-project-open");
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("other.loopproj");
        app.exec("note.add", json!({"key": 70, "start": 0})).unwrap();
        app.exec("playlist.addClip", json!({"start": 0})).unwrap();
        app.exec("file.saveAs", json!({"path": path})).unwrap();
        let clips = app.session.project.clips.clone();
        app.exec("options.blendNotes", json!({"on": false}));
        app.exec("transport.mode", json!({"mode": "song"}));
        app.exec("transport.record", json!({"on": true}));
        app.exec("transport.play", json!({}));
        advance(&mut app, 0);
        app.play(60, true, None);
        advance(&mut app, 6000);
        app.exec("file.open", json!({"path": path})).unwrap();
        advance(&mut app, 0);
        app.play(60, false, None);
        assert_eq!(notes(&app), [(0, 70, STEP)]);
        assert_eq!(app.session.project.clips, clips);
        assert!(!app.session.live.recording_pass() && !app.session.live.armed);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_trimmed_song_clip_records_and_replays_after_a_count_in() {
        let (mut app, _) = app("trimmed-take");
        app.exec("transport.mode", json!({"mode": "song"}));
        app.exec("playlist.addClip", json!({"start": 0}));
        app.exec("playlist.setClip", json!({"clip": 0, "offset": BEAT}));
        app.exec("options.precount", json!({}));
        app.exec("transport.record", json!({}));
        app.exec("transport.play", json!({}));
        advance(&mut app, 97000);
        app.play(60, true, None);
        advance(&mut app, 6000);
        app.exec("transport.stop", json!({}));
        advance(&mut app, 0);
        app.play(60, false, None);
        assert_eq!(notes(&app), [(BEAT, 60, STEP)]);
        assert_eq!(app.session.project.clips.len(), 1);
        app.exec("transport.record", json!({"on": false}));
        app.exec("transport.play", json!({}));
        let mut out = vec![0.0; 12000];
        app.session.with_renderer(|r| r.render(&mut out));
        assert!(out.iter().any(|s| s.abs() > 0.01));
    }

    #[test]
    fn a_backward_seek_closes_held_notes_at_departure_and_preserves_unplayed_notes() {
        let (mut app, _) = app("seek-take");
        app.exec("transport.mode", json!({"mode": "song"}));
        app.exec("playlist.addClip", json!({"start": 0, "len": 1536}));
        app.exec("note.add", json!({"start": 1152, "key": 70}));
        app.exec("transport.loop", json!({"start": 0, "end": 1536}));
        app.exec("options.loopRecord", json!({"on": false}));
        app.exec("options.blendNotes", json!({"on": false}));
        app.exec("transport.record", json!({}));
        app.exec("transport.play", json!({}));
        advance(&mut app, 240 * 250);
        app.play(60, true, None);
        // The seek is issued between UI frames, after the device has played up to tick 384.
        app.session.with_renderer(|r| r.render(&mut vec![0.0; 2 * 144 * 250]));
        app.exec("transport.seek", json!({"tick": 96}));
        advance(&mut app, 24 * 250);
        assert!(app.session.live.recording_pass());
        app.play(60, false, None);
        app.exec("transport.stop", json!({}));
        advance(&mut app, 0);
        assert_eq!(notes(&app), [(240, 60, 144), (1152, 70, STEP)]);
        app.exec("edit.undo", json!({}));
        assert_eq!(notes(&app), [(1152, 70, STEP)]);
    }

    #[test]
    fn notes_snapped_to_a_song_boundary_sound_on_replay() {
        for ((looping, cross_boundary), steps) in [(true, true), (false, true), (true, false)].into_iter().flat_map(|case| [(case, false), (case, true)]) {
            let (mut app, _) = app("boundary-note");
            app.exec("options.recordSteps", json!({"on": steps}));
            app.exec("transport.mode", json!({"mode": "song"}));
            if looping {
                app.exec("transport.loop", json!({"start": 96, "end": 1536}));
            } else {
                app.exec("marker.add", json!({"tick": 1536, "kind": "end"}));
                app.session.with_renderer(|r| r.looping = false);
            }
            app.exec("options.blendNotes", json!({"on": false}));
            app.exec("transport.record", json!({}));
            app.exec("transport.seek", json!({"tick": 768}));
            app.exec("transport.play", json!({}));
            advance(&mut app, (1532 - 768) * 250);
            // One key released before the boundary, the other still held when it is crossed.
            app.play(60, true, None);
            app.play(60, false, None);
            app.play(64, true, None);
            if cross_boundary {
                advance(&mut app, 32 * 250);
            }
            app.exec("transport.stop", json!({}));
            advance(&mut app, 0);
            app.play(64, false, None);
            app.exec("transport.record", json!({"on": false}));
            app.exec("transport.clearLoop", json!({}));
            let at = if looping && cross_boundary { 96 } else { 1536 - STEP };
            let clip = app.session.project.clips.iter().find(|c| (c.start..c.end()).contains(&at)).unwrap();
            let start = at - clip.start + clip.offset;
            // As steps, the strikes share a step: the later one is its trigger.
            let both = if steps { vec![(start, 64, STEP)] } else { vec![(start, 60, STEP), (start, 64, STEP)] };
            assert_eq!(notes(&app), both, "looping {looping}, across {cross_boundary}, steps {steps}");
            app.exec("transport.seek", json!({"tick": at}));
            app.exec("transport.play", json!({}));
            let mut out = vec![0.0; 2 * 250 * STEP as usize];
            app.session.with_renderer(|r| r.render(&mut out));
            assert!(out.iter().any(|s| s.abs() > 0.01));
        }
    }

    #[test]
    fn armed_playback_extends_content_but_obeys_the_end_marker() {
        let (mut app, _) = app("end-marker");
        app.exec("transport.mode", json!({"mode": "song"}));
        app.exec("playlist.addClip", json!({"start": 0, "len": STEP}));
        app.exec("marker.add", json!({"tick": 2 * STEP, "kind": "end"}));
        app.exec("transport.record", json!({}));
        app.session.with_renderer(|r| r.looping = false);
        app.exec("transport.play", json!({}));
        advance(&mut app, 9000);
        assert!(app.transport.playing && app.transport.tick > f64::from(STEP));
        advance(&mut app, 9000);
        assert!(!app.transport.playing && app.transport.tick == f64::from(2 * STEP));
    }

    #[test]
    fn recording_audio_alone_leaves_the_notes_under_the_playhead() {
        // An input that opens, one that does not, and none at all (the web) after a count-in.
        for (input, precount) in [(Some(true), false), (Some(false), false), (None, true)] {
            let (app, dir) = app("audio-only");
            let mut app = match input {
                Some(opens) => app.with_audio_recorder(Box::new(Input(opens, Default::default(), None))),
                None => app,
            };
            app.exec("note.add", json!({"key": 60, "start": 0}));
            app.exec("playlist.addClip", json!({"start": 0}));
            app.exec("options.blendNotes", json!({"on": false}));
            app.exec("options.precount", json!({"on": precount}));
            app.exec("tools.recordAudio", json!({}));
            // Frame by frame, through any count-in bar and half a bar into the song.
            for frames in [0, 48000, 48000, 48000] {
                advance(&mut app, frames);
                app.record_audio();
            }
            assert!(app.rolling() && app.session.live.recording_pass() && app.take.is_some() == (input == Some(true)), "{input:?}");
            app.exec("transport.stop", json!({}));
            advance(&mut app, 0);
            app.record_audio();
            assert_eq!(notes(&app), [(0, 60, STEP)], "input: {input:?}");
            let _ = std::fs::remove_dir_all(dir);
        }
    }

    #[test]
    fn recording_automation_alone_leaves_the_notes_under_the_playhead() {
        let (mut app, _) = app("automation-only");
        app.exec("note.add", json!({"key": 60, "start": 0}));
        app.exec("playlist.addClip", json!({"start": 0}));
        app.exec("transport.mode", json!({"mode": "song"}));
        app.exec("options.blendNotes", json!({"on": false}));
        app.exec("options.recordAutomation", json!({"on": true}));
        app.exec("transport.record", json!({"on": true}));
        app.exec("transport.play", json!({}));
        advance(&mut app, 0);
        for volume in [0.3, 0.9] {
            advance(&mut app, 12000);
            app.exec("channel.set", json!({"channel": 0, "volume": volume, "drag": "fader"}));
        }
        advance(&mut app, 12000);
        app.exec("transport.stop", json!({}));
        advance(&mut app, 0);
        assert!(app.session.project.automation.first().is_some_and(|a| a.points.len() > 1), "the fader's moves are written");
        assert_eq!(notes(&app), [(0, 60, STEP)]);
    }

    #[test]
    fn a_short_note_that_starts_a_waiting_song_is_recorded_where_it_began() {
        let (mut app, _) = app("start-on-input-short");
        let bar = app.session.project.bar_ticks();
        app.exec("pattern.length", json!({"bars": 1}));
        app.exec("transport.mode", json!({"mode": "song"}));
        app.exec("options.blendNotes", json!({"on": false}));
        app.exec("options.startOnInput", json!({"on": true}));
        app.exec("transport.record", json!({"on": true}));
        app.exec("transport.seek", json!({"tick": 2 * bar}));
        app.exec("transport.play", json!({}));
        advance(&mut app, 1000);
        assert_eq!(app.lead, LeadIn::Input);
        // Down and up in the same poll of the MIDI input, before the next frame.
        app.play(60, true, None);
        app.play(60, false, None);
        advance(&mut app, 12000);
        app.exec("transport.stop", json!({}));
        advance(&mut app, 0);
        assert_eq!(notes(&app), [(0, 60, STEP)]);
        assert_eq!(app.session.project.clips.iter().map(|c| c.start).collect::<Vec<_>>(), [2 * bar]);

        app.exec("transport.record", json!({"on": false}));
        // Unarmed, Start on input would hold Play again: the replay is to start at once.
        app.exec("options.startOnInput", json!({"on": false}));
        app.exec("transport.seek", json!({"tick": 2 * bar}));
        app.exec("transport.play", json!({}));
        let mut out = vec![0.0; 2 * 6000];
        app.session.with_renderer(|r| r.render(&mut out));
        assert!(out.iter().any(|s| s.abs() > 0.01), "it sounds where the song began");
    }

    /// A MIDI input that hands over everything the test queued in one poll, sync messages too.
    pub(super) struct Queued(pub(super) std::rc::Rc<std::cell::RefCell<Vec<Vec<u8>>>>);

    impl midi::MidiInputHost for Queued {
        fn ports(&self) -> Vec<String> {
            vec!["In".into()]
        }

        fn open(&mut self, _: &std::collections::BTreeSet<String>) -> Result<(), String> {
            Ok(())
        }

        fn poll(&mut self) -> Vec<(Arc<str>, midi::MidiEvent)> {
            self.0.borrow_mut().drain(..).filter_map(|m| Some((Arc::from("In"), midi::MidiEvent::parse_at(&m, 0)?))).collect()
        }
    }

    #[test]
    fn a_note_in_the_poll_that_starts_the_song_is_recorded() {
        let queued = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
        let (app, _) = app("clock-continue");
        let mut app = app.with_midi_input(Box::new(Queued(queued.clone())));
        let bar = app.session.project.bar_ticks();
        app.exec("pattern.length", json!({"bars": 1}));
        app.exec("transport.mode", json!({"mode": "song"}));
        app.exec("options.midiClockIn", json!({"on": true}));
        app.exec("transport.record", json!({"on": true}));
        app.exec("transport.seek", json!({"tick": 2 * bar}));
        advance(&mut app, 0);
        let before = app.session.project.clone();
        // Continue and the first key arrive together, before any frame has seen the song playing.
        queued.borrow_mut().extend([vec![0xFB], vec![0x90, 60, 100]]);
        app.midi_input();
        advance(&mut app, 12000);
        queued.borrow_mut().push(vec![0x80, 60, 0]);
        app.midi_input();
        app.exec("transport.stop", json!({}));
        advance(&mut app, 0);
        assert_eq!(notes(&app), [(0, 60, 2 * STEP)]);
        assert_eq!(app.session.project.clips.iter().map(|c| c.start).collect::<Vec<_>>(), [2 * bar]);

        app.exec("transport.record", json!({"on": false}));
        app.exec("transport.seek", json!({"tick": 2 * bar}));
        app.exec("transport.play", json!({}));
        let mut out = vec![0.0; 2 * 6000];
        app.session.with_renderer(|r| r.render(&mut out));
        assert!(out.iter().any(|s| s.abs() > 0.01), "it sounds where the song continued");
        app.exec("transport.stop", json!({}));
        app.exec("edit.undo", json!({}));
        assert_eq!(app.session.project, before);
    }

    #[test]
    fn a_seek_during_the_lead_in_moves_where_the_take_begins() {
        for precount in [false, true] {
            let (mut app, _) = app("lead-in-seek");
            let bar = app.session.project.bar_ticks();
            app.exec("pattern.length", json!({"bars": 1}));
            app.exec("note.add", json!({"key": 70, "start": 300}));
            app.exec("playlist.addClip", json!({"start": 0}));
            // A short clip prepared at bar 3, which the take is to grow.
            app.exec("playlist.addClip", json!({"track": 3, "start": 2 * bar, "len": 48}));
            app.exec("transport.mode", json!({"mode": "song"}));
            app.exec("options.blendNotes", json!({"on": false}));
            app.exec(if precount { "options.precount" } else { "options.startOnInput" }, json!({"on": true}));
            app.exec("transport.record", json!({"on": true}));
            let before = app.session.project.clone();
            app.exec("transport.play", json!({}));
            advance(&mut app, 1000);
            app.exec("transport.seek", json!({"tick": 2 * bar}));
            advance(&mut app, 1000);
            assert!(app.lead != LeadIn::None && !app.session.live.recording_pass());
            if precount {
                // Through what is left of the count bar.
                advance(&mut app, 96000);
            }
            app.play(60, true, None);
            app.play(60, false, None);
            advance(&mut app, 12000);
            app.exec("transport.stop", json!({}));
            advance(&mut app, 0);
            assert_eq!(notes(&app), [(0, 60, STEP), (300, 70, STEP)], "precount: {precount}");
            let clips: Vec<_> = app.session.project.clips.iter().map(|c| (c.track, c.start, c.len)).collect();
            assert_eq!(clips, [(0, 0, bar), (3, 2 * bar, bar)], "precount: {precount}");
            app.exec("edit.undo", json!({}));
            assert_eq!(app.session.project, before);
        }
    }

    #[test]
    fn a_short_note_after_the_wrap_that_ends_the_take_is_not_written() {
        let (mut app, _) = app("wrap-ended-take");
        let bar = app.session.project.bar_ticks();
        app.exec("transport.mode", json!({"mode": "song"}));
        app.exec("transport.loop", json!({"start": 0, "end": bar}));
        app.exec("options.loopRecord", json!({"on": false}));
        app.exec("transport.record", json!({"on": true}));
        app.exec("transport.play", json!({}));
        advance(&mut app, 0);
        // The frame that sees the wrap ends the take, and the keys of its MIDI poll come after.
        advance(&mut app, bar as usize * 250 + 1000);
        assert!(app.recording && !app.session.live.recording_pass());
        app.play(60, true, None);
        app.play(60, false, None);
        advance(&mut app, 6000);
        app.exec("transport.stop", json!({}));
        advance(&mut app, 0);
        assert!(app.session.project.patterns.iter().all(|p| p.notes.values().all(Vec::is_empty)));
        assert!(app.session.project.clips.is_empty());
    }

    /// Record armed, the option on, and the transport as given: one frame of the recording logic.
    fn frame(app: &mut LoopcraftApp, playing: bool) {
        app.recording = true;
        app.transport.playing = playing;
        app.record_audio();
    }

    #[test]
    fn a_take_runs_from_play_to_stop_and_lands_in_the_playlist() {
        let dir = std::env::temp_dir().join(format!("loopcraft-ui-take-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let mut app = LoopcraftApp::new(Session::default());
        app.session.path = Some(dir.join("song.loopproj").to_string_lossy().into_owned());
        let channels = app.session.project.channels.len();

        // No input (web, headless): the option says so and switches itself off.
        app.session.record_audio = true;
        frame(&mut app, true);
        assert!(!app.session.record_audio && app.status.contains("audio input") && app.take.is_none());
        frame(&mut app, false);

        // An input that cannot be opened is a message, and nothing is recorded.
        app = app.with_audio_recorder(Box::new(Input(false, Default::default(), None)));
        app.session.execute("transport.mode", &json!({"mode": "song"})).unwrap();
        app.session.record_audio = true;
        frame(&mut app, true);
        assert!(app.status.contains("no audio input device") && app.take.is_none());
        frame(&mut app, false);
        assert_eq!(app.session.project.channels.len(), channels);

        // Pattern mode has no playlist position to record at.
        app = app.with_audio_recorder(Box::new(Input(true, Default::default(), None)));
        app.session.song_mode = false;
        frame(&mut app, true);
        assert!(app.status.contains("song mode") && app.take.is_none());
        frame(&mut app, false);

        app.session.song_mode = true;
        app.session.execute("transport.seek", &json!({"tick": 192})).unwrap();
        frame(&mut app, true);
        frame(&mut app, true);
        assert_eq!((app.take, app.session.project.channels.len()), (Some(192.0), channels), "capturing, nothing committed yet");
        frame(&mut app, false);
        let (project, clip) = (app.session.project.clone(), app.session.project.clips.last().cloned().unwrap());
        assert_eq!((project.channels.len(), project.channels.last().unwrap().name.as_str(), clip.start), (channels + 1, "Take 1", 192));
        assert!(app.take.is_none() && app.status.is_empty());

        // Disarming Record ends a take too.
        frame(&mut app, true);
        app.recording = false;
        app.record_audio();
        assert_eq!(app.session.project.channels.len(), channels + 2);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// A file as the windowing backend hands it over: only its path is asked for.
    #[derive(Debug)]
    struct Dropped(std::path::PathBuf);

    impl egui::DroppedFile for Dropped {
        fn path(&self) -> &std::path::Path {
            &self.0
        }

        fn bytes(&self) -> Result<Vec<u8>, String> {
            Err("not read".into())
        }
    }

    #[test]
    fn a_dropped_soundfont_gets_its_player_and_a_dropped_project_asks_about_unsaved_work() {
        let mut app = LoopcraftApp::new(Session::default());
        let ctx = egui::Context::default();
        let drop = |app: &mut LoopcraftApp, path: &str| {
            let file: egui::DroppedFileHandle = std::sync::Arc::new(Dropped(path.into()));
            ctx.begin_pass(egui::RawInput { dropped_files: vec![file], ..Default::default() });
            app.dropped_files(&ctx);
            // No renderer to hand the font atlas to.
            ctx.end_pass().textures_delta.clear();
        };
        // As out of the browser: a SoundFont is no sample to decode. (The file is not there: the channel waits for it.)
        drop(&mut app, "Grand Piano.SF2");
        let added = app.session.project.channels.last().unwrap();
        assert_eq!((added.plugin.kind, added.name.as_str(), added.plugin.sample.as_str()), (PluginKind::SoundFont, "Grand Piano", "Grand Piano.SF2"));
        // A project is asked about first: the question holds the command that would open it.
        let project = app.session.project.clone();
        drop(&mut app, "another song.loopproj");
        let asked = matches!(&app.confirm, Some(Confirm::Unsaved(then, params)) if then == "file.open" && params["path"] == "another song.loopproj");
        assert!(asked && app.session.project == project && app.session.dirty, "{}", app.status);
    }

    #[test]
    fn a_package_opens_by_ctrl_o_and_every_way_in_asks_about_unsaved_work_first() {
        use crate::tests_journeys::{chord, listen, project, rms, start_answering, write_tone};
        let (mut rig, dir, answers) = start_answering("open package", |_| {});
        // A package of a beat on a sample whose file is gone since.
        let tone = dir.join("tone.wav");
        write_tone(&tone, 0.5);
        rig.run("channel.add", json!({"kind": "sampler", "sample": tone.to_str().unwrap()}));
        rig.run("channel.step", json!({"step": 0}));
        let package = dir.join("song.zip");
        rig.run("file.exportZip", json!({"path": package.to_str().unwrap()}));
        std::fs::remove_file(&tone).unwrap();
        let unpacked = dir.join("song_unpacked");
        // The open project has work that is not saved.
        rig.run("transport.tempo", json!({"bpm": 133}));
        let (before, history) = (project(&rig), rig.app().session.history().0);
        let kept = |rig: &rig::Rig, way: &str| {
            let app = rig.app();
            assert!(project(rig) == before && app.session.history().0 == history && app.session.dirty, "{way}: {}", app.status);
            assert!(!unpacked.exists() && !rig.has("confirm.cancel"), "{way}: nothing is unpacked");
        };

        // Cancelled by every way in: Ctrl+O, the menu's own item and a drop on the window.
        chord(&mut rig, "ctrl", "O");
        rig.click("confirm.cancel");
        kept(&rig, "Ctrl+O");
        rig.click("menu.file");
        rig.click("menu.file.openZip");
        rig.click("confirm.cancel");
        kept(&rig, "File > Open zipped loop package");
        rig.h.input_mut().dropped_files.push(std::sync::Arc::new(Dropped(package.clone())));
        rig.frames(2);
        rig.click("confirm.cancel");
        kept(&rig, "drop");

        // A zip without a project is reported, and the open project stays.
        let empty = dir.join("empty.zip");
        std::fs::write(&empty, [&b"PK\x05\x06"[..], &[0; 18]].concat()).unwrap();
        answers.borrow_mut().push_back(empty.to_str().unwrap().to_string());
        chord(&mut rig, "ctrl", "O");
        rig.click("confirm.dontsave");
        assert!(rig.app().status.contains("empty.zip"), "{}", rig.app().status);
        kept(&rig, "a zip without a project");

        // Accepted through Ctrl+O: the packaged sample plays, and the project is untitled.
        answers.borrow_mut().push_back(package.to_str().unwrap().to_string());
        chord(&mut rig, "ctrl", "O");
        rig.click("confirm.dontsave");
        let app = rig.app();
        assert!(app.session.path.is_none() && !app.session.dirty && app.session.project.tempo != 133.0, "{}", app.status);
        assert!(app.session.project.channels.iter().any(|c| std::path::Path::new(&c.plugin.sample).starts_with(&unpacked)));
        rig.click("transport.play");
        let sound = listen(&mut rig, 0.3);
        rig.click("transport.stop");
        assert!(rms(&sound, 0.0, 0.2) > 0.05, "the packaged tone plays");
        // Save asks where to keep it (the host's dialog), and does not write over the package.
        chord(&mut rig, "ctrl", "S");
        let saved = dir.join("picked 1.loopproj");
        assert!(saved.is_file() && rig.app().session.path.as_deref() == saved.to_str(), "{}", rig.app().status);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn with_context_installs_fonts_so_the_first_pass_draws_the_workspace() {
        let ctx = egui::Context::default();
        let app = LoopcraftApp::new(Session::default()).with_context(&ctx);
        assert!(app.styled && app.fonts_ready);
        let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
            // Fonts installed before the first pass are active on pass 0 (including custom families).
            let galley = ui.ctx().fonts_mut(|f| f.layout_no_wrap("LoopCraft".into(), t::display(14.0), t::TEXT()));
            assert!(galley.size().x > 0.0);
        });
        assert!(!output.textures_delta.set.is_empty());
        // No renderer to hand the font atlas to.
        output.textures_delta.clear();
    }
}

#[cfg(not(target_arch = "wasm32"))]
pub mod updates;

/// A frame capture for a `ui.screenshot`, as the window hands it to its [`egui::ScreenshotCallback`].
pub(crate) type Capture = std::sync::Arc<std::sync::Mutex<Option<std::sync::Arc<egui::ColorImage>>>>;

/// What a copy or cut of ours leaves on the system clipboard ([`LoopcraftApp::clipboard_after_frame`]).
pub(crate) const CLIPBOARD_TEXT: &str = "LoopCraft selection";

/// The first copy, cut or paste among `events` from `from` on: where its gesture starts and
/// where its copy, cut or paste event is. A Ctrl/Cmd press of C, X or V is one too: on its own
/// (Ctrl+Shift+V comes as its key), or with the event a browser sends for it while the key is
/// down, one gesture. (Its key let go of, or the pointer moved, a later event is another.)
fn gesture(events: &[egui::Event], from: usize) -> Option<(usize, usize)> {
    use egui::{Event, Key};
    let event_of = |e: &Event| match e {
        Event::Copy => Some(Key::C),
        Event::Cut => Some(Key::X),
        Event::Paste(_) | Event::PasteImage(_) => Some(Key::V),
        _ => None,
    };
    let press_of = |e: &Event| match e {
        Event::Key { key: key @ (Key::C | Key::X | Key::V), pressed: true, modifiers, .. } if modifiers.command => Some(*key),
        _ => None,
    };
    let either = |e: &Event| event_of(e).is_some() || press_of(e).is_some();
    let start = from + events.get(from..)?.iter().position(either)?;
    let Some(letter) = press_of(&events[start]) else { return Some((start, start)) };
    let next = events[start + 1..].iter().position(either).map(|n| start + 1 + n);
    let apart = |e: &Event| {
        control::is_pointer(e)
            || matches!(e, Event::PointerGone | Event::Key { key: Key::Tab, pressed: true, .. })
            || matches!(e, Event::Key { key, pressed: false, .. } if *key == letter)
    };
    let paired = next.filter(|n| event_of(&events[*n]) == Some(letter) && !events[start + 1..*n].iter().any(apart));
    Some((start, paired.unwrap_or(start)))
}

/// The presses of C, X and V that `events` stand for. The window system hands Ctrl+C, Ctrl+X and
/// Ctrl+V (Cmd on macOS; Ctrl+Insert, Shift+Insert and Shift+Delete on Windows) to egui as copy,
/// cut and paste, the presses lost; what Edit ▸ Copy, Cut and Paste and the editors' own
/// clipboard keys answer to is the keys. A browser sends the press as well as the event: an event
/// whose press is among `events` stands for nothing more.
///
/// Each event goes with what was held when it came (`held` as the events begin, then each change
/// among them): with Ctrl (Cmd) all of it, so Ctrl+Shift+V stays itself; without (Shift+Insert,
/// the Paste key) plain Ctrl.
///
/// A paste with an image and no text on the system clipboard (`PasteImage`) is a paste too: our
/// copied notes are pasted whatever another app has put there since. shortcut: egui-winit drops
/// a Ctrl+V while the clipboard holds neither text nor an image (only files, say), and sends
/// nothing for it but the key's release: such a paste is not recognised.
pub(crate) fn clipboard_keys(events: &[egui::Event], mut held: egui::Modifiers) -> Vec<egui::Event> {
    use egui::{Event, Key, Modifiers};
    let sent = |of: Key| events.iter().any(|e| matches!(e, Event::Key { key, pressed: true, modifiers, .. } if *key == of && modifiers.command));
    let mut keys = Vec::new();
    for event in events {
        let key = match event {
            Event::ModifiersChanged(now) => {
                held = *now;
                continue;
            }
            Event::Copy => Key::C,
            Event::Cut => Key::X,
            Event::Paste(_) | Event::PasteImage(_) => Key::V,
            _ => continue,
        };
        if sent(key) {
            continue;
        }
        let modifiers = if held.command { held } else { Modifiers::COMMAND };
        keys.extend([true, false].map(|pressed| Event::Key { key, physical_key: None, pressed, repeat: false, modifiers }));
    }
    keys
}
