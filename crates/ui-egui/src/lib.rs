//! The LoopCraft egui frontend. A thin shell over [`loopcraft_engine::Session`]: panels read the
//! project and dispatch commands; nothing here owns document state. The same [`LoopcraftApp`] runs
//! in the desktop app, the web app and the headless snapshot harness, hosted by the framework
//! runtime, and is fully drivable through the framework control channel
//! ([`LoopcraftApp::attach_control`]: commands, state inspection, synthetic pointer and keyboard input).
#![deny(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::unimplemented, clippy::todo, clippy::unreachable)]

use std::sync::Arc;

use craft::host::target::Backend;
use craft::keymap::{Binding, Chord, CommandDef, CommandRef, Key, Keymap, ModalRule, Mods, Overrides, Platform, Scope, Scopes};
use craft::ui::contract::Tracked;
use craft::ui::runtime::commands::{
    AppCatalog, ClipItem, ClipboardHandle, CommandGate, CommandInput, CommandSet as _, CommandState, CommandStates, FirePhase, PlayedKeys, WindowCommand,
    binds_scoped,
};
use craft::ui::runtime::env::{RootEnv, WindowKey};
use craft::ui::runtime::frame::FrameInput;
use craft::ui::runtime::windows::WindowHost;
use craft::ui::shell::{AppShell, Slot, SlotSize, embed, slots};
use loopcraft_engine::pianoroll::{InputKeys, InputSource};
use loopcraft_engine::views::Layout;
use loopcraft_engine::{
    COMMANDS, Held, Session, Snapshot, prefs,
    recopts::{HeldChannel, LeadIn},
};
use loopcraft_project::STEP;
use serde_json::{Value, json};

mod audioedit;
mod autocurve;
mod autoedit;
mod browser;
mod composer;
mod control;
mod controllers;
mod desk;
mod dialogs;
mod dock;
mod export;
mod file_settings;
mod gesture;
mod glyphs;
mod grid;
mod in_use;
mod jobs;
mod looks;
mod markerlane;
mod menus;
pub mod midi;
mod midiimport;
mod mixer;
mod overview;
mod pads;
mod patterns;
mod payload;
#[cfg(test)]
mod perf;
mod perform;
mod piano;
mod pianotools;
mod pickers;
mod playlist;
mod plots;
mod plugin;
mod plugin_manage;
mod plugin_picker;
mod project_picker;
mod rack;
mod readout;
mod recording;
mod render;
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
mod tests_grants;
#[cfg(test)]
mod tests_journeys;
#[cfg(test)]
mod tests_journeys2;
#[cfg(test)]
mod tests_keyboard;
#[cfg(test)]
mod tests_stack;
pub mod theme;
mod toolbar;
mod typing;
mod welcome;
mod widgets;
mod workspace;

pub(crate) use dialogs::FileDialog;
pub(crate) use payload::DragPayload;

/// The reader of the system's appearance a host hands [`LoopcraftApp::install`].
pub use craft::platform::appearance::SystemReader;
/// Expose the installed desk's controls to assistive technology beside the browser canvas.
#[cfg(target_arch = "wasm32")]
pub use craft::ui::runtime::egui::plugin::attach_accessibility_canvas;
pub use loopcraft_engine::recording::TakeFile;
pub use recording::{InputInfo, Latency, Monitored};

/// The id every OS window of the app carries (dock icon, Wayland compositor rules).
// The nightly build's id lives in the launcher, which this crate cannot read: the launcher sets the
// root window's own id, so only child windows carry this one.
const APP_ID: &str = "ai.storyteller.loopcraft";

/// The system audio input, supplied by hosts that have one. `start` begins a take (opening the
/// device if it is not open: the moment the system may ask the user for the microphone) into
/// `file`: the host tells it the device's format (`TakeFile::begin`) and writes every channel of
/// what it hears to it as it comes, away from its audio callback. `stop` ends the take and hands
/// the file back.
pub trait AudioRecorder {
    fn start(&mut self, file: TakeFile) -> Result<(), String>;
    fn stop(&mut self) -> Result<TakeFile, String>;
    /// Whether the round-trip take can be read once the listening interval has elapsed.
    /// Live inputs write as they go. A host delivering a whole block can defer the read
    /// until that block arrives, without blocking the window.
    fn measurement_ready(&self) -> bool {
        true
    }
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

/// What a copy or cut of ours leaves on the system clipboard: the window system turns Ctrl+V into
/// a paste only while the clipboard holds something, so copied notes and clips paste back whatever
/// the clipboard held before.
pub(crate) const CLIPBOARD_TEXT: &str = "LoopCraft selection";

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
    /// Stereo peaks measured at the host's output, when it meters the master itself.
    /// These drive the display only and never feed the playback signal.
    fn master_levels(&self) -> Option<[f32; 2]> {
        None
    }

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
/// `plugin::follow_windows` follows as the project changes.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, craft::ui::contract::PlainData, serde::Serialize, serde::Deserialize)]
pub(crate) enum PluginTarget {
    Channel(u32),
    Effect(usize, usize),
}

/// The panels of the desk's dock: the four workspace windows, the browser and the plugin editors.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, craft::ui::contract::PlainData, serde::Serialize, serde::Deserialize)]
pub(crate) enum Panel {
    Playlist,
    PianoRoll,
    Rack,
    Mixer,
    /// The browser, a panel of the dock.
    Browser,
    /// A plugin's editor, a floating group.
    Plugin(PluginTarget),
}

impl Panel {
    /// The four workspace windows: the ones the window keys show and hide.
    const ALL: [Panel; 4] = [Panel::Playlist, Panel::PianoRoll, Panel::Rack, Panel::Mixer];

    /// The panel's name in its title and tab. A plugin editor's group is titled by the plugin
    /// (`plugin::title`), this is only its kind.
    pub(crate) fn title(self) -> &'static str {
        match self {
            Panel::Playlist => "Playlist",
            Panel::PianoRoll => "Piano roll",
            Panel::Rack => "Channel rack",
            Panel::Mixer => "Mixer",
            Panel::Browser => "Browser",
            Panel::Plugin(_) => "Plugin",
        }
    }

    /// The panel's part of its automation keys (`panel.<id>.tab`). A plugin editor has no fixed
    /// one: the desk keys each by its target.
    pub(crate) fn id(self) -> &'static str {
        match self {
            Panel::Playlist => "playlist",
            Panel::PianoRoll => "pianoRoll",
            Panel::Rack => "channelRack",
            Panel::Mixer => "mixer",
            Panel::Browser => "browser",
            Panel::Plugin(_) => "plugin",
        }
    }

    /// The window key and command that shows and hides it.
    fn of_command(id: &str) -> Option<Panel> {
        Panel::ALL.into_iter().find(|p| p.command() == Some(id))
    }

    /// The command that shows and hides it; a plugin editor has none of its own.
    fn command(self) -> Option<&'static str> {
        match self {
            Panel::Playlist => Some("view.playlist"),
            Panel::PianoRoll => Some("view.pianoRoll"),
            Panel::Rack => Some("view.channelRack"),
            Panel::Mixer => Some("view.mixer"),
            Panel::Browser => Some("view.browser"),
            Panel::Plugin(_) => None,
        }
    }
}

#[derive(Default)]
pub(crate) struct Transport {
    pub playing: bool,
    pub tick: f64,
}

/// Where the first pass of `events` ends if they need more than one: after a pointer button, and before a Tab that comes
/// after other keys, as it moves the focus. The repeats of a held Tab share a pass.
fn end_of_pass(events: &[egui::Event]) -> Option<usize> {
    let mut has_keys = false;
    events.iter().enumerate().find_map(|(at, event)| match event {
        egui::Event::PointerButton { .. } => Some(at + 1),
        egui::Event::Key { key: egui::Key::Tab, pressed: true, .. } => has_keys.then_some(at),
        _ => {
            has_keys |= matches!(event, egui::Event::Key { .. } | egui::Event::Text(_));
            None
        }
    })
}

/// Whether `event` is a press, typing, scrolling or what a screen reader does. (A pointer that only moves asks for nothing.)
fn is_deliberate(event: &egui::Event) -> bool {
    use egui::Event::{AccessKitActionRequest, Key, MouseWheel, PointerButton, Text, Touch};
    matches!(event, PointerButton { .. } | Key { .. } | Text(_) | MouseWheel { .. } | Touch { .. } | AccessKitActionRequest(_))
}

/// The binding a shortcut as the preferences spell it (`Ctrl+Shift+K`, see
/// [`control::parse_shortcut`]) stands for on `platform`; `None` for no shortcut, or one the
/// keymap has no key for.
fn binding_of(text: &str, platform: Platform) -> Option<Binding> {
    let shortcut = control::parse_shortcut(text)?;
    let key = Key::from_egui(shortcut.logical_key)?;
    Some(Binding::new(Chord::new(Mods::from_egui(&shortcut.modifiers, platform), key)))
}

/// The keymap scope of the piano roll's grid: its body's command scope (`piano::PianoCommand`).
const PIANO_ROLL: &str = loopcraft_engine::pianoroll::PIANO_ROLL;

/// Where the engine command `id` fires: the piano grid's commands (`gridkeys`) only in the piano
/// roll and the playlist grid's (including Quantize clips) only in the
/// playlist, each of which runs them at its cursor, so their keys are free everywhere else; the
/// rest anywhere.
fn scope_of(id: &str) -> Scope {
    let panel = if loopcraft_engine::gridkeys::on_grid(id) || COMMANDS.iter().any(|c| c.id == id && c.scope == PIANO_ROLL) {
        Some(PIANO_ROLL)
    } else if COMMANDS.iter().any(|c| c.id == id && prefs::on_playlist(c)) {
        Some(playlist::SCOPE.name())
    } else {
        None
    };
    panel.map_or_else(Scope::app, |name| Scope::new(name).unwrap_or_else(Scope::app))
}

/// Whether the engine command `id` belongs to a panel's grid, which runs it at its cursor: its
/// shortcut fires there, never as a plain command ([`LoopcraftApp::run_fired`]).
fn on_a_grid(id: &str) -> bool {
    loopcraft_engine::gridkeys::on_grid(id) || COMMANDS.iter().any(|c| c.id == id && (prefs::on_playlist(c) || !c.scope.is_empty()))
}

/// What a command's result warns about (a file it could not read or play, a setting it could not
/// save, what it left out of a project), for the status line; empty for none.
fn warned(v: &Value) -> String {
    let said: Vec<&str> = v["warning"].as_str().into_iter().chain(v["warnings"].as_array().into_iter().flatten().filter_map(Value::as_str)).collect();
    said.join("; ")
}

/// `secs` as the hint bar and the song position show real time: minutes:seconds:centiseconds,
/// `0:04:00`. A whole centisecond that float arithmetic leaves a hair short of stays whole.
pub(crate) fn clock_time(secs: f64) -> String {
    let cs = (secs.max(0.0) * 100.0 + 1e-6) as u64;
    format!("{}:{:02}:{:02}", cs / 6000, cs / 100 % 60, cs % 100)
}

/// An engine command as the keymap knows it: in its scope, under its menu path, bound to its own
/// shortcut.
fn command_def(command: &loopcraft_engine::Command, platform: Platform) -> CommandDef {
    // The tool windows are modeless: the desk's keys and shortcuts work beside an open one. Under a modal dialog the
    // command gate holds them (`LoopcraftApp::before_input`).
    let mut def = CommandDef::new(CommandRef::new(command.id), command.label, scope_of(command.id)).with_modal(ModalRule::InDialogs);
    // The roll claims colour commands under the pointer, even when another grid has focus.
    // Leave their bindings available for rebinding and avoid also firing at keyboard focus.
    if command.scope == PIANO_ROLL {
        def = def.with_dispatch(craft::keymap::Dispatch::App);
    }
    if !command.menu.is_empty() {
        def = def.with_path(command.menu.split('/').map(str::to_string).collect());
    }
    match binding_of(command.shortcut, platform) {
        Some(binding) => def.with_default(binding),
        None => def,
    }
}

/// Every command the keymap and the app catalog know: the engine's, then the user's `scripts`
/// ([`scripts::Listed`]).
fn catalog_defs(scripts: &[String], platform: Platform) -> Vec<CommandDef> {
    COMMANDS.iter().map(|c| command_def(c, platform)).chain(scripts::defs(scripts)).collect()
}

/// The user's shortcuts (the preferences' `shortcuts`, which keep only what differs from a
/// command's own, and `script_shortcuts`, by script name) as keymap overrides. An empty one is no
/// shortcut; one the keymap cannot read is left to the command's own.
fn shortcut_overrides(prefs: &prefs::Prefs, platform: Platform) -> Overrides {
    let mut overrides = Overrides::new();
    for (id, text) in &prefs.shortcuts {
        let texts = match binding_of(text, platform) {
            Some(binding) => vec![binding.text(&scope_of(id))],
            None if text.trim().is_empty() => Vec::new(),
            None => continue,
        };
        overrides.insert(id.clone(), texts);
    }
    scripts::bind(&prefs.script_shortcuts, platform, &mut overrides);
    overrides
}

/// The keymap and the runtime's app catalog of `defs`, at catalog generation `generation`, with
/// the user's shortcuts over them; and what to tell when the catalog refused them.
fn command_tables(defs: Vec<CommandDef>, generation: u64, prefs: &prefs::Prefs, platform: Platform) -> (Keymap, Option<AppCatalog>, String) {
    // The panels' command sets (playlist, piano roll, audio and automation editors) are joined to
    // this catalog by the runtime, under their own scopes, from their derive.
    let scopes = Scopes::new().with_labelled_panel(PIANO_ROLL, "Piano roll").with_labelled_panel(playlist::SCOPE.name(), "Playlist");
    let keymap = Keymap::new(defs.clone(), scopes, platform).with_overrides(shortcut_overrides(prefs, platform));
    // A refused catalog leaves every engine shortcut and menu state out: the hint well says why.
    // Alt+F8 is the browser's key, as in every version of the app: the framework's keyboard
    // resize of a floating window gives it up (its title-row menu still offers Size). Shift+Alt+T
    // adds a time signature change: the framework's Saturation blend mode, which no panel here
    // offers, gives it up too.
    match AppCatalog::new(defs, generation) {
        Ok(catalog) => {
            let catalog = catalog.replace_defaults(WindowCommand::Size.id(), Vec::new()).replace_defaults("blendMode.saturation", Vec::new());
            (keymap, Some(catalog), String::new())
        }
        Err(error) => (keymap, None, format!("The commands' shortcuts and menu states are not available: {error}")),
    }
}

type MidiSource = Option<(Arc<str>, u8)>;

/// Pitch, original instrument, recording start, velocity, physical input and renderer strike ID.
#[derive(Clone, Debug)]
struct HeldKey(u8, HeldChannel, Option<f64>, Option<f32>, MidiSource, u64);

pub struct LoopcraftApp {
    waiting_input: Vec<egui::Event>,
    /// The events of the last frame, if it ran no pass: they come again before the new ones.
    unpassed_input: Vec<egui::Event>,
    late_input: bool,
    refresh_clip_hits: bool,
    /// Escape in the part of the input queue shown this frame, before key dispatch.
    gesture_escape: bool,
    /// The update check and install, run by `dialogs::show`.
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) updates: updates::Updates,
    pub session: Session,
    /// The framework control channel and the server that feeds it, once a host attached them.
    control: Option<control::Control>,
    /// The host window has no system frame: the desk bar is the title bar.
    chrome: bool,
    /// Last command error, shown in the hint well until the next hint.
    pub(crate) status: String,
    /// The hint of what the pointer is on, as the last pass left it.
    hovered_hint: Option<Arc<str>>,
    /// Something to tell that is no error (what a controller is waited for, what was last
    /// tweaked): shown in the hint well as plain lettering, until the next command.
    pub(crate) notice: String,
    pub(crate) transport: Transport,
    /// Smoothed mixer meters.
    pub(crate) meters: Vec<[f32; 2]>,
    pub(crate) mixer: mixer::State,
    pub(crate) plugin_windows: Vec<PluginTarget>,
    /// The project the open plugin windows were last checked against.
    pub(crate) plugins_held: Held,
    pub(crate) piano: piano::View,
    pub(crate) playlist: playlist::View,
    /// The automation point the playlist's point menu is for, and the one its last click added.
    pub(crate) curves: autocurve::Picked,
    /// This frame's clock reading, in seconds.
    now: f64,
    recovery: bool,
    /// When the recovery copy was last written (`dialogs::autosave`).
    pub(crate) last_autosave: f64,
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
    next_lap: Vec<(HeldChannel, Value, u32)>,
    /// Notes held on the typing keyboard and on MIDI inputs: the note, its channel, the tick it
    /// went down (`None` when it is not to be recorded, or Record as steps wrote it then) and how
    /// hard (see [`LoopcraftApp::input_key`]).
    held: Vec<HeldKey>,
    /// The MIDI channels whose sustain pedal is down, and the keys let go while one is, still
    /// sounding on their channel.
    pedal: Vec<u8>,
    sustained: Vec<(u8, HeldChannel, MidiSource)>,
    /// The keys and on-screen note controls down on each channel, and the pitch each sounds.
    keyed: Vec<(HeldChannel, MidiSource, InputKeys)>,
    /// The typing keyboard's keys that are down.
    typing: typing::TypingKeys,
    /// Keys held on the rack preview's MIDI channel (see [`rack::midi`]).
    previewed: Vec<rack::Previewed>,
    /// The channel a MIDI keyboard's pitch wheel bent, while it is off its middle, and the MIDI
    /// channel of that wheel.
    bent: Option<(usize, u8)>,
    /// Where that wheel stands (-1 to 1).
    wheel: f32,
    /// Why a wheel or a controller was not written, until the frame tells it ([`Self::tell_unwritten`]).
    unwritten: Option<String>,
    /// The engine's commands and the user's scripts with their bindings, the user's shortcuts over
    /// them: what the shortcuts page shows ([`LoopcraftApp::keymap`]) and the runtime fires.
    keymap: Keymap,
    /// The same commands as the runtime's app catalog; `None` only if the catalog refused them.
    catalog: Option<AppCatalog>,
    /// The user's scripts the keymap and the catalog list.
    scripts: scripts::Listed,
    /// The catalog's generation: it changes with every listing.
    generation: u64,
    /// The commands' states as the menus and keys show them, handed to the runtime every frame.
    commands: Tracked<CommandStates>,
    /// The app's services (files, jobs), the same `Arc` every frame until a service is switched.
    host: Arc<craft::host::Host>,
    /// The native file panels behind the host's file service, from hosts that show them: pumped
    /// once a frame after the UI pass.
    #[cfg(not(target_arch = "wasm32"))]
    file_panels: Option<craft::dialogs::service::FilePanels>,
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
    /// The readings of the load well in the desk bar ([`toolbar`]).
    pub(crate) load_meter: toolbar::LoadMeter,
    pub(crate) settings: settings::State,
    pub(crate) controllers: controllers::State,
    /// The render strip: what it has told of and what waits for the renders to end.
    pub(crate) jobs: jobs::State,
    /// Whether the rack shows the graph editor, and what its bars edit. Not saved.
    pub(crate) rack_graph: bool,
    pub(crate) rack_graph_kind: rack::Graph,
    rack_stroke: rack::StepStroke,
    /// When each channel last changed.
    rack_stamps: dock::Stamps,
    /// Which player's preset menu was visible, for its button's expanded state.
    pub(crate) soundfont_menu: Option<usize>,
    /// What is typed into the SoundFont preset menu's search box.
    pub(crate) soundfont_search: String,
    /// The page each open plugin editor shows.
    pub(crate) plugin_pages: std::collections::HashMap<PluginTarget, usize>,
    /// The pad each drum kit shows (by channel id), and the pad copied (channel id and pad).
    pub(crate) pad_selected: std::collections::HashMap<u32, usize>,
    pub(crate) pad_copied: Option<(u32, usize)>,
    /// Whether a copy or cut of this pass took something: the end of the pass leaves
    /// [`CLIPBOARD_TEXT`] on the clipboard for it.
    copied: bool,
    /// The panels and floating groups, through the framework dock.
    pub(crate) desk: dock::Desk,
    /// The browser panel's state.
    pub(crate) browser: browser::Browser,
    /// The keyboard's line in each column of the welcome window.
    pub(crate) welcome_leads: [Option<usize>; 3],
    /// The File settings window's state.
    pub(crate) file_settings: file_settings::State,
    /// The scripts window's prompt.
    pub(crate) script_prompt: scripts::Prompt,
    /// The one pick the host has outstanding, and what its answer runs.
    pub(crate) pick: Option<(craft::host::PickId, dialogs::Waiting<dialogs::Then>)>,
    /// Every hosted dialog of the app.
    pub(crate) dialogs: craft::ui::dialog::DialogHost,
    /// What the open dialogs go on to run, the pick asked for and the chosen exit.
    pub(crate) pending: dialogs::Pending,
}

/// What the commands the desk's keys run say they do: the key's hover text and the hint well's
/// line while the pointer is on it, and the second line of their menu items' tooltips.
const COMMAND_HINTS: &[(&str, &str)] = &[
    ("options.project", "Project settings: name the project"),
    ("options.metronome", "Metronome: right-click to choose the sound"),
    ("options.startOnInput", "Start on input: recording waits for the first note or sound"),
    ("options.precount", "Recording precount: count bars before recording. Right-click to choose how many"),
    ("options.blendNotes", "Blend recorded notes: a new take adds to the notes already there"),
    ("options.loopRecord", "Loop record: the pattern keeps looping while recording"),
    ("transport.panic", "Stop sound"),
    ("edit.undo", "Undo"),
    ("edit.redo", "Redo"),
    ("edit.cut", "Cut the selected notes"),
    ("options.recordAudio", "Record audio input: recording takes the audio input into the playlist"),
    ("file.save", "Save the project"),
    ("file.export", "Export the song as a WAV file"),
    ("options.files", "Project info and file settings"),
    ("options.typingKeyboard", "Typing keyboard to piano"),
    ("options.stepEdit", "Step edit: notes played while recording is armed go in at the cursor, which steps on"),
    ("pattern.add", "New pattern"),
    ("view.playlist", "View playlist"),
    ("view.pianoRoll", "View piano roll"),
    ("view.channelRack", "View channel rack"),
    ("view.mixer", "View mixer"),
    ("view.browser", "View browser"),
    ("view.pluginPicker", "Plugin picker"),
    ("tools.browserFind", "Search"),
];

impl LoopcraftApp {
    /// Show the last update's result once the native window begins drawing.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn show_update_outcome_on_start(&mut self) {
        self.updates.startup();
    }

    pub fn new(session: Session) -> Self {
        #[cfg(test)]
        rig::scratch_data();
        let platform = Platform::current();
        let prefs = prefs::stored();
        let mut scripts = scripts::Listed::default();
        scripts.refresh(&session, false, 0.0);
        let generation = 1;
        let (keymap, catalog, status) = command_tables(catalog_defs(scripts.names(), platform), generation, &prefs, platform);
        let desk = dock::Desk::from_view(&session.view);
        let app = craft::host::AppInfo { id: "loopcraft", name: "LoopCraft", version: env!("CARGO_PKG_VERSION") };
        LoopcraftApp {
            #[cfg(not(target_arch = "wasm32"))]
            updates: Default::default(),
            session,
            control: None,
            chrome: false,
            status,
            hovered_hint: None,
            notice: String::new(),
            transport: Transport::default(),
            meters: Vec::new(),
            mixer: mixer::State::default(),
            plugin_windows: Vec::new(),
            plugins_held: Held::default(),
            piano: piano::View::default(),
            playlist: playlist::View::default(),
            waiting_input: Vec::new(),
            unpassed_input: Vec::new(),
            late_input: false,
            refresh_clip_hits: false,
            gesture_escape: false,
            curves: autocurve::Picked::default(),
            now: 0.0,
            recovery: false,
            last_autosave: 0.0,
            recording: false,
            lead: LeadIn::None,
            pass: (None, 0.0),
            recording_move: None,
            next_lap: Vec::new(),
            held: Vec::new(),
            pedal: Vec::new(),
            sustained: Vec::new(),
            keyed: Vec::new(),
            typing: typing::TypingKeys::default(),
            previewed: Vec::new(),
            bent: None,
            wheel: 0.0,
            unwritten: None,
            keymap,
            catalog,
            scripts,
            generation,
            commands: Tracked::default(),
            host: Arc::new(craft::host::Host::builder(app).build()),
            #[cfg(not(target_arch = "wasm32"))]
            file_panels: None,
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
            rack_graph: false,
            rack_stroke: rack::StepStroke::default(),
            rack_stamps: dock::Stamps::default(),
            rack_graph_kind: rack::Graph::default(),
            soundfont_menu: None,
            soundfont_search: String::new(),
            plugin_pages: Default::default(),
            pad_selected: Default::default(),
            pad_copied: None,
            copied: false,
            desk,
            browser: Default::default(),
            welcome_leads: welcome::LEADS_ON_OPEN,
            file_settings: Default::default(),
            script_prompt: Default::default(),
            pick: None,
            dialogs: craft::ui::dialog::DialogHost::new(),
            pending: Default::default(),
        }
    }

    /// Shows what a command the host ran before the window opened (the project it was started on)
    /// warns about, as the app shows it for one it runs.
    pub fn show_warnings(&mut self, result: &Value) {
        let said = warned(result);
        if !said.is_empty() {
            self.status = said;
        }
    }

    /// For hosts that open the window without decorations: LoopCraft draws its own title bar.
    pub fn with_custom_chrome(mut self) -> Self {
        self.chrome = true;
        self
    }

    /// Offers to recover work left behind by a session that crashed or was closed without asking, and
    /// keeps a recovery copy of this one. For hosts with a real user (not the snapshot harness).
    pub fn with_recovery(mut self) -> Self {
        self.recovery = true;
        // Asks only when a recovery copy is there.
        dialogs::offer_recovery(&mut self);
        self
    }

    /// Installs the framework runtime and the app's glyphs on the eframe context, chained after
    /// [`LoopcraftApp::new`]: the one install body with the host's window system, and `system`, the
    /// reader of the system's contrast, text size and motion, which the preferences the user left
    /// unset follow (`SystemReader::start` in a window; `SystemReader::unwatched` where every
    /// machine must draw alike).
    pub fn install(self, cc: &eframe::CreationContext<'_>, system: SystemReader) -> Result<Self, craft::ui::InstallError> {
        #[cfg(not(target_arch = "wasm32"))]
        let windows = embed::listed_monitors(cc);
        // The running platform's services: in the browser it answers none and lists no monitors.
        #[cfg(target_arch = "wasm32")]
        let windows: Arc<dyn craft::window::system::WindowSystem> = Arc::new(craft::window::system::SystemWindows);
        self.install_with(&cc.egui_ctx, windows, system, Backend::default(), None)
    }

    /// Install the same window policy the native host used to choose its decorations.
    /// An undecorated root needs the framework's integrated caption buttons from the first pass.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn install_framed(
        mut self,
        cc: &eframe::CreationContext<'_>,
        system: SystemReader,
        backend: Backend,
        decision: craft::window::policy::Decision,
    ) -> Result<Self, craft::ui::InstallError> {
        self.chrome = matches!(decision.frame, craft::window::policy::Frame::Integrated(_));
        self.install_with(&cc.egui_ctx, embed::listed_monitors(cc), system, backend, Some(decision))
    }

    /// The install body on a bare context with no system to follow (the perf rig, the install
    /// test): every machine draws them alike.
    #[cfg(test)]
    pub(crate) fn install_on(self, ctx: &egui::Context, windows: Arc<dyn craft::window::system::WindowSystem>) -> Result<Self, craft::ui::InstallError> {
        self.install_with(ctx, windows, SystemReader::unwatched(), Backend::default(), None)
    }

    /// Runs `embed::install` with the app's spec and fonts on `ctx`, then registers the glyphs
    /// before the first pass. It installs no root values: the root env goes in every frame through
    /// [`LoopcraftApp::before_input`].
    fn install_with(
        mut self,
        ctx: &egui::Context,
        windows: Arc<dyn craft::window::system::WindowSystem>,
        system: SystemReader,
        backend: Backend,
        decision: Option<craft::window::policy::Decision>,
    ) -> Result<Self, craft::ui::InstallError> {
        // The install waits up to a second for the reader's first answer, so the first frame is
        // drawn in the system's contrast, motion and text scale.
        let shell = craft::host::target::ShellInfo::current().backend(backend);
        let spec = craft::ui::InstallSpec::new(shell, windows).app_id(APP_ID).system(system).looks(looks::looks());
        let spec = if let Some(decision) = decision { spec.frame(decision) } else { spec };
        // In the browser the page opens links itself.
        #[cfg(not(target_arch = "wasm32"))]
        let spec = spec.open_links(craft::platform::open::open_external);
        let _fonts = embed::install(ctx, spec, &theme::fonts(&craft::ui::fonts::I18nScripts))?;
        glyphs::register();
        let wake = ctx.clone();
        self.session.set_hosts_ready_waker(move || wake.request_repaint());
        Ok(self)
    }

    /// Puts the events that come again, as no pass ran for them, before those that wait. Gives the new ones.
    fn take_back_unpassed_input(&mut self, mut events: Vec<egui::Event>) -> Vec<egui::Event> {
        let unpassed = std::mem::take(&mut self.unpassed_input);
        if !events.starts_with(&unpassed) {
            return events;
        }
        let new = events.split_off(unpassed.len());
        self.waiting_input.splice(0..0, events);
        new
    }

    /// Give each pointer press and release its own pass. Craft already defers
    /// events after the first press. Keep that tail here too, so the editors
    /// know while input waits and a release cannot share a pass with the next
    /// press. A Tab after other keys waits too. Moves and modifier changes stay in their original order.
    pub fn pace_input(&mut self, events: Vec<egui::Event>) -> Vec<egui::Event> {
        self.late_input = self.input_waits();
        let mut taken = std::mem::take(&mut self.waiting_input);
        taken.extend(events);
        // A sweep can renumber every clip after it. Before its queued
        // follow-up click, give Craft the move on its own so hit testing uses
        // the new parts, including the menu arrows of the surviving clips.
        if std::mem::take(&mut self.refresh_clip_hits)
            && self.late_input
            && matches!(
                taken.as_slice(),
                [egui::Event::PointerMoved(_), egui::Event::PointerButton { pressed: true, button: egui::PointerButton::Primary, .. }, ..]
            )
        {
            self.waiting_input = taken.split_off(1);
            return taken;
        }
        if let Some(end) = end_of_pass(&taken) {
            self.waiting_input = taken.split_off(end);
        } else if let [
            ..,
            egui::Event::MouseWheel {
                unit: egui::MouseWheelUnit::Line,
                phase: egui::TouchPhase::Move,
                source: egui::MouseWheelSource::Unknown | egui::MouseWheelSource::Wheel,
                modifiers,
                ..
            },
            egui::Event::PointerGone,
        ] = taken.as_slice()
            && modifiers.is_none()
        {
            // Craft routes the wheel at the frame's last hover. Let the turn reach
            // its target before a batched window exit clears that position.
            self.waiting_input.extend(taken.pop());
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

    /// The lists are the user's again once they use the app, but not while an agent's input is under way.
    fn follow_user(&mut self, events: &[egui::Event]) {
        if self.session.grants().is_none() && events.iter().any(is_deliberate) {
            self.session.show_to(None);
        }
    }

    /// [`Self::follow_user`] in a panel with a window of its own, whose input [`Self::before_input`] does not see.
    fn follow_user_in(&mut self, ui: &egui::Ui) {
        if ui.ctx().viewport_id() != egui::ViewportId::ROOT {
            let events = ui.input(|input| input.events.clone());
            self.follow_user(&events);
            self.let_go_for_user(ui.ctx(), &events);
        }
    }

    /// The one pre-input step: runs the commands the last frame fired, hands the runtime this
    /// frame's root env, command states, bindings and host, then queues the control channel's
    /// input requests. Both the window and the eframe harness use `raw_input_hook` once per
    /// frame. The perf rig drives the context directly and calls this method itself.
    pub fn before_input(&mut self, ctx: &egui::Context, raw: &mut egui::RawInput) {
        // (What a client asks for is queued below.)
        self.follow_user(&raw.events);
        let platform = craft::keymap::egui::platform(ctx);
        embed::before_input(ctx, |output| {
            for fired in output.fired.iter() {
                self.run_fired(fired);
            }
            if let Some((_, error)) = output.open_failures.last() {
                self.status = error.clone();
            }
            let prefs = self.session.prefs();
            // The preferences are the one store of the bindings (`options.shortcut` writes them,
            // from the shortcuts page, the CLI and the control channel alike): the keymap takes
            // them as it is handed over. The scripts are listed again when they may have changed
            // ([`scripts::Listed::refresh`]), so a script given its first shortcut is a command the
            // keymap knows.
            if self.scripts.refresh(&self.session, self.session.view.settings == Some(prefs::Tab::Keyboard), self.now) {
                self.list_commands(&prefs, platform);
            }
            self.keymap.set_overrides(shortcut_overrides(&prefs, platform));
            // Written only when they changed: a write moves the revision every reader of the states
            // runs again on.
            let states = self.command_states();
            if *self.commands != states {
                self.commands.edit(|held| *held = states);
            }
            // A picker or a dialog open over the desk is a modal layer: nothing behind it runs.
            let modal = craft::ui::runtime::overlay::any_open(ctx, craft::ui::runtime::overlay::OpenFilter::Modal);
            let mut commands = CommandInput::new()
                .states(&self.commands)
                .gate(CommandGate::new(modal, |modal, _| !modal))
                .overrides(Arc::new(self.keymap.overrides().clone()));
            if let Some(catalog) = &self.catalog {
                commands = commands.catalog(catalog.clone());
            }
            // A key the typing keyboard plays is the piano's, whatever letter the layout prints on
            // it: no bare shortcut fires on it, and the root pass plays it (`typing_keyboard`).
            // Shortcuts with a modifier, and keys off the piano, keep theirs. So does a key that a
            // command of the focused grid binds (Q given to the playlist's Shorten at the start):
            // the grid with the keyboard runs its own keys first.
            if self.session.typing_keyboard {
                let ctx = ctx.clone();
                commands = commands.played_keys(PlayedKeys::new(move |key, physical| {
                    typing::typing_note(key, physical).is_some() && !Key::from_egui(key).is_some_and(|key| binds_scoped(&ctx, &Chord::plain(key)))
                }));
            }
            FrameInput::new(theme::root_env(&prefs, RootEnv::new())).commands(commands).host(self.host.clone())
        });
        // A hidden window's `logic` finds the last pass's time in the context, not this one.
        self.now = raw.time.unwrap_or(self.now);
        // Pace native batches before egui receives them. The framework already schedules
        // synthetic control-channel gestures across frames through the window host.
        let in_sight = self.unpassed_input.is_empty();
        let new = self.take_back_unpassed_input(std::mem::take(&mut raw.events));
        self.typing.read(&new, raw.focused, WindowHost::of(ctx).shell().backend == Backend::Wayland, self.now);
        raw.events = self.pace_input(new);
        // A press queued behind a release belongs to this window's loss of
        // focus too. Let the editors cancel it with this batch, before the
        // next frame can deliver it as a fresh press to a refocused window.
        if !raw.focused {
            raw.events.append(&mut self.waiting_input);
        }
        self.piano.read_stretch_key(&raw.events);
        let recording = self.session.view.settings == Some(prefs::Tab::Keyboard) && self.settings.recording_shortcut();
        // Craft delivers a shared chord to the first capture. Over the roll its colour
        // command comes before Quantize even if the playlist still has keyboard focus.
        self.piano.capture_color_shortcut(ctx, &self.keymap, &raw.events, self.session.view.piano_roll && !recording);
        self.playlist.capture_quantize(ctx, &self.keymap);
        // Key dispatch can consume Escape before a surface sees its held pointer.
        // Observe it without taking it from the focused control or an open dialog.
        self.gesture_escape = raw.events.iter().any(|e| matches!(e, egui::Event::Key { key: egui::Key::Escape, pressed: true, .. }))
            && !self.dialogs.shows_modal()
            && !craft::ui::runtime::overlay::any_open(ctx, craft::ui::runtime::overlay::OpenFilter::Modal);
        // Without a pass nothing takes it.
        if in_sight && self.input_waits() {
            ctx.request_repaint();
        }
        self.unpassed_input.clone_from(&raw.events);
        self.let_go_for_user(ctx, &raw.events);
        self.take_control_input(ctx);
    }

    /// Attaches the framework control channel and, from the launcher, the running server: the app
    /// holds the `Listening`, so the server stops when the app drops.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn attach_control(&mut self, channel: craft::automation::control::ControlChannel, listening: Option<craft::automation::server::Listening>) {
        self.control = Some(control::Control::new(channel, listening));
    }

    /// Attaches the framework control channel. The browser runs no server.
    // The control server is native only, so there is no `Listening` to hold here.
    #[cfg(target_arch = "wasm32")]
    pub fn attach_control(&mut self, channel: craft::automation::control::ControlChannel) {
        self.control = Some(control::Control::new(channel));
    }

    /// The app's keymap, for the live shortcuts page.
    pub(crate) fn keymap(&mut self) -> &mut Keymap {
        &mut self.keymap
    }

    /// Lists the engine's commands and the user's scripts in the keymap and the app catalog again,
    /// when the scripts listed changed.
    fn list_commands(&mut self, prefs: &prefs::Prefs, platform: Platform) {
        self.generation += 1;
        let (keymap, catalog, status) = command_tables(catalog_defs(self.scripts.names(), platform), self.generation, prefs, platform);
        (self.keymap, self.catalog) = (keymap, catalog);
        if !status.is_empty() {
            self.status = status;
        }
    }

    /// Replaces the file service of the app's host: the platform service, or a scripted one.
    /// Without a call the app keeps the platform's.
    pub fn attach_files(&mut self, files: Arc<dyn craft::host::Files>) {
        self.host = Arc::new(self.host.with_files(files));
    }

    /// For hosts whose file service is the native one: the main-thread half that shows the
    /// system's choosers and the replace question, pumped once a frame after the UI pass.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn attach_file_panels(&mut self, panels: craft::dialogs::service::FilePanels) {
        self.file_panels = Some(panels.extension_policy(dialogs::SAVED_NAMES));
    }

    /// Asks the host to pick a file for `dialog`; the answer runs `then` in the pass it arrives
    /// (`dialogs::show`), and a cancel drops it. One pick is outstanding: a second replaces it.
    // The request goes out in `dialogs::show`, through the frame's host (the same `Arc` as
    // `self.host`), which also forgets the pick it replaces: one place sends picks.
    pub(crate) fn pick(&mut self, dialog: FileDialog, then: dialogs::Then) {
        let waiting = dialogs::Waiting::new(self, then);
        self.pending.ask_file(dialog, waiting);
    }

    /// For hosts with an audio input: Options ▸ Record audio input captures it into the playlist.
    pub fn attach_audio_recorder(&mut self, recorder: Box<dyn AudioRecorder>) {
        self.recorder = Some(recorder);
    }

    /// For hosts with a real user and audio devices: the saved preferences apply from the start
    /// (theme and options here, the audio settings through `host`) and are kept on exit.
    pub fn attach_audio_settings(&mut self, host: Box<dyn AudioSettingsHost>) {
        self.session.apply_prefs(&loopcraft_engine::prefs::stored());
        self.settings.attach(host);
    }

    /// For hosts with MIDI input ports: the ones switched on in the settings play the selected
    /// channel, as the typing keyboard does.
    pub fn attach_midi_input(&mut self, host: Box<dyn midi::MidiInputHost>) {
        self.settings.attach_midi(host);
    }

    /// For hosts with MIDI output ports: the one chosen in the settings is sent the notes that
    /// play and the clock (Options ▸ Enable MIDI output, Enable MIDI master sync).
    pub fn attach_midi_output(&mut self, host: Box<dyn midi::MidiOutputHost>) {
        self.session.controllers.has_output_host = true;
        self.settings.attach_midi_output(host);
    }

    /// For hosts that load installed plugins: their editors show from the plugins' windows. Both
    /// the installed plugins and a test's fixture host attach here.
    pub fn attach_plugin_host(&mut self, host: Box<dyn PluginHost>) {
        self.plugin_host = Some(host);
    }

    /// The states the menus and the desk's keys show of the engine's commands: the switches on or
    /// off, undo and redo as the history allows, and Last tweaked naming what was tweaked. A
    /// command with nothing to say resolves enabled under its own label.
    fn command_states(&self) -> CommandStates {
        let session = &self.session;
        let mut states = CommandStates::new();
        for c in COMMANDS.iter() {
            let checked = session.checked(c.id).or_else(|| session.controllers.checked(c.id)).or_else(|| loopcraft_engine::workspace::checked(c.id));
            let enabled = match c.id {
                "edit.undo" => session.can_undo(),
                "edit.redo" => session.can_redo(),
                _ => true,
            };
            let tweaked = session.controllers.last_tweaked.as_ref().filter(|_| c.id == "tools.lastTweaked");
            let hint = COMMAND_HINTS.iter().find(|(id, _)| *id == c.id).map(|(_, hint)| *hint);
            if checked.is_none() && enabled && tweaked.is_none() && hint.is_none() {
                continue;
            }
            let mut state = CommandState::new().enabled(enabled);
            if let Some(on) = checked {
                state = state.checked(on);
            }
            if let Some(hint) = hint {
                state = state.hint(hint);
            }
            if let Some(tweak) = tweaked {
                state = state.title(format!("{}: {}", c.label, tweak.label));
            }
            states.set(CommandRef::new(c.id), state);
        }
        states
    }

    /// Ends the take and keeps what it captured in the playlist: the channels the input
    /// settings pick, moved earlier by the round trip ([`recording`]).
    fn end_take(&mut self) {
        let (Some(pos), Some(recorder)) = (self.take.take(), self.recorder.as_mut()) else { return };
        let (waited, stopped, saved) = (std::mem::take(&mut self.waited), recorder.stop(), loopcraft_engine::prefs::stored());
        let kept = stopped.and_then(|mut file| {
            let committed = file.read().and_then(|audio| {
                let input = recording::picked(audio.channels.len(), saved.input_channel as usize, saved.input_stereo);
                let audio = recording::chosen(audio, saved.input_channel as usize, saved.input_stereo, saved.mono_files);
                let (start, mut take) = self.take_plan(pos, audio.sample_rate, waited);
                take.input = input;
                // (With no room on the disk for the take's own file, the project plays the one it was captured into.)
                self.session.commit_captured_take(if waited { heard(audio) } else { audio }, start, &take, &mut file)
            });
            match committed {
                // (Where the take is kept is the file the playlist took; played from the one it was
                // captured into, the notice says so, and what that leaves out.)
                Ok(out) => Ok(match (file.trouble(), out["notice"].as_str()) {
                    (Some(trouble), Some(notice)) => Some(format!("{trouble}. {notice}")),
                    (Some(trouble), None) => Some(out["path"].as_str().map_or_else(|| trouble.to_string(), |path| format!("{trouble}, in {path}"))),
                    (None, notice) => notice.map(str::to_string),
                }),
                // Kept it could not be for want of disk: what was recorded stays where it is.
                Err(loopcraft_engine::Error::Io(e)) if file.frames() > 0 => {
                    self.session.work_left_out();
                    // (What a full disk cut the take short to is told too.)
                    let trouble = file.trouble().map_or_else(String::new, |trouble| format!("{trouble}. "));
                    Err(format!("{trouble}{e}. The take is kept as it was recorded, in {}", file.keep()))
                }
                // Nor is what a full disk left of it let go when the playlist cannot take it (too
                // short for the latency, or over before the punch region): it may be all there is.
                // Nor one the project was to play as it was recorded: that file stays, said where.
                Err(e) if (file.cut_short() || file.handed_over()) && file.frames() > 0 => {
                    self.session.work_left_out();
                    let trouble = file.trouble().map_or_else(String::new, |trouble| format!("{trouble}. "));
                    Err(format!("{trouble}{e}. The take is kept as it was recorded, in {}", file.keep()))
                }
                // (A take the disk left empty is still told why.)
                Err(e) => Err(file.trouble().map_or_else(|| e.to_string(), |trouble| format!("{e}: {trouble}"))),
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
            let waited = self.waiting_wheel();
            self.session.with_renderer(|r| r.go());
            self.open_take();
            self.write_waited(waited);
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
                Err(e) => {
                    // (Where the take may not be written, another input is no help.)
                    let help = if self.session.take_file().is_ok() { ". Choose an input under Options > Audio settings" } else { "" };
                    self.status = format!("Audio recording did not start: {e}{help}");
                }
            }
        }
    }

    /// Escape closes the tool window in front: every such window asks this of itself once shown. The
    /// key is the window's Cancel intent, an Escape no component took (the key stage keeps it out of
    /// egui's events), as a plugin editor's is (`Desk::settle`); a layer that takes keys (a menu, a
    /// dialog, a picker) or a drag in flight has the better claim.
    pub(crate) fn escaped(&self, ctx: &egui::Context, id: egui::Id) -> bool {
        use craft::ui::runtime::egui::areas::{FloatingWindow, floating_front_to_back};
        use craft::ui::runtime::keys::{Intent, with_window_intents};
        use craft::ui::runtime::overlay::{OpenFilter, any_open, open_popups};
        if craft::ui::runtime::drag::active::<DragPayload>(ctx).is_some()
            || any_open(ctx, OpenFilter::Modal)
            || !open_popups(ctx).is_empty()
            || self.dialogs.shows_modal()
        {
            return false;
        }
        floating_front_to_back(ctx).first().copied() == Some(FloatingWindow::Dialog(id))
            && with_window_intents(ctx, false, |window| window.take(Intent::Cancel))
    }

    /// Runs a command; an error lands in the hint well instead of interrupting the user.
    pub(crate) fn exec(&mut self, id: &str, params: Value) -> Option<Value> {
        self.notice.clear();
        // A MIDI import dialog opened on a file, the same one or another, starts afresh: what the
        // dialog it replaces asked for and has not run is dropped.
        if id == "view.midiImport" && params.get("path").is_some() {
            midiimport::drop_asked(self, None);
        }
        match self.session.execute(id, &params) {
            Ok(v) => {
                // A copy or cut that took something leaves text on the system clipboard (at the
                // end of the pass), so that the paste that follows reaches us: a window system
                // drops a paste on an empty clipboard.
                let cuts = matches!(params["op"].as_str(), Some("copy" | "cut"));
                let copies = matches!(id, "edit.copy" | "edit.cut" | "playlist.copyClips" | "playlist.cutClips" | "playlist.copyTime" | "playlist.cutTime")
                    || (id == "audio.op" && cuts);
                if copies && v["copied"].as_u64() != Some(0) {
                    self.copied = true;
                }
                // What the command did but warns about (a file it could not read or play, a setting
                // it could not save) is shown as an error would be: the command still did what it could.
                self.status = warned(&v);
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
                if id == "script.save" {
                    self.scripts.stale();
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
        grid::snap_cell(self.session.view.snap, auto, self.session.project.beat_ticks(), bar)
    }

    /// Menu-style invocation: commands that need a path ask the host's file dialog first.
    pub fn invoke(&mut self, id: &str) {
        self.invoke_with(id, json!({}));
    }

    /// A shortcut or a menu row of an engine command, as the frame fired it: run menu-style, so a
    /// path is asked for. The panels that take the framework's edit set (`take_command`) take
    /// every app command of it, Undo and Redo among them, so what a panel does not handle itself
    /// comes here too and reaches the project's history.
    pub(crate) fn run_fired(&mut self, fired: &craft::ui::runtime::commands::Fired) {
        if !matches!(fired.phase, FirePhase::Press | FirePhase::Repeat) {
            return;
        }
        let params = if fired.command.params.is_object() { fired.command.params.clone() } else { json!({}) };
        // One of the user's scripts, by its key or its Tools ▸ Scripts row, a failure shown in the
        // Script output window.
        if let Some(name) = scripts::named(&fired.command) {
            scripts::run(self, name);
            return;
        }
        // A grid's commands are its panel's (the piano roll's, the playlist's), which runs them at
        // its cursor (`piano`, `playlist`).
        if on_a_grid(&fired.command.id) {
            return;
        }
        if let Some(command) = COMMANDS.iter().find(|c| c.id == fired.command.id) {
            self.invoke_with(command.id, params);
        }
    }

    /// [`Self::invoke`] with parameters (an object) that are known already: a path among them is
    /// not asked for.
    pub(crate) fn invoke_with(&mut self, id: &str, mut params: Value) {
        let dialog = match id {
            "file.open" => Some((FileDialog::Open, "file.open")),
            "file.saveAs" => Some((FileDialog::Save, "file.saveAs")),
            "file.save" if self.session.path.is_none() => Some((FileDialog::Save, "file.save")),
            "file.importSample" => Some((FileDialog::ImportAudio, "file.importSample")),
            "file.importMidi" => Some((FileDialog::ImportMidi, "file.importMidi")),
            "file.exportZip" => Some((FileDialog::ExportZip, "file.exportZip")),
            "file.openZip" => Some((FileDialog::OpenZip, "file.openZip")),
            _ => None,
        };
        let pick = dialog.filter(|_| params.get("path").is_none());
        // The answer to the unsaved question, also to one before the pick, is for this call only.
        let confirmed = self.pending.take_confirmed();
        let let_go = confirmed.then(|| self.work());
        // Anything that throws the open project away asks first when there is unsaved work.
        // (Every demo song and starter template has a command of its own under these two ids.)
        let discards = matches!(id, "file.new" | "file.open" | "file.openZip" | "file.revert" | "file.exit" | "file.recent" | "file.restoreBackup")
            || id.starts_with("file.newFromTemplate")
            || id.starts_with("file.openDemo")
            || (id == "file.importMidi" && params["mode"] == "newProject");
        // So does anything that would leave a render in the background behind.
        if discards && self.session.jobs.busy() {
            dialogs::ask_jobs(self, id, params);
            return;
        }
        if discards && !confirmed {
            self.take_in_work();
        }
        if discards && self.has_unsaved_work() && !confirmed {
            self.pending.plugins_asked_at = None;
            dialogs::ask_unsaved(self, id, params);
            return;
        }
        // In the windows layout a window key on a floating window brings it to the front when it is
        // covered and hides it when it is in front, and on a docked one that a floating window
        // covers it hides the floating window in front; the desk decides both once every floating
        // window of the pass has shown (`Desk::settle`). On a hidden window, or a docked one nothing
        // covers, it shows or hides it as the command does.
        let covered = |desk: &dock::Desk, panel: Panel| desk.is_floating(panel) || desk.behind_tab(panel) || desk.front().is_some_and(|front| front != panel);
        if let Some(panel) =
            Panel::of_command(id).filter(|panel| self.session.view.layout == Layout::Windows && self.desk.is_open(*panel) && covered(&self.desk, *panel))
        {
            self.desk.show_window(panel);
            return;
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
        // A signature change without its signature asks for it, at the song's playhead (the start of the song in pattern mode, as the tempo lane reads).
        if id == "marker.signature" && params.get("numerator").is_none() && params.get("name").is_none() {
            let at = if self.session.song_mode { self.transport.tick as loopcraft_project::Tick } else { 0 };
            let bars = self.session.project.bars();
            let signature = format!("{}/{}", bars.at(at).beats, bars.at(at).unit);
            self.ask("Time signature", &signature, "marker.signature", json!({"tick": at}));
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
        if export::open(self, id) || render::open(self, id) {
            return;
        }
        // A bounce asked for by hand renders in the background: the render strip shows it.
        if matches!(id, "pattern.quickRender" | "playlist.consolidate" | "mixer.renderTracks") {
            params["background"] = json!(true);
        }
        // The answer runs this again with the path. What was let go before the pick is not asked
        // about twice; what changes until the path is there is.
        if let Some((dialog, command)) = pick {
            self.pick(dialog, dialogs::Then::Run(command, params, let_go.filter(|_| discards)));
            return;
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
            && self.piano.visible_offset.is_some()
            && params.get("offset").is_none()
            && let Some((from, to)) = self.session.view.piano.range
        {
            params["offset"] = json!(to.saturating_sub(from));
        }
        // A paste without an explicit destination starts on the first bar in sight.
        // Read the live axis in case the user scrolled since the last layout.
        if id == "edit.paste"
            && params.get("start").is_none()
            && let Some(offset) = self.piano.visible_offset
        {
            let bar = self.session.project.bar_ticks().max(1);
            let first = grid::app_floor(self.piano.view.time_at(offset, 0.0));
            params["start"] = json!(first / bar * bar);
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
            "file.exit" => {
                // Seen to here: `logic` asks for the exits that come from outside.
                self.session.view.tools.exit = false;
                self.pending.request_exit(let_go);
            }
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
        dialogs::ask(self, title, text, command, params);
    }

    /// Opens the editor window of `target`, or brings it to the front where it is already open
    /// behind another window.
    pub(crate) fn open_plugin(&mut self, target: PluginTarget) {
        if !self.plugin_windows.contains(&target) {
            self.plugin_windows.push(target);
        }
        self.desk.reveal(Panel::Plugin(target));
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
        // The take that ends keeps its own mode (`record_note`) until it has ended.
        let (was, last) = self.pass;
        let mut movement = self.recording_move.take();
        // The moves made after a mode switch, in the new mode: the next pass's.
        let mut after = Vec::new();
        if was.is_some() && was != on {
            let moved = movement.take();
            let end = if on.is_some() {
                // Switching modes seeks to the other timeline. Only the departure belongs to this
                // pass, after a seek or a wrap the renderer made in it first: what waits for the
                // next lap lands on the lap it reached.
                let all = moved.as_ref().map_or(&[][..], loopcraft_audio::RecordingMove::moves);
                let (own, later) = all.split_at(all.iter().position(|m| Some(m.song) != was).unwrap_or(all.len()));
                after = later.to_vec();
                match own {
                    // The switch is the last seek: what came before it is this pass's.
                    [before @ .., switch] if !switch.wrapped => {
                        for m in before {
                            self.record_moved(m, m.to);
                        }
                        switch.from
                    }
                    // The switch is the seek folded into the last wrap of a full list.
                    [before @ .., last] if let Some((left, _)) = last.then => {
                        for m in before {
                            self.record_moved(m, m.to);
                        }
                        self.record_landing(last.from, last.to, true);
                        left
                    }
                    own @ [.., went] => {
                        for m in own {
                            self.record_moved(m, m.to);
                        }
                        went.lands()
                    }
                    [] => last,
                }
            } else {
                // A wrap or seek the renderer made before the stop still counts.
                if let Some(m) = moved {
                    self.record_move(m);
                }
                self.session.with_renderer(|r| r.recording_end.take().or(r.stopped_at).unwrap_or(tick))
            };
            self.finish_held(end);
            self.write_next_lap(None);
            self.record(json!({"to": end}));
        }
        self.pass = (on, tick);
        match on {
            Some(song) if was != on => {
                let from = if song { self.session.with_renderer(|r| r.recording_start.take()).unwrap_or(tick) } else { tick };
                self.record(json!({"from": from, "song": song}));
            }
            Some(false) => {
                // Each move the renderer made, in order. A wrap closes the lap where the renderer
                // wrapped, even when the playhead is already past where it was. A seek is no lap:
                // the take goes on from where it lands (one forward leaves what it skipped), and
                // what waits for the next lap lands in this one.
                match movement.take() {
                    Some(moved) => {
                        for m in moved.moves() {
                            self.record_moved(m, if m.wrapped { 0.0 } else { m.to });
                        }
                    }
                    // A wrap the renderer made unseen by it (not recording yet): the lap's end.
                    None if tick < last => {
                        let pattern = self.session.live.recording_pattern().unwrap_or(self.session.pattern);
                        self.record_landing(f64::from(self.session.project.pattern_len(pattern)), 0.0, true);
                    }
                    None => {}
                }
            }
            _ => {}
        }
        for m in &after {
            self.record_moved(m, if on == Some(false) && m.wrapped { 0.0 } else { m.to });
        }
        if on == Some(true)
            && let Some(m) = movement
        {
            self.record_move(m);
        }
    }

    /// The moves of the renderer's playhead, in the order it made them.
    fn record_move(&mut self, moved: loopcraft_audio::RecordingMove) {
        for m in moved.moves() {
            self.record_moved(m, m.to);
        }
    }

    /// One move of the renderer's playhead, landing at `arrival`, then the seek a full list
    /// folded into it ([`loopcraft_audio::Move::then`]).
    fn record_moved(&mut self, m: &loopcraft_audio::Move, arrival: f64) {
        self.record_landing(m.from, arrival, m.wrapped);
        if let Some((left, landed)) = m.then {
            self.record_landing(left, landed, false);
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

    /// Whether notes were played that are in the project only once the take ends: those still held,
    /// and those that wait for the next lap.
    fn notes_to_finish(&self) -> bool {
        self.session.live.recording_pass() && (!self.next_lap.is_empty() || self.held.iter().any(|HeldKey(_, _, start, ..)| start.is_some()))
    }

    /// The work there is now, to tell later whether more came.
    fn work(&self) -> dialogs::Work {
        dialogs::Work { revision: self.session.revision, edits: self.session.editor_edits() }
    }

    /// Whether leaving the project would lose anything: its unsaved changes, and edits in the audio
    /// editor that are not applied yet.
    fn has_unsaved_work(&self) -> bool {
        self.session.dirty || self.session.editor_pending()
    }

    /// Takes into the project the work that is not in it yet. Whatever asks about unsaved work does
    /// so first. The edits of the audio editor stay where they are until the user answers: applying
    /// them writes a file.
    fn take_in_work(&mut self) {
        self.finish_work_under_way();
        self.session.take_in_plugin_edits();
    }

    /// Finishes what the project has only once it ends: takes of audio, of a performance and of
    /// notes.
    fn finish_work_under_way(&mut self) {
        let taking = self.take.is_some();
        self.end_take();
        // What it says of the take (where one that was refused is) stays, whatever the rest says.
        let told = if taking { self.status.clone() } else { String::new() };
        if self.session.perform.take.is_some() {
            self.exec("perform.record", json!({"on": false}));
        }
        if self.notes_to_finish() {
            self.end_note_take();
        }
        if !told.is_empty() {
            self.status = told;
        }
    }

    /// Ends the take of notes, if one is running, as Stop does: where the renderer is by now, past
    /// the moves it made since the last frame.
    fn end_note_take(&mut self) {
        if self.session.live.recording_pass() {
            self.exec("transport.stop", json!({}));
            self.recording_move = self.session.with_renderer(|r| r.take_recording_move());
            self.recording = false;
            self.record_pass();
        }
    }

    /// Finish the recorded durations while leaving sounding keys and pedal ownership intact.
    fn finish_held(&mut self, end: f64) {
        for i in 0..self.held.len() {
            let HeldKey(key, channel, start, vel, ..) = &mut self.held[i];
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
        for (channel, mut note, len) in std::mem::take(&mut self.next_lap) {
            // A live step lands on the new lap's start, struck where the playhead is now; with no
            // next lap (a stop or a seek) the playhead never reaches it in this playback.
            match from {
                Some(from) => (note["start"], note["struck"], note["len"]) = (json!(from), json!(self.transport.tick.max(from)), json!(len)),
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
        let begin = grid::snap(start as f32 + grid as f32 / 2.0, grid);
        let len = grid::snap((end - start) as f32 + grid as f32 / 2.0, grid).max(grid);
        let mut note = json!({"start": begin, "key": key, "len": len, "vel": vel});
        // Written as its key sounds it: the step it makes does not start again as the playhead reaches it.
        if steps {
            (note["start"], note["live"]) = (json!(start), json!(true));
        }
        // A take ended by switching modes is still the one its notes go into.
        let song = self.pass.0.unwrap_or(self.session.song_mode);
        let boundary = if song {
            self.session.with_renderer(|r| r.song_recording_boundary())
        } else {
            // The pattern goes round at its end (Record as steps puts a strike there on the next lap itself).
            let pattern = self.session.live.recording_pattern().unwrap_or(self.session.pattern);
            (!steps).then(|| (Some(0), self.session.project.pattern_len(pattern)))
        };
        // A pattern's playhead can rest on its end, or a fraction past it, between two audio
        // buffers before it wraps: a strike there is still this lap's (`begin` keeps it to the end).
        let before = |boundary: f64| !song || start < boundary;
        if let Some((next, boundary)) = boundary
            && before(f64::from(boundary))
            && begin >= boundary
        {
            let last = (boundary - 1) / grid * grid;
            note["start"] = json!(last.max(next.unwrap_or(0)));
            // On the last grid position it ends with the loop too; on the next lap it keeps its length.
            note["len"] = json!(len.min(boundary.saturating_sub(last).max(1)));
            if let Some(next) = next
                && self.session.record.loop_record
            {
                // A lap shorter than the grid's step cuts it to fit there too.
                self.next_lap.push((channel, note, len.min(boundary.saturating_sub(next).max(1))));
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
        let down = self.keyed.iter().any(|(_, _, keys)| keys.sounding(&source, key).is_some());
        if down == on {
            return;
        }
        if on {
            let (mut rows, mut input) = match &source {
                InputSource::Midi(port, ch) => (self.session.project.input_channels(port, *ch), Some((port.clone(), *ch))),
                _ => (Vec::new(), None),
            };
            if rows.is_empty() {
                rows.push(self.session.channel);
                // Keys snapped onto a common pitch on the focused row share that pitch.
                if self.session.view.piano.snap_midi {
                    input = None;
                }
            }
            for row in rows {
                let Some(ch) = self.session.project.channels.get(row) else { continue };
                let channel = self.session.live.hold_channel(ch.id);
                let at = self.keyed.iter().position(|(held, group, _)| *held == channel && *group == input).unwrap_or_else(|| {
                    self.keyed.push((channel.clone(), input.clone(), InputKeys::default()));
                    self.keyed.len() - 1
                });
                if let Some(note) = self.keyed[at].2.event(&self.session.view.piano, source.clone(), key, true) {
                    if let Some(at) = self.sustained.iter().position(|(key, held, group)| *key == note && *held == channel && *group == input) {
                        self.sustained.swap_remove(at);
                        self.release(&channel, &input, note);
                    }
                    self.strike(row, input.clone(), note, vel);
                }
            }
        } else {
            for at in (0..self.keyed.len()).rev() {
                let (channel, input, keys) = &mut self.keyed[at];
                let note = keys.event(&self.session.view.piano, source.clone(), key, false);
                let (channel, input) = (channel.clone(), input.clone());
                if keys.is_empty() {
                    self.keyed.swap_remove(at);
                }
                if let Some(note) = note {
                    if self.pedal.is_empty() {
                        self.release(&channel, &input, note);
                    } else {
                        self.sustained.push((note, channel, input));
                    }
                }
            }
        }
    }

    /// The sustain pedal of MIDI channel `channel` went down, or came up: with no pedal down any
    /// more, the keys they held end.
    fn pedal(&mut self, channel: u8, down: bool) {
        self.pedal.retain(|c| *c != channel);
        if down {
            self.pedal.push(channel);
        } else if self.pedal.is_empty() {
            for (key, channel, input) in std::mem::take(&mut self.sustained) {
                self.release(&channel, &input, key);
            }
        }
    }

    /// Start a key on one of its destination instruments. With Record armed and a
    /// pattern or the song playing, what is played is written into the selected pattern (over
    /// the song, through its clip where the take began: [`Self::record_pass`]), snapped to the grid; what
    /// else a key does while recording (starting a song that waits for input, step edit) is the
    /// engine's `record.key`. With Record as steps on, the strike is written as it goes down,
    /// where it was played (the engine puts it on the nearest step), and its release writes nothing;
    /// one struck outside the take is not written at all.
    fn strike(&mut self, channel: usize, source: MidiSource, note: u8, vel: Option<f32>) {
        let Some(ch) = self.session.project.channels.get(channel) else { return };
        let held = self.session.live.hold_channel(ch.id);
        let strike = self.session.live.next_strike();
        // The bend is written once the key has started the song: the key starts at the pitch the
        // take will play it back at, not bent afresh by the wheel.
        let waited = self.waiting_wheel();
        if let Some((amount, _)) = waited {
            self.session.expect_wheel(amount);
        }
        self.record_key(channel, note, true, vel, strike);
        // Playback that started in this frame's input (this key ending a wait for input, an
        // external clock's Start or Continue, Space) opens the take now, for this note.
        self.open_take();
        self.write_waited(waited);
        // Only into an open take: not one a wrap ended earlier this frame (Loop record off).
        let mut start = (self.recording && self.rolling() && self.session.live.recording_pass()).then_some(self.transport.tick);
        // Record as steps writes the strike now, and nothing when the key is let go.
        if self.session.record.record_steps
            && let Some(at) = start.take()
        {
            self.record_note(note, held.clone(), at, at, vel);
        }
        self.held.push(HeldKey(note, held, start, vel, source, strike));
    }

    fn release(&mut self, channel: &HeldChannel, source: &MidiSource, note: u8) {
        if let Some(at) = self.held.iter().position(|h| h.0 == note && h.1 == *channel && h.4 == *source) {
            let HeldKey(_, channel, start, vel, _, strike) = self.held.remove(at);
            let Some(index) = channel.index(&self.session.project) else {
                self.session.live.release_key();
                return;
            };
            self.record_key(index, note, false, vel, strike);
            if self.recording
                && self.rolling()
                && self.session.live.recording_pass()
                && let Some(start) = start
            {
                self.record_note(note, channel, start, self.transport.tick, vel);
            }
        }
    }

    fn record_key(&mut self, channel: usize, key: u8, on: bool, vel: Option<f32>, strike: u64) {
        let grid = self.snap_grid(STEP, self.session.project.bar_ticks());
        self.exec("record.key", json!({"channel": channel, "key": key, "on": on, "vel": vel, "seconds": self.now, "grid": grid, "strike": strike}));
    }

    /// The pitch wheel (where it stands, and its MIDI channel) held off its middle while the song
    /// waits for input: a lead-in records nothing, so it is written into the take that opens.
    fn waiting_wheel(&self) -> Option<(f32, u8)> {
        let (_, wheel) = self.bent.filter(|(channel, _)| *channel == self.session.channel)?;
        (self.session.with_renderer(|r| r.leading()) == LeadIn::Input).then_some((self.wheel, wheel))
    }

    /// The wait for input the wheel was held through ([`Self::waiting_wheel`]) may be over.
    fn write_waited(&mut self, waited: Option<(f32, u8)>) {
        if waited.is_some() && self.session.with_renderer(|r| r.playing && r.leading() == LeadIn::None) {
            self.unwritten = self.midi_moves(waited, Vec::new(), Vec::new()).or(self.unwritten.take());
        }
    }

    /// Says why a wheel or a controller was not recorded, unless something else is being said: once a
    /// frame, from [`Self::frame`], so the hint is painted before a key of the next frame clears it.
    fn tell_unwritten(&mut self) {
        if let Some(warning) = self.unwritten.take().filter(|_| self.status.is_empty()) {
            self.status = warning;
        }
    }

    /// Opens the take now, not on the next frame, when playback started in this frame's input.
    fn open_take(&mut self) {
        // Armed earlier in this frame (the Record shortcut), the take is this frame's too.
        // (One armed while the song already plays opens now too; a pass that ended this frame stays ended.)
        let armed = self.session.live.armed && !self.recording;
        self.recording |= armed;
        if self.recording && (armed || !self.rolling()) {
            let (playing, at, lead) = self.session.with_renderer(|r| (r.playing, r.pos_ticks(), r.leading()));
            if playing && lead == LeadIn::None {
                (self.transport, self.lead) = (Transport { playing, tick: at }, lead);
                self.record_pass();
            }
        }
    }

    /// Notes from the MIDI inputs play and record as the typing keyboard's do, at their own
    /// velocity through their port's curve (Settings ▸ MIDI), whether or not the typing keyboard
    /// is on. Performance pads and rack preview take their configured MIDI channels first. Other notes play
    /// the assigned instruments or the focused row. Sustain holds released keys, pitch bend moves the selected
    /// channel and key pressure follows the held pitch. Controllers move what they are linked to (a
    /// linked wheel or pedal then neither bends nor holds); an external clock moves the transport.
    /// While automation is recorded the wheel and the linked controllers write their curves (the engine's `follow`).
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
        // A song started this frame before the poll (the Play shortcut) is recorded from here: what
        // the wheels move in the poll belongs to its take.
        if !events.is_empty() {
            self.open_take();
        }
        // shortcut: notes are taken once a frame, so they sound up to a frame late; hand them to
        // the renderer from the MIDI thread when that is too loose.
        let (mut moved, mut pressed, mut bend) = (Vec::<(midi::MidiControl, usize)>::new(), Vec::<(usize, Option<u8>, f32)>::new(), None);
        let (mut routing, mut warned) = (None, None);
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
            // A key struck after the wheel moved in this poll starts bent, as it would a poll later.
            if let midi::MidiEvent::Note(note) = &event
                && note.vel > 0
                && let Some(moved) = bend.take()
            {
                warned = self.midi_moves(Some(moved), Vec::new(), Vec::new()).or(warned);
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
                    if route.detection_only {
                        // A detected control may release a bend or sustain it already owns.
                        if control.pedal() == Some(false) && self.pedal.contains(&control.channel) {
                            self.pedal(control.channel, false);
                        }
                        let active_wheel = bend.map(|(_, wheel)| wheel).or(self.bent.map(|(_, wheel)| wheel));
                        if control.bend() == Some(0.0) && active_wheel == Some(control.channel) {
                            bend = Some((0.0, control.channel));
                        }
                        continue;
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
                    let mut queue = |channel, key| {
                        pressed.retain(|p| (p.0, p.1) != (channel, key));
                        pressed.push((channel, key, value));
                    };
                    let mut routed = false;
                    if let Some(key) = key {
                        for (ch, _, keys) in &self.keyed {
                            if let Some(mapped) = keys.sounding(&source, key)
                                && let Some(channel) = ch.index(&self.session.project)
                            {
                                queue(channel, Some(mapped));
                                routed = true;
                            }
                        }
                    }
                    if !routed {
                        queue(self.session.channel, key);
                    }
                }
                midi::MidiEvent::Sync { message, micros } => {
                    // The wheel and the controllers moved before the transport does are acted on
                    // first: where the song was when they moved (a recording pass writes them there).
                    if !matches!(message, loopcraft_midi::sync::SyncMessage::Clock) {
                        warned = self.midi_moves(bend.take(), std::mem::take(&mut pressed), std::mem::take(&mut moved)).or(warned);
                        routing = None;
                    }
                    let waited = self.waiting_wheel();
                    controllers::clocked(self, message, micros);
                    // What the wheels move after Start or Continue in this poll belongs to the take.
                    if matches!(message, loopcraft_midi::sync::SyncMessage::Start | loopcraft_midi::sync::SyncMessage::Continue) {
                        self.open_take();
                        self.write_waited(waited);
                    }
                }
            }
        }
        warned = self.midi_moves(bend, pressed, moved).or(warned);
        // A wheel or controller that could not be written says so, though a key after it in the
        // poll or typed in the frame ran a command of its own since.
        self.unwritten = warned.or(self.unwritten.take());
    }

    /// Acts on where the pitch wheel, key pressure and the controllers of a MIDI poll stand by now.
    /// Answers what they warned of (a move not written), if anything.
    fn midi_moves(&mut self, bend: Option<(f32, u8)>, pressed: Vec<(usize, Option<u8>, f32)>, moved: Vec<(midi::MidiControl, usize)>) -> Option<String> {
        // (Nothing moved: what is being said is not about this.)
        if bend.is_none() && pressed.is_empty() && moved.is_empty() {
            return None;
        }
        let mut warned = None;
        if let Some((amount, wheel)) = bend {
            let channel = self.session.channel;
            self.bent = (amount != 0.0).then_some((channel, wheel));
            self.wheel = amount;
            self.exec("channel.bend", json!({"channel": channel, "amount": amount, "drag": "wheel"}));
            warned = (!self.status.is_empty()).then(|| self.status.clone());
        }
        for (channel, key, amount) in pressed {
            self.exec("channel.pressure", json!({"channel": channel, "key": key, "amount": amount, "drag": "pressure"}));
        }
        controllers::moved(self, &moved.into_iter().map(|(control, _)| control).collect::<Vec<_>>());
        (!self.status.is_empty()).then(|| self.status.clone()).or(warned)
    }

    /// What the MIDI keyboards do this frame, and what the hosted plugins left for this thread.
    /// The typing keyboard plays in the root pass, where the keys no component took are known
    /// ([`Self::typing_keyboard`]).
    fn keyboards(&mut self) {
        if !self.settings.midi_reconnect_pending(&self.session) {
            self.midi_input();
        }
        if let Some(host) = self.plugin_host.as_mut() {
            host.idle();
        }
    }

    fn owns_melodic_note(&self, port: &Arc<str>, note: midi::MidiNote) -> bool {
        let source = InputSource::Midi(port.clone(), note.channel);
        self.keyed.iter().any(|(_, _, keys)| keys.sounding(&source, note.key).is_some())
    }

    /// The computer keyboard as a two-octave piano for the selected channel: Z S X D C… from C5,
    /// Q 2 W 3 E… from C6 (see [`Self::input_key`]). The keys are where those are on a US keyboard,
    /// whatever the system's layout prints on them, so QWERTZ and AZERTY play the same shape
    /// ([`typing::typing_note`]). It plays the keys of this pass that no component claimed (a field being
    /// typed in and a focused control keep theirs, and so does a shortcut with a modifier; a bare
    /// one gives a piano key up, see [`Self::before_input`]). A frame's key events reach only its
    /// first pass, so a pass run again plays no key twice.
    fn typing_keyboard(&mut self, ctx: &egui::Context) {
        self.unpassed_input.clear();
        let unclaimed = if ctx.text_edit_focused() { Vec::new() } else { craft::ui::runtime::keys::unclaimed_events(ctx) };
        let on = self.session.typing_keyboard;
        let changes = ctx.input(|i| {
            let pass = typing::Pass { events: &i.raw.events, waiting: &self.waiting_input, focused: i.raw.focused };
            self.typing.play(on, &pass, &unclaimed, self.now)
        });
        if self.input_waits() {
            ctx.request_repaint();
        }
        self.play_typed(ctx, changes);
    }

    /// Ends the typing keyboard's notes in a frame without a pass, which a hidden window gets
    /// ([`Self::typing_keyboard`] does it in a pass).
    fn typing_keyboard_without_a_pass(&mut self, ctx: &egui::Context) {
        // A pass moves the context's time to the frame's.
        if ctx.input(|i| i.time) < self.now {
            let changes = self.typing.without_a_pass(self.session.typing_keyboard, self.now);
            self.play_typed(ctx, changes);
        }
    }

    fn play_typed(&mut self, ctx: &egui::Context, changes: Vec<typing::Change>) {
        for (note, on) in changes {
            self.input_key(InputSource::Typing, note, on, None);
        }
        if let Some(at) = self.typing.next_look() {
            ctx.request_repaint_after_secs((at - self.now).max(0.0) as f32);
        }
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

    /// What the renderer reported since the last frame: the transport, the record markers and the
    /// meters. Once a frame, from `logic`.
    fn begin_frame(&mut self, ctx: &egui::Context) {
        self.now = self.now.max(ctx.input(|i| i.time));
        self.rec.frame = ctx.cumulative_frame_nr();
        // The spectra are asked for by the analyser editors that are open (`plugin::spectrum`).
        let windows = &self.plugin_windows;
        self.heard.spectra.retain(|(insert, slot, _)| windows.contains(&PluginTarget::Effect(*insert, *slot)));
        let record = self.session.with_renderer(|r| {
            r.snapshot(&mut self.heard);
            self.recording_move = r.take_recording_move();
            r.take_record()
        });
        if record && !self.session.live.armed {
            // (Arming answers with nothing to show, and cannot fail.)
            let _ = self.session.record_at_marker();
        }
        self.load_meter.sample(self.now, self.heard.load.average);
        let playing = self.heard.playing;
        self.transport = Transport { playing, tick: self.heard.tick };
        self.piano.open_held &= playing;
        (self.lead, self.recording) = (self.heard.lead, self.session.live.armed);
        self.follow_mixer();
        self.meters.resize(self.heard.peaks.len(), [0.0; 2]);
        // The meters fall back slowly, unless motion is reduced: then they show the level as it is.
        let mut motion = RootEnv::new();
        motion.motion = theme::motion(&self.session.prefs());
        let reduced = motion.resolved(ctx).motion != craft::behavior::MotionMode::Full;
        let fall = if reduced { 0.0 } else { 0.86 };
        for (m, p) in self.meters.iter_mut().zip(&self.heard.peaks) {
            for (m, p) in m.iter_mut().zip(p) {
                *m = if playing { p.max(*m * fall) } else { *m * fall };
            }
        }
        if let Some(levels) = self.settings.master_levels() {
            if let Some(master) = self.meters.first_mut() {
                *master = levels;
            } else {
                self.meters.push(levels);
            }
        }
        self.mixer.hold(&self.meters);
        if playing || self.meters.iter().flatten().any(|m| *m > 1e-3) {
            ctx.request_repaint();
        }
    }

    /// Keys currently down on a channel, with a velocity when the input reports one.
    pub fn held_keys(&self, channel: usize) -> impl Iterator<Item = (u8, Option<f32>)> + '_ {
        self.held.iter().filter(move |held| held.1.index(&self.session.project) == Some(channel)).map(|held| (held.0, held.3))
    }

    /// Opens the workspace window of `panel` and brings it to the front.
    pub(crate) fn show_window(&mut self, panel: Panel) {
        match panel {
            Panel::Playlist => self.session.view.playlist = true,
            Panel::PianoRoll => self.session.view.piano_roll = true,
            Panel::Rack => self.session.view.channel_rack = true,
            Panel::Mixer => self.session.view.mixer = true,
            Panel::Browser => self.session.view.browser = true,
            Panel::Plugin(target) => return self.open_plugin(target),
        }
        self.desk.reveal(panel);
    }

    /// The desk's body: the dock with its panels, then the tool windows, the render strip and the
    /// dialogs over it. Every pass of the root window.
    #[inline(never)]
    fn desk_body(&mut self, ui: &mut egui::Ui) {
        // Each part in a frame of its own (`widgets::shown_apart`): the dock nests every panel,
        // and must not hold the dialogs' frames while it does.
        let parts: [fn(&mut LoopcraftApp, &mut egui::Ui); 14] = [
            dock::Desk::show,
            export::show,
            render::show,
            midiimport::show,
            pickers::show,
            workspace::show,
            surface::show,
            composer::show,
            pianotools::show,
            audioedit::show,
            autoedit::show,
            welcome::show,
            jobs::show,
            // Also runs the updater, and sends the close and the link it asks for.
            dialogs::show,
        ];
        for part in parts {
            widgets::shown_apart(ui, &mut |ui| part(self, ui));
        }
        // Last: the desk reads this pass's front-to-back report of the floating windows, which
        // must follow every window above, and resolves Escape, closing the unfocused editors and
        // the window keys' toggles from it.
        dock::Desk::settle(self, ui);
        self.release_ghost(ui);
    }

    /// One pass of the root window: the typing keyboard, then the window shell with the desk bar
    /// (the title bar under custom chrome, else the options bar) over the desk.
    #[inline(never)]
    fn frame(&mut self, ui: &mut egui::Ui) {
        // The window host injects automation keys after before_input. During a drag
        // the pointer owner can take Escape before window intents are offered.
        // Observe the routed press here, before any editor runs or requests another pass.
        self.gesture_escape |= !craft::ui::runtime::keys::escape_places(ui.ctx()).is_empty()
            && !self.dialogs.shows_modal()
            && !craft::ui::runtime::overlay::any_open(ui.ctx(), craft::ui::runtime::overlay::OpenFilter::Modal)
            && craft::ui::runtime::overlay::open_popups(ui.ctx()).is_empty();
        self.typing_keyboard(ui.ctx());
        // After every key of the frame, which clears the hint, and before the desk bar paints it.
        self.tell_unwritten();
        let chrome = self.chrome;
        let shell = widgets::built_apart(|| {
            // The desk is two rows: both its slots are as tall as the bar, where the slots' defaults
            // are one bar's height and would cut the second row off.
            AppShell::new(WindowKey::main())
                .title(
                    Slot::new(slots::TITLE).visible(chrome).reveal_if(chrome).size(SlotSize::Content),
                    |_| None,
                    |ui, _, app: &mut LoopcraftApp| desk::desk_bar(app, ui),
                )
                .top(
                    Slot::new(slots::OPTIONS).visible(!chrome).reveal().label("Options").size(SlotSize::Content),
                    |_| None,
                    |ui, _, app: &mut LoopcraftApp| desk::desk_bar(app, ui),
                )
                .body(|ui, _, app: &mut LoopcraftApp| app.desk_body(ui))
        });
        let shown = shell.show(ui, self);
        // The desk's hint well shows before what the pointer is on, so it takes the hint of the pass before: read
        // there, a hint that changes (a knob's value while it turns) would run every frame twice.
        let hint = craft::ui::contract::tooltip::hovered_hint(ui.ctx());
        if hint != self.hovered_hint {
            self.hovered_hint = hint;
            ui.ctx().request_repaint();
        }
        // The OS files dropped on the window that no panel took (`AppShellOutput::dropped_files`,
        // `shell/app_shell.rs:534`): a pass reports only its own drop, so a pass run again opens
        // nothing twice.
        if !shown.dropped_files.is_empty() {
            dialogs::dropped_files(self, shown.dropped_files);
        }
        // What a copy of this pass took is ours; the clipboard holds the marker text for it.
        if std::mem::take(&mut self.copied) {
            ClipboardHandle::of(ui.ctx()).put(&[ClipItem::Text(CLIPBOARD_TEXT.into())]);
        }
        // Due screenshots are issued and the input this pass finished replies.
        self.control_pass_end(ui.ctx());
    }
}

impl eframe::App for LoopcraftApp {
    fn on_exit(&mut self) {
        #[cfg(not(target_arch = "wasm32"))]
        self.updates.start_pending_update();
        // The window closed mid-take: the recording is still written to disk.
        dialogs::end_last_take(self);
        // Work that was offered and not answered stays, and so does another window's.
        if self.recovery {
            dialogs::settle_recovery(self);
        }
        // Options switched from the toolbar and the menus are remembered too.
        if self.settings.persistent() {
            self.exec("options.set", json!({}));
        }
    }

    fn raw_input_hook(&mut self, ctx: &egui::Context, raw_input: &mut egui::RawInput) {
        self.before_input(ctx, raw_input);
    }

    /// Once a frame, also while the window is minimised: the renderer's report, the control
    /// channel, recording and the MIDI keyboards, then the root window's close path.
    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        // While an update replaces the app's files nothing may change the saved document; the
        // close waits too (`dialogs::close_requested`).
        #[cfg(not(target_arch = "wasm32"))]
        let installing = self.updates.is_installing();
        #[cfg(target_arch = "wasm32")]
        let installing = false;
        if !installing {
            self.begin_frame(ctx);
            self.serve_control(ctx);
            self.send_program_changes();
            self.record_pass();
            self.keyboards();
            self.typing_keyboard_without_a_pass(ctx);
            self.midi_output(self.now);
            self.record_audio();
            plugin::follow_windows(self);
            let outputs = self.settings.outputs;
            settings::follow(self);
            // Input monitoring ran before a newly opened output delivered its sample rate.
            if self.settings.outputs != outputs {
                ctx.request_repaint();
            }
            controllers::follow(self);
            // File > Exit run as a command from outside (`invoke` sees to its own): it gets the
            // question about unsaved changes too, asked by whoever ran it.
            if let Some(grants) = self.session.take_exit() {
                dialogs::Waiting::asked_under(grants, "file.exit").run(self, |app, id| app.invoke(id));
            }
            if self.recovery {
                dialogs::autosave(self, ctx);
            }
        }
        // The system's own close button gets the same question as File > Exit.
        embed::logic(ctx, || dialogs::close_requested(self));
    }

    fn ui(&mut self, ui: &mut egui::Ui, frame: &mut eframe::Frame) {
        #[cfg(not(target_arch = "wasm32"))]
        embed::before_ui(ui.ctx(), &*frame);
        #[cfg(target_arch = "wasm32")]
        let _ = frame;
        self.frame(ui);
        // The picks this pass asked for go to the native panels, and their answers and replace
        // questions come back to the app's dialog host, over the root window.
        #[cfg(not(target_arch = "wasm32"))]
        if let Some(panels) = self.file_panels.as_mut() {
            panels.pump_with(&mut self.dialogs, Some(&*frame));
        }
    }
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

#[cfg(test)]
mod tests {
    use super::*;
    use loopcraft_engine::views::Snap;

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
        let mut app = LoopcraftApp::new(Session::default());
        app.attach_plugin_host(Box::new(Idles(idles.clone())));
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
            [K::Z, K::S, K::X, K::M, K::Q, K::Num2, K::W, K::Y, K::Num7, K::U, K::I].into_iter().map(|key| typing::typing_note(key, Some(key))).collect();
        assert_eq!(notes, [0, 1, 2, 11, 12, 13, 14, 21, 22, 23, 24].map(Some));
        for key in [K::A, K::F, K::K, K::L, K::O, K::P, K::Num1, K::Num4, K::Num8, K::Num0, K::Escape, K::Space, K::Enter, K::F1, K::Comma] {
            assert_eq!((typing::typing_note(key, Some(key)), typing::typing_note(key, None)), (None, None), "{key:?} plays nothing");
        }
        // Keypad 2, 3, 6, 7 with Num Lock off move the cursor, though they are where digits are.
        for (key, place) in [(K::ArrowDown, K::Num2), (K::PageDown, K::Num3), (K::ArrowRight, K::Num6), (K::Home, K::Num7), (K::Delete, K::Z)] {
            assert_eq!(typing::typing_note(key, Some(place)), None, "{key:?} plays nothing");
        }
        // A number-row key plays by its place whatever the layout prints on it (AZERTY's " on 3).
        assert_eq!(typing::typing_note(K::Num2, Some(K::Num2)), Some(13));
        assert_eq!(typing::typing_note(K::Quote, Some(K::Num3)), Some(15));
    }

    #[test]
    fn the_typing_keyboard_plays_where_the_key_is_whatever_the_layout_prints_on_it() {
        use egui::Key as K;
        let mut rig = rig::Rig::with(Session::default(), 1.0 / 60.0);
        rig.frames(3);
        // Each stroke through the app's pre-input step, as a window runs it: the keymap fires there.
        let strike = |rig: &mut rig::Rig, key: K, physical_key: Option<K>| {
            let stroke = |pressed| egui::Event::Key { key, physical_key, pressed, repeat: false, modifiers: egui::Modifiers::NONE };
            rig.h.event(stroke(true));
            rig.frames(2);
            let held: Vec<u8> = rig.app().held.iter().map(|held| held.0).collect();
            rig.h.event(stroke(false));
            rig.frames(2);
            assert!(rig.app().held.is_empty(), "{key:?} let go ends its note");
            held
        };
        let root = loopcraft_project::ROOT_KEY;
        // QWERTY: the letter is the place.
        assert_eq!(strike(&mut rig, K::Z, Some(K::Z)), [root]);
        assert_eq!(strike(&mut rig, K::Y, Some(K::Y)), [root + 21]);
        // QWERTZ prints Y bottom left and Z in the top row: the bottom-left key is still C5, the top-row one A6.
        assert_eq!(strike(&mut rig, K::Y, Some(K::Z)), [root]);
        assert_eq!(strike(&mut rig, K::Z, Some(K::Y)), [root + 21]);
        // AZERTY prints A where Q is and W where Z is.
        assert_eq!(strike(&mut rig, K::A, Some(K::Q)), [root + 12]);
        assert_eq!(strike(&mut rig, K::W, Some(K::Z)), [root]);
        // A key sent by name has no place: its name is taken. A key off the piano plays nothing.
        assert_eq!(strike(&mut rig, K::X, None), [root + 2]);
        assert!(strike(&mut rig, K::Q, Some(K::A)).is_empty());
        assert!(strike(&mut rig, K::A, None).is_empty());
        // Keypad 2 with Num Lock off is Down, not C♯6.
        assert!(strike(&mut rig, K::ArrowDown, Some(K::Num2)).is_empty());

        // Colemak prints L, Pattern / song mode's key, where U is: that key plays B6 and the mode stays.
        let song = rig.app().session.song_mode;
        assert_eq!(strike(&mut rig, K::L, Some(K::U)), [root + 23]);
        assert_eq!(rig.app().session.song_mode, song, "the piano key is not the shortcut");
        // Where L is on a US keyboard it plays nothing, so it is the shortcut there.
        assert!(strike(&mut rig, K::L, Some(K::L)).is_empty());
        assert_ne!(rig.app().session.song_mode, song);
        // With the typing keyboard off every key is a shortcut again.
        rig.h.state_mut().session.typing_keyboard = false;
        assert!(strike(&mut rig, K::L, Some(K::U)).is_empty());
        assert_eq!(rig.app().session.song_mode, song);
    }

    fn typed_key(key: egui::Key, physical_key: Option<egui::Key>, pressed: bool, modifiers: egui::Modifiers) -> egui::Event {
        egui::Event::Key { key, physical_key, pressed, repeat: false, modifiers }
    }

    fn composing(text: &str) -> egui::Event {
        egui::Event::Ime(egui::ImeEvent::Preedit { text: text.into(), active_range_chars: None })
    }

    /// Runs a frame that gets all of `events`, where the harness gives each a frame of its own.
    fn in_one_frame(rig: &mut rig::Rig, events: impl IntoIterator<Item = egui::Event>) {
        rig.h.input_mut().events.extend(events);
        rig.frames(1);
    }

    /// Presses `keys` of a US keyboard, does `meanwhile`, and lets them go with `modifiers` down.
    fn hold_through(rig: &mut rig::Rig, keys: &[egui::Key], meanwhile: fn(&mut rig::Rig), modifiers: egui::Modifiers) {
        for key in keys {
            rig.h.event(typed_key(*key, Some(*key), true, egui::Modifiers::NONE));
        }
        rig.frames(8);
        assert_eq!(rig.app().held.len(), keys.len(), "the keys sound");
        meanwhile(rig);
        rig.frames(2);
        // The last key repeats while it is held, and types into what has the keyboard by now.
        for _ in 0..3 {
            let repeat = typed_key(keys[keys.len() - 1], keys.last().copied(), true, modifiers);
            in_one_frame(rig, [repeat, egui::Event::Text("t".into())]);
        }
        assert_eq!(rig.app().held.len(), keys.len(), "the notes last until their keys come up");
        for key in keys {
            rig.h.event(typed_key(*key, Some(*key), false, modifiers));
        }
        rig.frames(2);
    }

    #[test]
    fn a_typed_note_ends_when_its_key_comes_up_whatever_has_the_keyboard_by_then() {
        use egui::{Key as K, Modifiers as M};
        use std::collections::BTreeSet;
        type Moment = (&'static str, fn(&mut rig::Rig), M);
        let moments: [Moment; 11] = [
            ("nothing", |_| {}, M::NONE),
            ("a rack step", |rig| rig.click("rack.0.step3"), M::NONE),
            ("the tempo clicked", |rig| rig.click("transport.tempo"), M::NONE),
            ("the tempo typed", |rig| rig.double_click("transport.tempo"), M::NONE),
            ("a search", |rig| rig.click("browser.search"), M::NONE),
            ("a dialog", |rig| dialogs::ask(rig.h.state_mut(), "Rename", "Verse", "pattern.rename", json!({})), M::NONE),
            ("Shift", |_| {}, M::SHIFT),
            ("Ctrl", |_| {}, M::CTRL),
            ("Command", |_| {}, M::COMMAND),
            ("Alt", |_| {}, M::ALT),
            ("Shift in a search", |rig| rig.click("browser.search"), M::SHIFT),
        ];
        for (name, meanwhile, modifiers) in moments {
            let mut rig = rig::Rig::with(Session::default(), 1.0 / 60.0);
            rig.frames(3);
            rig.click("transport.record");
            rig.click("transport.play");
            hold_through(&mut rig, &[K::Z, K::Num3, K::T], meanwhile, modifiers);
            assert!(rig.app().held.is_empty(), "{name}: a note stays on");
            let session = &rig.app().session;
            let written: BTreeSet<u8> = session.project.patterns[session.pattern].notes.values().flatten().map(|note| note.key).collect();
            assert_eq!(written, BTreeSet::from([60, 75, 79]), "{name}: the notes are recorded");
        }
    }

    #[test]
    fn a_typed_note_ends_when_its_key_may_come_up_unseen() {
        let moments: [(&str, fn(&mut rig::Rig), fn(&mut rig::Rig)); 3] = [
            (
                "an input method composing",
                |rig| {
                    rig.click("browser.search");
                    rig.h.event(composing("ㅎ"));
                },
                |rig| {
                    rig.h.event(composing(""));
                    rig.click("rack.0.step3");
                    rig.h.event(typed_key(egui::Key::Z, Some(egui::Key::Z), false, egui::Modifiers::NONE));
                },
            ),
            ("another window", |rig| rig.h.event(egui::Event::WindowFocused(false)), |rig| rig.h.event(egui::Event::WindowFocused(true))),
            (
                "switched off",
                |rig| _ = rig.run("options.typingKeyboard", json!({"on": false})),
                |rig| {
                    rig.run("options.typingKeyboard", json!({"on": true}));
                    rig.h.event(typed_key(egui::Key::Z, Some(egui::Key::Z), false, egui::Modifiers::NONE));
                },
            ),
        ];
        let press = typed_key(egui::Key::Z, Some(egui::Key::Z), true, egui::Modifiers::NONE);
        for (name, leave, come_back) in moments {
            let mut rig = rig::Rig::with(Session::default(), 1.0 / 60.0);
            rig.frames(3);
            rig.h.event(press.clone());
            rig.frames(2);
            assert_eq!(rig.app().held.len(), 1, "{name}: the key sounds");
            leave(&mut rig);
            rig.frames(2);
            assert!(rig.app().held.is_empty(), "{name}: the note stays on");
            come_back(&mut rig);
            rig.h.event(press.clone());
            rig.frames(2);
            assert_eq!(rig.app().held.len(), 1, "{name}: the key plays again");
        }
    }

    #[test]
    fn a_typed_key_held_through_composing_is_silent_until_it_is_pressed_again() {
        let [down, up] = [true, false].map(|pressed| typed_key(egui::Key::Z, Some(egui::Key::Z), pressed, egui::Modifiers::NONE));
        // macOS keeps the key-up to itself if the key comes up while composing: it counts as up when it repeats no more.
        for up_is_told in [true, false] {
            let mut rig = rig::Rig::with(Session::default(), 1.0 / 60.0);
            rig.frames(3);
            in_one_frame(&mut rig, [down.clone()]);
            in_one_frame(&mut rig, [composing("ㅎ")]);
            in_one_frame(&mut rig, [composing("")]);
            for _ in 0..20 {
                in_one_frame(&mut rig, [down.clone()]);
                rig.frames(4);
                assert!(rig.app().held.is_empty(), "the repeat of the key plays");
            }
            if up_is_told {
                in_one_frame(&mut rig, [up.clone()]);
            } else {
                in_one_frame(&mut rig, [composing("ㅎ")]);
                in_one_frame(&mut rig, [composing("")]);
                rig.frames(40);
            }
            in_one_frame(&mut rig, [down.clone()]);
            assert_eq!(rig.app().held.len(), 1, "key-up told {up_is_told}: the key plays again");
            in_one_frame(&mut rig, [up.clone()]);
            assert!(rig.app().held.is_empty(), "key-up told {up_is_told}: the note stays on");
        }
    }

    #[test]
    fn every_composition_of_a_frame_ends_the_typed_notes_that_sound_then() {
        use egui::{Key as K, Modifiers as M};
        let mut rig = rig::Rig::with(Session::default(), 1.0 / 60.0);
        rig.run("options.stepEdit", json!({"on": true}));
        rig.run("transport.record", json!({}));
        in_one_frame(&mut rig, [typed_key(K::Z, Some(K::Z), true, M::NONE)]);
        in_one_frame(&mut rig, [composing("ㅎ"), composing(""), typed_key(K::X, Some(K::X), true, M::NONE), composing("ㅎ")]);
        let written: Vec<_> = written_notes(&rig).iter().map(|note| (note.start, note.key)).collect();
        assert_eq!(written, [(0, 60), (24, 62)], "each note has its step");
        assert!(rig.app().held.is_empty(), "a note stays on");
    }

    #[test]
    fn a_typed_note_lasts_while_ctrl_makes_cut_copy_or_paste_of_its_repeats() {
        use egui::{Event as E, Key as K, Modifiers as M};
        let ctrl = M::CTRL | M::COMMAND;
        for (key, clip) in [(K::X, E::Cut), (K::C, E::Copy), (K::V, E::Paste("text".into()))] {
            for ctrl_comes_up_first in [true, false] {
                let case = format!("{key:?}, {clip:?}, Ctrl up first {ctrl_comes_up_first}");
                let mut rig = rig::Rig::with(Session::default(), 1.0 / 60.0);
                rig.frames(3);
                rig.click("transport.record");
                rig.click("transport.play");
                in_one_frame(&mut rig, [typed_key(key, Some(key), true, M::NONE)]);
                in_one_frame(&mut rig, [E::ModifiersChanged(ctrl)]);
                // What egui-winit makes of the first repeat, and of the next ones.
                in_one_frame(&mut rig, [clip.clone(), typed_key(key, Some(key), false, ctrl)]);
                for _ in 0..5 {
                    in_one_frame(&mut rig, [clip.clone()]);
                    rig.frames(3);
                    assert_eq!(rig.app().held.len(), 1, "{case}: the note ends with its key down");
                }
                if ctrl_comes_up_first {
                    in_one_frame(&mut rig, [E::ModifiersChanged(M::NONE)]);
                    in_one_frame(&mut rig, [typed_key(key, Some(key), true, M::NONE)]);
                    assert_eq!(rig.app().held.len(), 1, "{case}: the note ends with Ctrl");
                    in_one_frame(&mut rig, [typed_key(key, Some(key), false, M::NONE)]);
                } else {
                    // No key-up comes.
                    rig.frames(40);
                }
                assert!(rig.app().held.is_empty(), "{case}: the note stays on");
                assert_eq!(written_notes(&rig).len(), 1, "{case}: one note is recorded");
                in_one_frame(&mut rig, [E::ModifiersChanged(M::NONE)]);
                in_one_frame(&mut rig, [typed_key(key, Some(key), true, M::NONE)]);
                assert_eq!(rig.app().held.len(), 1, "{case}: the key plays again right after Ctrl");
            }
        }
    }

    #[test]
    fn typed_keys_play_in_their_order_when_tabs_spread_their_frame_over_more() {
        use egui::{Key as K, Modifiers as M};
        // Tab moves the focus once the keys before it are done, and what follows waits.
        let tab = [(K::Tab, true), (K::Tab, false)];
        let [z, x] = [K::Z, K::X].map(|key| [(key, true), (key, false)]);
        let cases = [
            ([&z[..], &tab, &x[..1]].concat(), vec![(0, 60), (24, 62)], 1),
            ([&z[..], &tab, &x].concat(), vec![(0, 60), (24, 62)], 0),
            ([&z[..], &tab, &x, &tab, &[(K::C, true)]].concat(), vec![(0, 60), (24, 62), (48, 64)], 1),
            // Z is still down when X goes down, so they share a step.
            ([&z[..1], &tab, &x[..1], &z[1..]].concat(), vec![(0, 60), (0, 62)], 1),
        ];
        for (keys, notes, held) in cases {
            let mut rig = rig::Rig::with(Session::default(), 1.0 / 60.0);
            rig.run("options.stepEdit", json!({"on": true}));
            rig.run("transport.record", json!({}));
            in_one_frame(&mut rig, keys.iter().map(|(key, pressed)| typed_key(*key, Some(*key), *pressed, M::NONE)));
            rig.frames(4);
            let mut written: Vec<_> = written_notes(&rig).iter().map(|note| (note.start, note.key)).collect();
            written.sort_unstable();
            assert_eq!((written, rig.app().held.len()), (notes, held), "{keys:?}");
        }
    }

    #[test]
    fn a_typed_key_that_a_shortcut_took_is_silent_until_it_is_pressed_again() {
        use egui::{Key as K, Modifiers as M};
        let mut session = Session::default();
        session.view.piano_roll = true;
        let mut rig = rig::Rig::with(session, 1.0 / 60.0);
        rig.run("note.add", json!({"start": 0, "key": 72}));
        let over = rig.rect("piano").center();
        rig.send("ui.move", json!({"x": over.x, "y": over.y}));
        in_one_frame(&mut rig, [egui::Event::ModifiersChanged(M::SHIFT), typed_key(K::C, Some(K::C), true, M::SHIFT)]);
        assert_eq!(rig.app().piano.selected, [0], "Shift+C selects by color");
        in_one_frame(&mut rig, [egui::Event::ModifiersChanged(M::NONE)]);
        for _ in 0..3 {
            in_one_frame(&mut rig, [typed_key(K::C, Some(K::C), true, M::NONE)]);
            assert!(rig.app().held.is_empty(), "the repeat of the shortcut's key plays");
        }
        in_one_frame(&mut rig, [false, true].map(|pressed| typed_key(K::C, Some(K::C), pressed, M::NONE)));
        assert_eq!(rig.app().held.len(), 1, "the key plays again");
    }

    #[test]
    fn a_tab_ends_a_pass_only_after_other_keys() {
        use egui::{Key as K, Modifiers as M};
        let key = |key, pressed| typed_key(key, Some(key), pressed, M::NONE);
        let tab = key(K::Tab, true);
        let cases = [
            (vec![tab.clone(); 30], None),
            (vec![egui::Event::PointerMoved(egui::Pos2::ZERO), tab.clone(), key(K::X, true)], None),
            (vec![key(K::X, true), tab.clone(), key(K::C, true)], Some(1)),
            (vec![egui::Event::Text("x".into()), tab.clone()], Some(1)),
            (vec![tab.clone(), key(K::Tab, false), tab], Some(2)),
        ];
        for (events, end) in cases {
            assert_eq!(end_of_pass(&events), end, "{events:?}");
        }
    }

    #[test]
    fn a_typed_key_that_comes_up_under_another_name_ends_its_own_note() {
        use egui::{Key as K, Modifiers as M};
        // A QWERTZ Y whose release a browser sends by its letter alone, after Ctrl: the key may still be
        // down, so its note lasts until it no longer repeats. And a key pressed by name, let go by its place.
        for (down, up) in [((K::Y, Some(K::Z)), (K::Y, None)), ((K::Z, None), (K::Z, Some(K::Z)))] {
            let mut rig = rig::Rig::with(Session::default(), 1.0 / 60.0);
            rig.frames(3);
            rig.h.event(typed_key(down.0, down.1, true, M::NONE));
            rig.frames(2);
            assert_eq!(rig.app().held.len(), 1, "{down:?} sounds");
            // Another key coming up leaves it alone.
            rig.h.event(typed_key(K::X, Some(K::X), false, M::NONE));
            rig.frames(2);
            assert_eq!(rig.app().held.len(), 1, "{down:?} lasts");
            rig.h.event(typed_key(up.0, up.1, false, M::NONE));
            rig.frames(if up.1.is_none() { 40 } else { 2 });
            assert!(rig.app().held.is_empty(), "{down:?} let go as {up:?} stays on");
        }
    }

    #[test]
    fn typed_keys_play_in_the_order_they_came_within_one_frame() {
        let [down, up] = [true, false].map(|pressed| typed_key(egui::Key::Z, Some(egui::Key::Z), pressed, egui::Modifiers::NONE));
        let left = egui::Event::WindowFocused(false);
        let [starts, stops] = ["ㅎ", ""].map(composing);
        let batches = [
            (vec![&down, &up], 0),
            (vec![&down, &up, &down], 1),
            (vec![&down, &left], 0),
            (vec![&left, &down], 1),
            (vec![&down, &starts], 0),
            (vec![&down, &stops], 1),
            (vec![&starts, &stops, &down], 1),
            (vec![&down, &starts, &stops, &down], 0),
            (vec![&down, &starts, &stops, &up, &down], 1),
        ];
        for (events, sounding) in batches {
            let mut rig = rig::Rig::with(Session::default(), 1.0 / 60.0);
            rig.frames(3);
            in_one_frame(&mut rig, events.iter().map(|event| (*event).clone()));
            rig.frames(1);
            assert_eq!(rig.app().held.len(), sounding, "{events:?}");
        }
    }

    #[test]
    fn a_typed_key_pressed_as_another_comes_up_in_the_same_frame_is_played_with_it() {
        use egui::{Key as K, Modifiers as M};
        // Also when another window gets the keyboard in that frame.
        for left in [None, Some(egui::Event::WindowFocused(false))] {
            let mut rig = rig::Rig::with(Session::default(), 1.0 / 60.0);
            rig.run("options.stepEdit", json!({"on": true}));
            rig.run("transport.record", json!({}));
            in_one_frame(&mut rig, [typed_key(K::Z, Some(K::Z), true, M::NONE)]);
            let keys = [typed_key(K::X, Some(K::X), true, M::NONE), typed_key(K::Z, Some(K::Z), false, M::NONE)];
            in_one_frame(&mut rig, keys.into_iter().chain(left.clone()));
            let written: Vec<_> = written_notes(&rig).iter().map(|note| (note.start, note.key)).collect();
            assert_eq!(written, [(0, 60), (0, 62)], "{left:?}: keys held together share a step");
        }
    }

    fn written_notes(rig: &rig::Rig) -> Vec<&loopcraft_project::Note> {
        let session = &rig.app().session;
        session.project.patterns[session.pattern].notes.values().flatten().collect()
    }

    /// Runs a frame of a hidden window, a second after the last: the input step and the logic, no pass.
    /// Gives the events that eframe keeps for the next pass.
    fn hidden_frame(rig: &mut rig::Rig, minimized: Option<bool>, events: &[egui::Event]) -> Vec<egui::Event> {
        use eframe::App as _;
        let ctx = rig.h.ctx.clone();
        let focused = !events.contains(&egui::Event::WindowFocused(false));
        let mut raw = egui::RawInput { time: Some(ctx.input(|i| i.time) + 1.0), events: events.to_vec(), focused, ..Default::default() };
        raw.viewports.entry(raw.viewport_id).or_default().minimized = minimized;
        let app = rig.h.state_mut();
        app.raw_input_hook(&ctx, &mut raw);
        _ = ctx.run_logic(&raw, |ctx| app.logic(ctx, &mut eframe::Frame::_new_kittest()));
        raw.events
    }

    #[test]
    fn a_typed_key_that_comes_up_in_a_hidden_window_ends_its_note_there() {
        use egui::{Key as K, Modifiers as M};
        let [down, up] = [true, false].map(|pressed| typed_key(K::Z, Some(K::Z), pressed, M::NONE));
        let other = typed_key(K::X, Some(K::X), true, M::NONE);
        let [starts, stops] = ["ㅎ", ""].map(composing);
        // What sounds while the window is hidden, and once it is back: a key pressed meanwhile plays then.
        let batches = [
            (vec![], 1, 1),
            (vec![&up], 0, 0),
            (vec![&other], 1, 2),
            (vec![&other, &up], 0, 1),
            (vec![&up, &down], 0, 1),
            (vec![&starts], 0, 0),
            (vec![&starts, &stops, &down], 0, 0),
            (vec![&starts, &stops, &up, &down], 0, 1),
        ];
        for (events, hidden, back) in batches {
            for minimized in [Some(true), None] {
                let mut rig = rig::Rig::with(Session::default(), 1.0 / 60.0);
                rig.frames(3);
                in_one_frame(&mut rig, [down.clone()]);
                let events: Vec<_> = events.iter().map(|event| (*event).clone()).collect();
                let kept = hidden_frame(&mut rig, minimized, &events);
                assert_eq!(rig.app().held.len(), hidden, "{events:?}, minimized {minimized:?}");
                let kept = hidden_frame(&mut rig, minimized, &kept);
                in_one_frame(&mut rig, kept);
                assert_eq!(rig.app().held.len(), back, "{events:?}, back from minimized {minimized:?}");
            }
        }
    }

    #[test]
    fn a_typed_note_that_ends_in_a_hidden_window_is_as_long_in_the_score_log_as_it_was_held() {
        let up = typed_key(egui::Key::Z, Some(egui::Key::Z), false, egui::Modifiers::NONE);
        for (on, ends) in [(true, egui::Event::WindowFocused(false)), (true, up), (true, composing("ㅎ")), (false, composing(""))] {
            for minimized in [Some(true), None] {
                let mut rig = rig::Rig::with(Session::default(), 1.0 / 60.0);
                rig.frames(3);
                in_one_frame(&mut rig, [typed_key(egui::Key::Z, Some(egui::Key::Z), true, egui::Modifiers::NONE)]);
                rig.h.state_mut().session.typing_keyboard = on;
                hidden_frame(&mut rig, minimized, std::slice::from_ref(&ends));
                assert!(rig.app().held.is_empty(), "{ends:?}, on {on}, minimized {minimized:?}: the note stays on");
                rig.run("tools.dumpScoreLog", json!({}));
                let second = (1.0 / loopcraft_audio::ticks_to_secs(&rig.app().session.project, 1)).round() as u32;
                let lengths: Vec<_> = written_notes(&rig).iter().map(|note| note.len).collect();
                assert_eq!(lengths, [second], "{ends:?}, on {on}, minimized {minimized:?}");
            }
        }
    }

    #[test]
    fn a_typed_note_is_recorded_up_to_where_the_song_is_whatever_ends_it() {
        let ends: [(&str, fn(&mut rig::Rig)); 5] = [
            ("its key", |rig| in_one_frame(rig, [typed_key(egui::Key::Z, Some(egui::Key::Z), false, egui::Modifiers::NONE)])),
            ("another window", |rig| in_one_frame(rig, [egui::Event::WindowFocused(false)])),
            ("switched off", |rig| {
                rig.h.state_mut().session.typing_keyboard = false;
                rig.frames(1);
            }),
            ("minimised", |rig| _ = hidden_frame(rig, Some(true), &[egui::Event::WindowFocused(false)])),
            // Wayland doesn't say that a window is out of sight.
            ("hidden unannounced", |rig| _ = hidden_frame(rig, None, &[egui::Event::WindowFocused(false)])),
        ];
        for (name, end) in ends {
            let mut rig = rig::Rig::with(Session::default(), 1.0 / 60.0);
            rig.frames(3);
            rig.click("transport.record");
            rig.click("transport.play");
            in_one_frame(&mut rig, [typed_key(egui::Key::Z, Some(egui::Key::Z), true, egui::Modifiers::NONE)]);
            rig.frames(8);
            // The song moves on between two frames.
            let mut audio = vec![0.0; 2 * 24_000];
            rig.h.state_mut().session.with_renderer(|r| r.render(&mut audio));
            let before = rig.app().transport.tick;
            end(&mut rig);
            assert!(rig.app().held.is_empty(), "{name}: the note stays on");
            assert!(rig.app().transport.tick > before, "{name}: the song moved on");
            let lengths: Vec<_> = written_notes(&rig).iter().map(|note| note.len).collect();
            assert_eq!(lengths, [96], "{name}");
        }
    }

    #[test]
    fn charcoal_is_the_default_theme_and_every_theme_draws_the_whole_desk() {
        use loopcraft_engine::Theme;
        assert_eq!((Session::default().view.theme, loopcraft_engine::prefs::Prefs::default().theme), (Theme::Charcoal, Theme::Charcoal));
        for theme in Theme::ALL {
            let mut session = Session::default();
            session.view.theme = theme;
            // Every docked panel, and a floating one: their group headers carry their tools.
            (session.view.piano_roll, session.view.mixer, session.view.floating.mixer) = (true, true, true);
            // The whole app window, as a host with custom chrome opens it, on in-memory settings.
            let mut rig = rig::Rig::windows(session, 1.0 / 60.0, LoopcraftApp::with_custom_chrome);
            rig.h.set_size(egui::vec2(1600.0, 900.0));
            rig.frames(4);
            // The desk bar, the panels' tools and the dock's own keys (a tab, a group's menu).
            for id in ["transport.play", "master.volume", "piano.tool.draw", "rack.filter", "rack.swing", "panel.pianoRoll.tab", "panel.mixer.menu"] {
                assert!(rig.has(id), "{theme:?}: {id} is not drawn");
            }
        }
    }

    #[test]
    fn tempo_wheel_normalizes_line_and_point_units() {
        use egui::vec2;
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
        // Some hosts turn Shift-wheel into a horizontal delta.
        rig.h.event(wheel(egui::MouseWheelUnit::Line, vec2(-1.0, 0.0), true));
        rig.frames(2);
        let fine = rig.app().session.project.tempo;
        assert!((settled - fine - 0.1).abs() < 1e-3);
        rig.h.event(wheel(egui::MouseWheelUnit::Page, vec2(0.0, 1.0), false));
        rig.frames(2);
        assert!((rig.app().session.project.tempo - fine - 3.0).abs() < 1e-3);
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
        app.attach_audio_recorder(Box::new(Input(true, loud.clone(), None)));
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
    fn a_take_that_a_record_marker_begins_is_held_as_what_played_the_song_was() {
        for held in [true, false] {
            let (mut app, _) = app("record-marker-held");
            let write = std::env::temp_dir();
            app.exec("options.recordAudio", json!({"on": true}));
            app.exec("transport.mode", json!({"mode": "song"}));
            app.exec("playlist.addClip", json!({"start": 0}));
            app.exec("marker.add", json!({"tick": 96, "kind": "record"}));
            let nowhere = craft_mcp::roots::Roots::new(&[write], &[]).unwrap();
            app.session.hold_to(held.then_some(nowhere));
            app.exec("transport.play", json!({}));
            app.session.hold_to(None);
            app.session.with_renderer(|r| r.render(&mut vec![0.0; 96000 * 2]));
            app.begin_frame(&egui::Context::default());
            assert!(app.session.live.armed);
            assert_eq!(app.session.take_file().is_err(), held);
        }
    }

    #[test]
    fn step_edit_writes_played_chords_at_the_cursor_on_the_snap_grid() {
        let (mut app, _) = app("step-edit");
        app.exec("options.stepEdit", json!({}));
        app.session.view.snap = loopcraft_engine::views::Snap::Beat;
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
        app.attach_audio_recorder(Box::new(Input(true, Default::default(), None)));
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
    fn a_note_snapped_to_the_end_of_a_looping_pattern_stays_inside_it() {
        // One bar is 96000 frames; a key struck just before its end snaps to the end. The next lap
        // starts with it, or with no next lap (Loop record off, or a stop first) it is the last step.
        for (looping, stop_early, landed) in [(true, false, 0), (false, false, 15 * STEP), (true, true, 15 * STEP)] {
            let (mut app, _dir) = app("pattern-end");
            app.exec("options.loopRecord", json!({"on": looping}));
            app.exec("transport.record", json!({}));
            app.exec("transport.play", json!({}));
            advance(&mut app, 0);
            advance(&mut app, 95000);
            app.play(62, true, None);
            advance(&mut app, 500);
            app.play(62, false, None);
            if !stop_early {
                advance(&mut app, 3000);
            }
            app.exec("transport.stop", json!({}));
            advance(&mut app, 0);
            let bar = app.session.project.bar_ticks();
            assert_eq!((notes(&app), app.session.project.pattern_len(0)), (vec![(landed, 62, STEP)], bar), "loop {looping}, stopped early {stop_early}");
        }
    }

    #[test]
    fn a_key_struck_with_the_playhead_resting_on_the_pattern_end_stays_inside_it() {
        // A buffer can end on tick 384 before the playhead wraps: the strike is still this lap's.
        for (stop_held, landed) in [(false, 0), (true, 15 * STEP)] {
            let (mut app, _dir) = app("pattern-end-rest");
            app.exec("transport.record", json!({}));
            app.exec("transport.play", json!({}));
            advance(&mut app, 0);
            advance(&mut app, 96000);
            app.play(62, true, None);
            if !stop_held {
                advance(&mut app, 3000);
                app.play(62, false, None);
                advance(&mut app, 3000);
            }
            app.exec("transport.stop", json!({}));
            advance(&mut app, 0);
            let starts: Vec<_> = notes(&app).iter().map(|n| n.0).collect();
            assert_eq!((starts, app.session.project.pattern_len(0)), (vec![landed], app.session.project.bar_ticks()), "stopped held {stop_held}");
        }
    }

    #[test]
    fn a_key_struck_with_the_playhead_a_hair_past_the_pattern_end_stays_inside_it() {
        // A buffer that ends on the wrap's frame leaves the playhead a fraction past the end until
        // the next one: the strike still goes on the next lap, and the pattern keeps its length.
        let (mut app, _dir) = app("pattern-end-past");
        app.exec("transport.record", json!({}));
        app.exec("transport.play", json!({}));
        advance(&mut app, 0);
        advance(&mut app, 96000);
        app.transport.tick = 384.002;
        app.play(62, true, None);
        app.transport.tick = 384.5;
        app.play(62, false, None);
        advance(&mut app, 3000);
        app.exec("transport.stop", json!({}));
        advance(&mut app, 0);
        let starts: Vec<_> = notes(&app).iter().map(|n| n.0).collect();
        assert_eq!((starts, app.session.project.pattern_len(0)), (vec![0], app.session.project.bar_ticks()));
    }

    #[test]
    fn a_note_waiting_for_the_next_lap_stays_in_this_one_when_the_playhead_seeks_back() {
        let (mut app, _dir) = app("pattern-end-seek");
        app.exec("transport.record", json!({}));
        app.exec("transport.play", json!({}));
        advance(&mut app, 0);
        advance(&mut app, 95000);
        app.play(62, true, None);
        advance(&mut app, 500);
        app.play(62, false, None);
        app.exec("transport.seek", json!({"tick": 4 * STEP}));
        advance(&mut app, 0);
        app.exec("transport.stop", json!({}));
        advance(&mut app, 0);
        assert_eq!(notes(&app), vec![(15 * STEP, 62, STEP)]);
    }

    #[test]
    fn seeking_back_in_a_pattern_keeps_a_take_with_loop_record_off_open() {
        let (mut app, _dir) = app("pattern-seek-open");
        app.exec("options.loopRecord", json!({"on": false}));
        app.exec("transport.record", json!({}));
        app.exec("transport.play", json!({}));
        advance(&mut app, 0);
        advance(&mut app, 95000);
        app.play(62, true, None);
        advance(&mut app, 500);
        app.play(62, false, None);
        app.exec("transport.seek", json!({"tick": 4 * STEP}));
        advance(&mut app, 0);
        assert!(app.session.live.recording_pass(), "a seek is no lap");
        app.play(64, true, None);
        advance(&mut app, 3000);
        app.play(64, false, None);
        app.exec("transport.stop", json!({}));
        advance(&mut app, 0);
        let keys: Vec<_> = notes(&app).iter().map(|n| n.1).collect();
        assert_eq!(keys, vec![64, 62], "the note after the seek is recorded too");
    }

    #[test]
    fn a_note_waiting_for_the_next_lap_lands_on_it_when_stop_follows_an_unseen_wrap() {
        let (mut app, _dir) = app("pattern-wrap-stop");
        app.exec("transport.record", json!({}));
        app.exec("transport.play", json!({}));
        advance(&mut app, 0);
        advance(&mut app, 95000);
        app.play(62, true, None);
        advance(&mut app, 500);
        app.play(62, false, None);
        // The playhead goes round, and Stop comes before the app's next frame sees it.
        app.session.with_renderer(|r| r.render(&mut [0.0; 6000]));
        app.exec("transport.stop", json!({}));
        advance(&mut app, 0);
        assert_eq!(notes(&app), vec![(0, 62, STEP)]);
    }

    #[test]
    fn a_note_moved_to_the_last_grid_position_ends_inside_the_pattern() {
        // A 3/32 bar is shorter than the grid's step after it: the note is cut to fit it.
        let (mut app, _dir) = app("pattern-end-short");
        app.exec("pattern.timeSignature", json!({"numerator": 3, "denominator": 32}));
        let bar = app.session.project.bar_ticks();
        app.exec("transport.record", json!({}));
        app.exec("transport.play", json!({}));
        advance(&mut app, 0);
        advance(&mut app, bar as usize * 250);
        app.play(62, true, None);
        app.exec("transport.stop", json!({}));
        advance(&mut app, 0);
        let notes = notes(&app);
        assert!(!notes.is_empty() && notes.iter().all(|n| n.0 + n.2 <= bar), "{notes:?} in a bar of {bar}");
        assert_eq!(app.session.project.pattern_len(0), bar);
    }

    #[test]
    fn a_note_carried_to_the_next_lap_of_a_short_pattern_ends_inside_it() {
        // A 1/32 bar is shorter than the grid's step: struck on its end, the note starts the next lap and fits it.
        let (mut app, _dir) = app("pattern-end-short-wrap");
        app.exec("pattern.timeSignature", json!({"numerator": 1, "denominator": 32}));
        let bar = app.session.project.bar_ticks();
        app.exec("transport.record", json!({}));
        app.exec("transport.play", json!({}));
        advance(&mut app, 0);
        advance(&mut app, bar as usize * 250);
        app.play(62, true, None);
        app.play(62, false, None);
        advance(&mut app, 1000);
        app.exec("transport.stop", json!({}));
        advance(&mut app, 0);
        let notes = notes(&app);
        assert!(notes.iter().any(|n| n.0 == 0) && notes.iter().all(|n| n.0 + n.2 <= bar), "{notes:?} in a bar of {bar}");
        assert_eq!(app.session.project.pattern_len(0), bar);
    }

    #[test]
    fn a_wrap_the_app_sees_only_past_the_tick_it_last_saw_ends_a_take_with_loop_record_off() {
        let (mut app, _dir) = app("pattern-wrap-past");
        app.exec("options.loopRecord", json!({"on": false}));
        app.exec("transport.record", json!({}));
        app.exec("transport.play", json!({}));
        advance(&mut app, 0);
        assert!(app.session.live.recording_pass());
        // A whole bar and four ticks go by before the next frame.
        advance(&mut app, 96000 + 1000);
        assert!(app.transport.tick > 0.0 && !app.session.live.recording_pass(), "the lap closed the take");
    }

    #[test]
    fn a_lap_closes_where_the_renderer_wrapped_when_a_longer_pattern_is_selected_first() {
        let (mut app, _dir) = app("pattern-wrap-select");
        app.exec("pattern.length", json!({"bars": 1}));
        let bar = app.session.project.bar_ticks();
        app.exec("note.add", json!({"channel": 0, "pattern": 0, "start": bar + 4 * STEP, "key": 70}));
        app.exec("options.blendNotes", json!({"on": false}));
        app.exec("options.loopRecord", json!({"on": false}));
        app.exec("transport.record", json!({}));
        app.exec("transport.play", json!({}));
        advance(&mut app, 0);
        // The playhead goes round, and a two-bar pattern is selected before the app's next frame sees it.
        app.session.with_renderer(|r| r.render(&mut vec![0.0; (96000 + 1000) * 2]));
        app.exec("pattern.add", json!({}));
        app.exec("pattern.length", json!({"bars": 2}));
        advance(&mut app, 0);
        assert!(!app.session.live.recording_pass(), "the lap closed the take");
        assert!(notes(&app).iter().any(|n| n.0 == bar + 4 * STEP), "the note past the lap played is kept: {:?}", notes(&app));
    }

    #[test]
    fn a_wrap_before_a_seek_the_app_has_not_seen_still_closes_the_lap() {
        for looping in [true, false] {
            let (mut app, _dir) = app("pattern-wrap-seek");
            app.exec("options.loopRecord", json!({"on": looping}));
            app.exec("transport.record", json!({}));
            app.exec("transport.play", json!({}));
            advance(&mut app, 0);
            advance(&mut app, 95000);
            app.play(62, true, None);
            advance(&mut app, 500);
            app.play(62, false, None);
            // The playhead goes round, then seeks, before the app's next frame sees either.
            app.session.with_renderer(|r| r.render(&mut [0.0; 6000]));
            app.exec("transport.seek", json!({"tick": 4 * STEP}));
            advance(&mut app, 0);
            if looping {
                app.exec("transport.stop", json!({}));
                advance(&mut app, 0);
                assert_eq!(notes(&app), vec![(0, 62, STEP)], "the note lands on the lap played");
            } else {
                assert!(!app.session.live.recording_pass(), "the lap closed the take");
            }
        }
    }

    #[test]
    fn a_seek_then_a_wrap_the_app_has_not_seen_closes_a_take_with_loop_record_off() {
        let (mut app, _dir) = app("pattern-seek-wrap");
        app.exec("options.loopRecord", json!({"on": false}));
        app.exec("transport.record", json!({}));
        app.exec("transport.play", json!({}));
        advance(&mut app, 0);
        advance(&mut app, 96 * 250);
        // From tick 96 to 376, then round the bar's end at 384, before the app's next frame.
        app.exec("transport.seek", json!({"tick": 376}));
        app.session.with_renderer(|r| r.render(&mut [0.0; 2 * 12 * 250]));
        advance(&mut app, 0);
        assert!(!app.session.live.recording_pass(), "the wrap closed the take");
    }

    #[test]
    fn a_wrap_after_more_seeks_than_are_kept_still_closes_a_take_with_loop_record_off() {
        let (mut app, _dir) = app("pattern-seeks-wrap");
        app.exec("options.loopRecord", json!({"on": false}));
        app.exec("transport.record", json!({}));
        app.exec("transport.play", json!({}));
        advance(&mut app, 0);
        advance(&mut app, 50 * 250);
        // Eight seeks, then round the pattern's end, all before the app's next frame.
        for tick in [100, 200, 100, 200, 100, 200, 100, 376] {
            app.exec("transport.seek", json!({"tick": tick}));
        }
        app.session.with_renderer(|r| r.render(&mut vec![0.0; 2 * 12 * 250]));
        advance(&mut app, 0);
        assert!(!app.session.live.recording_pass(), "the wrap closed the take");
    }

    #[test]
    fn a_wrap_a_seek_and_another_wrap_the_app_has_not_seen_each_count() {
        // Round from the takes start to tick 1, on to 200, round again to 6, all before the apps
        // next frame. With Blend off and Loop record on, the lap played from 200 replaces the note
        // at 300, and the note at 96, which the seek skipped, stays.
        let (mut app, _dir) = app("pattern-wrap-seek-wrap");
        for start in [96, 300] {
            app.exec("note.add", json!({"channel": 0, "pattern": 0, "start": start, "key": 70}));
        }
        app.exec("options.blendNotes", json!({"on": false}));
        app.exec("transport.seek", json!({"tick": 370}));
        app.exec("transport.record", json!({}));
        app.exec("transport.play", json!({}));
        advance(&mut app, 0);
        app.session.with_renderer(|r| r.render(&mut vec![0.0; 2 * 15 * 250]));
        app.exec("transport.seek", json!({"tick": 200}));
        app.session.with_renderer(|r| r.render(&mut vec![0.0; 2 * 190 * 250]));
        advance(&mut app, 0);
        app.exec("transport.stop", json!({}));
        advance(&mut app, 0);
        let kept: Vec<_> = notes(&app).iter().filter(|n| n.1 == 70).map(|n| n.0).collect();
        assert_eq!(kept, [96], "the played lap from 200 replaces 300; the skipped 96 stays");
    }

    #[test]
    fn a_forward_seek_after_a_wrap_leaves_what_it_skipped_with_blend_off() {
        let (mut app, _dir) = app("pattern-wrap-skip");
        app.exec("note.add", json!({"channel": 0, "pattern": 0, "start": 48, "key": 70}));
        app.exec("options.blendNotes", json!({"on": false}));
        // The take starts late in the bar, past the note.
        app.exec("transport.seek", json!({"tick": 370}));
        app.exec("transport.record", json!({}));
        app.exec("transport.play", json!({}));
        advance(&mut app, 0);
        advance(&mut app, 10 * 250);
        // Round to tick 4, then on to 96, before the app's next frame.
        app.session.with_renderer(|r| r.render(&mut [0.0; 2 * 8 * 250]));
        app.exec("transport.seek", json!({"tick": 96}));
        advance(&mut app, 0);
        advance(&mut app, 1000);
        app.exec("transport.stop", json!({}));
        advance(&mut app, 0);
        assert!(notes(&app).iter().any(|n| (n.0, n.1) == (48, 70)), "the skipped note was deleted: {:?}", notes(&app));
    }

    #[test]
    fn a_seek_folded_into_a_wrap_in_a_full_list_of_moves_leaves_what_it_skipped_with_blend_off() {
        let (mut app, _dir) = app("pattern-full-skip");
        app.exec("note.add", json!({"channel": 0, "pattern": 0, "start": 96, "key": 70}));
        app.exec("options.blendNotes", json!({"on": false}));
        app.exec("options.loopRecord", json!({"on": true}));
        app.exec("transport.seek", json!({"tick": 370}));
        app.exec("transport.record", json!({}));
        app.exec("transport.play", json!({}));
        advance(&mut app, 0);
        advance(&mut app, 2 * 250);
        // Seek to the bar's end and play one tick round it, four times, then seek to 200, all
        // before the app's next frame: nine moves, one more than are kept, the last a seek.
        for _ in 0..4 {
            app.exec("transport.seek", json!({"tick": 384}));
            app.session.with_renderer(|r| r.render(&mut [0.0; 2 * 250]));
        }
        app.exec("transport.seek", json!({"tick": 200}));
        advance(&mut app, 0);
        app.exec("transport.stop", json!({}));
        advance(&mut app, 0);
        assert!(notes(&app).iter().any(|n| (n.0, n.1) == (96, 70)), "the skipped note was deleted: {:?}", notes(&app));
    }

    #[test]
    fn a_song_wrap_after_the_switch_from_a_pattern_take_leaves_its_notes_with_blend_off() {
        let (mut app, _dir) = app("pattern-switch-song-wrap");
        app.exec("note.add", json!({"channel": 0, "pattern": 0, "start": 48, "key": 70}));
        app.exec("options.blendNotes", json!({"on": false}));
        app.exec("options.loopRecord", json!({"on": true}));
        app.exec("transport.loop", json!({"start": 0, "end": 96}));
        app.exec("transport.seek", json!({"tick": 300}));
        app.exec("transport.record", json!({}));
        app.exec("transport.play", json!({}));
        advance(&mut app, 0);
        advance(&mut app, 10 * 250);
        // Song mode, and its loop goes round before the app's next frame.
        app.exec("transport.mode", json!({"mode": "song"}));
        app.session.with_renderer(|r| r.render(&mut vec![0.0; 2 * 120 * 250]));
        advance(&mut app, 0);
        app.exec("transport.stop", json!({}));
        advance(&mut app, 0);
        assert!(notes(&app).iter().any(|n| (n.0, n.1) == (48, 70)), "the pattern's note was deleted: {:?}", notes(&app));
    }

    #[test]
    fn a_note_waiting_for_the_next_lap_lands_on_it_when_song_mode_follows_an_unseen_wrap() {
        let (mut app, _dir) = app("pattern-wrap-mode");
        app.exec("transport.record", json!({}));
        app.exec("transport.play", json!({}));
        advance(&mut app, 0);
        advance(&mut app, 95000);
        app.play(62, true, None);
        advance(&mut app, 500);
        app.play(62, false, None);
        // The playhead goes round, and song mode comes before the app's next frame sees it.
        app.session.with_renderer(|r| r.render(&mut [0.0; 6000]));
        app.exec("transport.mode", json!({"mode": "song"}));
        advance(&mut app, 0);
        app.exec("transport.stop", json!({}));
        advance(&mut app, 0);
        assert_eq!(notes(&app), vec![(0, 62, STEP)]);
    }

    #[test]
    fn a_held_note_of_a_pattern_take_ended_by_song_mode_stays_inside_the_pattern() {
        let (mut app, _dir) = app("pattern-end-mode");
        app.exec("transport.record", json!({}));
        app.exec("transport.play", json!({}));
        advance(&mut app, 0);
        advance(&mut app, 95000);
        app.play(62, true, None);
        app.exec("transport.mode", json!({"mode": "song"}));
        advance(&mut app, 0);
        app.exec("transport.stop", json!({}));
        advance(&mut app, 0);
        let bar = app.session.project.bar_ticks();
        assert_eq!((notes(&app), app.session.project.pattern_len(0)), (vec![(15 * STEP, 62, STEP)], bar));
    }

    #[test]
    fn a_note_snapped_to_a_bar_inside_the_take_pattern_stays_there_when_a_shorter_one_is_selected() {
        let (mut app, _dir) = app("pattern-end-select");
        app.exec("pattern.length", json!({"bars": 2}));
        app.exec("transport.record", json!({}));
        app.exec("transport.play", json!({}));
        advance(&mut app, 0);
        advance(&mut app, 95000);
        app.play(62, true, None);
        app.exec("pattern.add", json!({}));
        assert_ne!(app.session.pattern, 0);
        app.play(62, false, None);
        app.exec("transport.stop", json!({}));
        advance(&mut app, 0);
        let bar = app.session.project.bar_ticks();
        assert_eq!((notes(&app), app.session.project.pattern_len(0)), (vec![(bar, 62, STEP)], 2 * bar));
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
    fn a_note_still_held_when_the_app_quits_is_kept_for_the_next_start() {
        let (mut app, _) = app("held-quit");
        (app.recovery, app.session.dirty) = (true, false);
        app.exec("options.blendNotes", json!({"on": false}));
        app.exec("transport.record", json!({}));
        app.exec("transport.play", json!({}));
        advance(&mut app, 1000);
        eframe::App::on_exit(&mut app);
        let kept = loopcraft_engine::autosave::recovery;
        assert!(!app.session.dirty && kept().is_none(), "nothing was played");

        app.exec("transport.stop", json!({}));
        advance(&mut app, 0);
        app.exec("note.add", json!({"start": STEP, "key": 70, "len": STEP}));
        app.exec("transport.play", json!({}));
        advance(&mut app, 1000);
        app.play(60, true, None);
        advance(&mut app, 12000);
        assert_eq!(notes(&app).len(), 1, "the held note is written when it ends");
        eframe::App::on_exit(&mut app);
        let keys: Vec<_> = kept().unwrap().patterns[0].notes.values().flatten().map(|n| n.key).collect();
        assert_eq!(keys, [60], "in place of the note the take passed over");
    }

    #[test]
    fn a_note_held_past_a_wrap_no_frame_has_seen_is_kept_on_exit_as_on_stop() {
        let taken = |quit: bool| {
            let (mut app, _) = app("held-wrap-quit");
            app.recovery = true;
            app.exec("transport.record", json!({}));
            app.exec("transport.play", json!({}));
            advance(&mut app, 12000);
            app.play(60, true, None);
            advance(&mut app, 12000);
            // The pattern wraps after the last frame before the end.
            let bar = app.session.project.bar_ticks() as usize;
            app.session.with_renderer(|r| r.render(&mut vec![0.0; bar * 500]));
            if quit {
                eframe::App::on_exit(&mut app);
                let project = loopcraft_engine::autosave::recovery().unwrap();
                app.exec("file.discardRecovery", json!({}));
                project.patterns[0].notes.clone()
            } else {
                app.exec("transport.stop", json!({}));
                advance(&mut app, 0);
                app.session.project.patterns[0].notes.clone()
            }
        };
        let (quit, stopped) = (taken(true), taken(false));
        assert!(!stopped.values().all(Vec::is_empty) && quit == stopped, "{quit:?}\n{stopped:?}");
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
            let (mut app, dir) = app("audio-only");
            if let Some(opens) = input {
                app.attach_audio_recorder(Box::new(Input(opens, Default::default(), None)));
            }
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
    fn the_wheels_moved_before_a_stop_in_the_same_poll_are_recorded() {
        use loopcraft_project::Target;
        let queued = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
        let (mut app, _) = app("clock-wheel");
        app.attach_midi_input(Box::new(Queued(queued.clone())));
        let id = app.session.project.channels[app.session.channel].id;
        app.exec("playlist.addClip", json!({"pattern": 0, "track": 0, "start": 0}));
        app.exec("playlist.setClip", json!({"clip": 0, "len": 8 * app.session.project.bar_ticks()}));
        app.exec("transport.mode", json!({"mode": "song"}));
        app.exec("options.midiClockIn", json!({"on": true}));
        app.exec("options.recordAutomation", json!({"on": true}));
        app.exec("options.midiRemote", json!({"on": true}));
        app.exec("controller.link", json!({"target": {"type": "channel-volume", "channel": id}, "cc": 1}));
        app.exec("transport.record", json!({"on": true}));
        app.exec("transport.play", json!({}));
        advance(&mut app, 12000);
        // The wheel up, the mod wheel down, then Stop, all in one poll.
        queued.borrow_mut().extend([vec![0xE0, 0x7F, 0x7F], vec![0xB0, 1, 0], vec![0xFC]]);
        app.midi_input();
        assert!(!app.session.with_renderer(|r| r.playing), "the clock stopped the song");
        let levels = |target: Target| {
            let curve = app.session.project.automation.iter().find(|a| a.target == target);
            curve.map(|a| a.points.iter().map(|p| p.value).collect::<Vec<_>>()).unwrap_or_default()
        };
        assert!(levels(Target::ChannelPitch { channel: id }).iter().any(|level| *level > 0.5), "{:?}", levels(Target::ChannelPitch { channel: id }));
        assert!(levels(Target::ChannelVolume { channel: id }).contains(&0.0), "{:?}", levels(Target::ChannelVolume { channel: id }));
    }

    #[test]
    fn a_note_in_the_poll_that_starts_the_song_is_recorded() {
        let queued = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
        let (mut app, _) = app("clock-continue");
        app.attach_midi_input(Box::new(Queued(queued.clone())));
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
    fn a_sample_struck_after_the_wheel_in_the_same_poll_starts_bent() {
        let queued = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
        let (mut app, dir) = app("wheel-then-key");
        app.attach_midi_input(Box::new(Queued(queued.clone())));
        std::fs::create_dir_all(&dir).unwrap();
        let wave = dir.join("sine.wav");
        crate::tests_journeys::write_wav(&wave, 96_000, |i| (i as f32 * std::f32::consts::TAU * 440.0 / 48_000.0).sin() * 0.5);
        app.exec("channel.add", json!({"kind": "sampler", "sample": wave.to_str().unwrap()}));
        app.exec("channel.settings", json!({"bend_range": 12}));
        app.exec("playlist.addClip", json!({"pattern": 0, "track": 0, "start": 0}));
        app.exec("playlist.setClip", json!({"clip": 0, "len": 8 * app.session.project.bar_ticks()}));
        app.exec("transport.mode", json!({"mode": "song"}));
        app.exec("options.recordAutomation", json!({"on": true}));
        app.exec("transport.record", json!({"on": true}));
        app.exec("transport.play", json!({}));
        advance(&mut app, 1000);
        let hz = |app: &LoopcraftApp| {
            app.session.with_renderer(|r| {
                let mut out = vec![0.0; 2 * 8192];
                out.chunks_mut(512).for_each(|block| r.render(block));
                let left: Vec<f32> = out.iter().step_by(2).skip(2048).copied().collect();
                left.windows(2).filter(|w| w[0] < 0.0 && w[1] >= 0.0).count() as f32 * r.sample_rate() / left.len() as f32
            })
        };
        queued.borrow_mut().push(vec![0x90, 60, 100]);
        app.midi_input();
        let base = hz(&app);
        queued.borrow_mut().push(vec![0x80, 60, 0]);
        app.midi_input();
        advance(&mut app, 8192);
        // The wheel all the way up, then a key, in one poll.
        queued.borrow_mut().extend([vec![0xE0, 0x7F, 0x7F], vec![0x90, 60, 100]]);
        app.midi_input();
        let bent = hz(&app);
        assert!(base > 300.0 && (bent / base - 2.0).abs() < 0.1, "{base} {bent}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_wheel_moved_in_the_poll_that_starts_the_song_is_undone_with_the_take() {
        let queued = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
        let (mut app, _) = app("clock-start-wheel");
        app.attach_midi_input(Box::new(Queued(queued.clone())));
        app.exec("playlist.addClip", json!({"pattern": 0, "track": 0, "start": 0}));
        app.exec("playlist.setClip", json!({"clip": 0, "len": 8 * app.session.project.bar_ticks()}));
        app.exec("transport.mode", json!({"mode": "song"}));
        app.exec("options.midiClockIn", json!({"on": true}));
        app.exec("options.recordAutomation", json!({"on": true}));
        app.exec("transport.record", json!({"on": true}));
        advance(&mut app, 0);
        let before = app.session.project.clone();
        // Start and the wheel arrive together, before any frame has seen the song playing.
        queued.borrow_mut().extend([vec![0xFA], vec![0xE0, 0x7F, 0x7F]]);
        app.midi_input();
        advance(&mut app, 12000);
        queued.borrow_mut().extend([vec![0x90, 60, 100], vec![0xE0, 0, 0x40]]);
        app.midi_input();
        advance(&mut app, 12000);
        queued.borrow_mut().extend([vec![0x80, 60, 0], vec![0xFC]]);
        app.midi_input();
        advance(&mut app, 0);
        assert!(!app.session.project.automation.is_empty() && !notes(&app).is_empty(), "the take wrote the wheel and the note");
        app.exec("edit.undo", json!({}));
        assert_eq!(app.session.project, before);
    }

    #[test]
    fn the_wheel_moved_with_the_key_that_ends_a_wait_is_cancelled_with_the_take() {
        let queued = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
        let (mut app, _) = app("wait-wheel-cancel");
        app.attach_midi_input(Box::new(Queued(queued.clone())));
        app.exec("playlist.addClip", json!({"pattern": 0, "track": 0, "start": 0}));
        app.exec("playlist.setClip", json!({"clip": 0, "len": 8 * app.session.project.bar_ticks()}));
        app.exec("transport.mode", json!({"mode": "song"}));
        app.exec("options.startOnInput", json!({"on": true}));
        app.exec("options.recordAutomation", json!({"on": true}));
        app.exec("transport.record", json!({"on": true}));
        let before = app.session.project.clone();
        app.exec("transport.play", json!({}));
        advance(&mut app, 1000);
        // The wheel and the key that starts the song arrive together.
        queued.borrow_mut().extend([vec![0xE0, 0x7F, 0x7F], vec![0x90, 60, 100]]);
        app.midi_input();
        advance(&mut app, 12000);
        queued.borrow_mut().extend([vec![0x80, 60, 0]]);
        app.midi_input();
        advance(&mut app, 0);
        assert!(!app.session.project.automation.is_empty() && !notes(&app).is_empty(), "the take wrote the wheel and the note");
        app.exec("transport.cancelRecording", json!({}));
        assert_eq!(app.session.project, before);
    }

    #[test]
    fn a_sample_struck_with_the_wheel_that_ends_a_wait_starts_bent_as_the_take_plays_it() {
        let queued = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
        let (mut app, dir) = app("wait-wheel-sample");
        app.attach_midi_input(Box::new(Queued(queued.clone())));
        std::fs::create_dir_all(&dir).unwrap();
        let wave = dir.join("sine.wav");
        crate::tests_journeys::write_wav(&wave, 96_000, |i| (i as f32 * std::f32::consts::TAU * 440.0 / 48_000.0).sin() * 0.5);
        app.exec("channel.add", json!({"kind": "sampler", "sample": wave.to_str().unwrap()}));
        app.exec("channel.settings", json!({"bend_range": 12}));
        app.exec("playlist.addClip", json!({"pattern": 0, "track": 0, "start": 0}));
        app.exec("playlist.setClip", json!({"clip": 0, "len": 8 * app.session.project.bar_ticks()}));
        app.exec("transport.mode", json!({"mode": "song"}));
        let hz = |app: &LoopcraftApp| {
            app.session.with_renderer(|r| {
                let mut out = vec![0.0; 2 * 8192];
                out.chunks_mut(512).for_each(|block| r.render(block));
                let left: Vec<f32> = out.iter().step_by(2).skip(2048).copied().collect();
                left.windows(2).filter(|w| w[0] < 0.0 && w[1] >= 0.0).count() as f32 * r.sample_rate() / left.len() as f32
            })
        };
        app.exec("transport.play", json!({}));
        advance(&mut app, 1000);
        queued.borrow_mut().push(vec![0x90, 60, 100]);
        app.midi_input();
        let base = hz(&app);
        app.exec("transport.stop", json!({}));
        queued.borrow_mut().push(vec![0x80, 60, 0]);
        app.midi_input();
        advance(&mut app, 0);
        app.exec("options.startOnInput", json!({"on": true}));
        app.exec("options.recordAutomation", json!({"on": true}));
        app.exec("transport.record", json!({"on": true}));
        app.exec("transport.play", json!({}));
        advance(&mut app, 1000);
        // The wheel all the way up and the key that starts the song, in one poll.
        queued.borrow_mut().extend([vec![0xE0, 0x7F, 0x7F], vec![0x90, 60, 100]]);
        app.midi_input();
        let bent = hz(&app);
        assert!(!app.session.project.automation.is_empty(), "the take wrote the wheel");
        assert!(base > 300.0 && (bent / base - 2.0).abs() < 0.1, "{base} {bent}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// How high a sine of 440 Hz struck at its own key sounds, in octaves over that, when the
    /// wheel goes all the way up (an octave) in `polls` with the key that ends a wait for input,
    /// recorded; and the app after. `locked`: with no track free for the wheel's curve.
    fn waited(name: &str, locked: bool, polls: &[&[[u8; 3]]]) -> (f32, LoopcraftApp) {
        let queued = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
        let (mut app, dir) = app(name);
        app.attach_midi_input(Box::new(Queued(queued.clone())));
        std::fs::create_dir_all(&dir).unwrap();
        let wave = dir.join("sine.wav");
        crate::tests_journeys::write_wav(&wave, 96_000, |i| (i as f32 * std::f32::consts::TAU * 440.0 / 48_000.0).sin() * 0.5);
        app.exec("channel.add", json!({"kind": "sampler", "sample": wave.to_str().unwrap()}));
        app.exec("channel.settings", json!({"bend_range": 12}));
        app.exec("playlist.addClip", json!({"pattern": 0, "track": 0, "start": 0}));
        app.exec("playlist.setClip", json!({"clip": 0, "len": 8 * app.session.project.bar_ticks()}));
        app.exec("transport.mode", json!({"mode": "song"}));
        for track in 0..if locked { app.session.project.tracks.len() } else { 0 } {
            app.exec("playlist.track", json!({"track": track, "locked": true}));
        }
        app.exec("options.startOnInput", json!({"on": true}));
        app.exec("options.recordAutomation", json!({"on": true}));
        app.exec("transport.record", json!({"on": true}));
        app.exec("transport.play", json!({}));
        for poll in polls {
            advance(&mut app, 1000);
            queued.borrow_mut().extend(poll.iter().map(|message| message.to_vec()));
            app.midi_input();
            // (As the frame does after its keys.)
            app.tell_unwritten();
        }
        let hz = app.session.with_renderer(|r| {
            let mut out = vec![0.0; 2 * 8192];
            out.chunks_mut(512).for_each(|block| r.render(block));
            let left: Vec<f32> = out.iter().step_by(2).skip(2048).copied().collect();
            left.windows(2).filter(|w| w[0] < 0.0 && w[1] >= 0.0).count() as f32 * r.sample_rate() / left.len() as f32
        });
        let _ = std::fs::remove_dir_all(&dir);
        ((hz / 440.0).log2(), app)
    }

    const WHEEL_UP: [u8; 3] = [0xE0, 0x7F, 0x7F];

    #[test]
    fn a_wheel_held_from_an_earlier_poll_through_the_wait_is_written_as_the_take_opens() {
        let (up, app) = waited("wait-wheel-held", false, &[&[WHEEL_UP], &[], &[[0x90, 60, 100]]]);
        let id = app.session.project.channels[app.session.channel].id;
        let target = loopcraft_project::Target::ChannelPitch { channel: id };
        let level = loopcraft_audio::automation_clip_at(&app.session.project, 2.0, &target).map(|(_, level)| level);
        assert!(level.is_some_and(|level| (level - 0.625).abs() < 0.001), "{level:?}");
        assert!((up - 1.0).abs() < 0.1, "{up} octaves up");
    }

    #[test]
    fn a_wheel_that_cannot_be_written_as_the_wait_ends_bends_the_key_once() {
        let (up, app) = waited("wait-wheel-locked", true, &[&[WHEEL_UP, [0x90, 60, 100]]]);
        assert!(app.session.project.automation.is_empty());
        assert!((up - 1.0).abs() < 0.1, "{up} octaves up");
    }

    #[test]
    fn a_wheel_not_written_as_the_wait_ends_says_so_though_another_key_follows() {
        let (_, app) = waited("wait-wheel-warning", true, &[&[WHEEL_UP, [0x90, 60, 100], [0x90, 64, 100]]]);
        assert!(app.status.contains("not recorded"), "status: {:?}", app.status);
    }

    #[test]
    fn a_wheel_not_written_is_told_once_when_a_key_on_screen_ends_the_wait() {
        let (_, mut app) = waited("wait-wheel-screen", true, &[&[WHEEL_UP], &[]]);
        app.status.clear();
        controllers::touch_strike(&mut app, 60, 0.8);
        app.tell_unwritten();
        assert!(app.status.contains("not recorded"), "status: {:?}", app.status);
        assert!(app.unwritten.is_none(), "nothing is left to tell at a later key");
    }

    /// The app in a window, its song armed to record automation with no track free for a wheel's
    /// curve, and the MIDI messages its next frame takes.
    fn unwritable(wait: bool) -> (rig::Rig, std::rc::Rc<std::cell::RefCell<Vec<Vec<u8>>>>) {
        let queued = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
        rig::scratch_data();
        let (mut session, input) = (Session::default(), Queued(queued.clone()));
        let mut run = |id: &str, params: Value| session.execute(id, &params).unwrap();
        run("playlist.addClip", json!({"pattern": 0, "track": 0, "start": 0}));
        run("playlist.setClip", json!({"clip": 0, "len": 8 * 384}));
        run("transport.mode", json!({"mode": "song"}));
        run("options.startOnInput", json!({"on": wait}));
        run("options.recordAutomation", json!({"on": true}));
        for track in 0..session.project.tracks.len() {
            session.execute("playlist.track", &json!({"track": track, "locked": true})).unwrap();
        }
        let mut rig = rig::Rig::hosted(session, 0.02, move |mut app| {
            app.attach_midi_input(Box::new(input));
            app
        });
        rig.run("transport.record", json!({"on": true}));
        rig.run("transport.play", json!({}));
        (rig, queued)
    }

    #[test]
    fn a_wheel_not_written_is_shown_though_a_key_follows_before_the_next_paint() {
        let (mut rig, queued) = unwritable(true);
        queued.borrow_mut().push(WHEEL_UP.to_vec());
        rig.frames(2);
        assert_eq!(rig.app().lead, LeadIn::Input);
        // The key on screen is struck in the body, after the desk bar painted; a MIDI key opens the next frame.
        controllers::touch_strike(rig.h.state_mut(), 60, 0.8);
        queued.borrow_mut().push(vec![0x90, 64, 100]);
        rig.frames(1);
        assert!(rig.rendered_hint().contains("not recorded"), "{:?}", rig.rendered_hint());
    }

    #[test]
    fn a_wheel_not_written_is_shown_though_a_key_is_typed_in_its_frame() {
        let (mut rig, queued) = unwritable(false);
        rig.run("options.typingKeyboard", json!({"on": true}));
        rig.h.state_mut().session.with_renderer(|r| r.render(&mut vec![0.0; 2 * 2000]));
        rig.frames(1);
        queued.borrow_mut().push(WHEEL_UP.to_vec());
        rig.h.key_down(egui::Key::Z);
        rig.frames(1);
        assert!(!rig.app().held.is_empty(), "the key plays");
        assert!(rig.rendered_hint().contains("not recorded"), "{:?}", rig.rendered_hint());
    }

    #[test]
    fn a_wheel_held_until_a_sound_ends_the_wait_is_written_as_the_take_opens() {
        let queued = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
        let (mut app, dir) = app("wait-wheel-sound");
        app.attach_midi_input(Box::new(Queued(queued.clone())));
        let level = std::rc::Rc::new(std::cell::Cell::new(0.0));
        app.attach_audio_recorder(Box::new(Input(true, level.clone(), None)));
        app.exec("channel.settings", json!({"bend_range": 12}));
        let target = loopcraft_project::Target::ChannelPitch { channel: app.session.project.channels[app.session.channel].id };
        for (id, params) in [
            ("playlist.addClip", json!({"pattern": 0, "track": 0, "start": 0})),
            ("playlist.setClip", json!({"clip": 0, "len": 8 * 384})),
            ("transport.mode", json!({"mode": "song"})),
            ("options.recordAudio", json!({"on": true})),
            ("options.startOnInput", json!({"on": true})),
            ("options.recordAutomation", json!({"on": true})),
            ("transport.record", json!({"on": true})),
            ("transport.play", json!({})),
        ] {
            app.exec(id, params);
        }
        advance(&mut app, 1000);
        app.record_audio();
        queued.borrow_mut().push(WHEEL_UP.to_vec());
        app.midi_input();
        advance(&mut app, 1000);
        app.record_audio();
        assert_eq!(app.lead, LeadIn::Input, "the wheel alone does not end the wait");
        level.set(0.5);
        app.record_audio();
        advance(&mut app, 24_000);
        app.record_audio();
        assert!(app.rolling() && app.take.is_some(), "the sound starts the song and is recorded");
        app.exec("transport.stop", json!({}));
        advance(&mut app, 0);
        app.record_audio();
        let written = loopcraft_audio::automation_clip_at(&app.session.project, 24.0, &target).map(|(_, level)| level);
        assert!(written.is_some_and(|level| (level - 0.625).abs() < 0.001), "{written:?}, status: {:?}", app.status);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_wheel_held_until_a_stop_marker_is_written_up_to_it() {
        let queued = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
        let (mut app, _) = app("wheel-stop-marker");
        app.attach_midi_input(Box::new(Queued(queued.clone())));
        app.exec("channel.settings", json!({"bend_range": 12}));
        let target = loopcraft_project::Target::ChannelPitch { channel: app.session.project.channels[0].id };
        app.exec("automation.add", json!({"target": target, "points": [[0, 0.5], [384, 0.5]]}));
        app.exec("playlist.addClip", json!({"automation": 0, "track": 1, "start": 0, "len": 384}));
        app.exec("playlist.addClip", json!({"pattern": 0, "track": 0, "start": 0}));
        app.exec("playlist.setClip", json!({"clip": 1, "len": 8 * 384}));
        app.exec("marker.add", json!({"tick": 960, "kind": "stop"}));
        app.exec("transport.mode", json!({"mode": "song"}));
        app.exec("options.recordAutomation", json!({"on": true}));
        app.exec("transport.record", json!({"on": true}));
        app.exec("transport.play", json!({}));
        advance(&mut app, 0);
        advance(&mut app, 12_000);
        queued.borrow_mut().push(WHEEL_UP.to_vec());
        app.midi_input();
        for _ in 0..1000 {
            advance(&mut app, 1000);
            if !app.transport.playing {
                break;
            }
        }
        assert!(!app.transport.playing, "the marker stopped the song");
        for at in [300.0, 500.0, 950.0] {
            let level = loopcraft_audio::automation_clip_at(&app.session.project, at, &target).map(|(_, level)| level);
            assert!(level.is_some_and(|level| (level - 0.625).abs() < 0.001), "at {at}: {level:?}");
        }
    }

    #[test]
    fn a_wheel_that_could_not_be_written_says_so_though_a_key_follows_in_the_poll() {
        let queued = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
        let (mut app, _) = app("wheel-warning-key");
        app.attach_midi_input(Box::new(Queued(queued.clone())));
        app.exec("playlist.addClip", json!({"pattern": 0, "track": 0, "start": 0}));
        app.exec("playlist.setClip", json!({"clip": 0, "len": 8 * app.session.project.bar_ticks()}));
        app.exec("transport.mode", json!({"mode": "song"}));
        app.exec("options.recordAutomation", json!({"on": true}));
        app.exec("transport.record", json!({"on": true}));
        app.exec("transport.play", json!({}));
        advance(&mut app, 0);
        advance(&mut app, 1000);
        // No track is free for the pitch curve's clip: the wheel cannot be written.
        for track in 0..app.session.project.tracks.len() {
            app.exec("playlist.track", json!({"track": track, "locked": true}));
        }
        queued.borrow_mut().extend([vec![0xE0, 0x7F, 0x7F], vec![0x90, 60, 100]]);
        app.midi_input();
        app.tell_unwritten();
        assert!(app.status.contains("not recorded"), "status: {:?}", app.status);
    }

    #[test]
    fn the_wheel_moved_in_the_frame_record_is_armed_and_the_song_starts_is_in_the_take() {
        let queued = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
        let (mut app, _) = app("arm-key-wheel");
        app.attach_midi_input(Box::new(Queued(queued.clone())));
        app.exec("playlist.addClip", json!({"pattern": 0, "track": 0, "start": 0}));
        app.exec("playlist.setClip", json!({"clip": 0, "len": 8 * app.session.project.bar_ticks()}));
        app.exec("transport.mode", json!({"mode": "song"}));
        app.exec("options.recordAutomation", json!({"on": true}));
        advance(&mut app, 0);
        let before = app.session.project.clone();
        // Record armed and Play (as their shortcuts run them) and the wheel, all before a frame has seen them.
        app.exec("transport.record", json!({"on": true}));
        app.exec("transport.play", json!({}));
        queued.borrow_mut().push(vec![0xE0, 0x7F, 0x7F]);
        app.midi_input();
        advance(&mut app, 12000);
        queued.borrow_mut().extend([vec![0x90, 60, 100], vec![0xE0, 0, 0x40]]);
        app.midi_input();
        advance(&mut app, 12000);
        queued.borrow_mut().push(vec![0x80, 60, 0]);
        app.midi_input();
        advance(&mut app, 0);
        assert!(!app.session.project.automation.is_empty() && !notes(&app).is_empty(), "the take wrote the wheel and the note");
        app.exec("edit.undo", json!({}));
        assert_eq!(app.session.project, before, "one undo takes the wheel back with the take");
    }

    #[test]
    fn the_wheel_moved_in_the_frame_record_is_armed_during_playback_is_in_the_take() {
        for cancel in [false, true] {
            let queued = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
            let (mut app, _) = app("arm-while-playing-wheel");
            app.attach_midi_input(Box::new(Queued(queued.clone())));
            app.exec("playlist.addClip", json!({"pattern": 0, "track": 0, "start": 0}));
            app.exec("playlist.setClip", json!({"clip": 0, "len": 8 * app.session.project.bar_ticks()}));
            app.exec("transport.mode", json!({"mode": "song"}));
            app.exec("options.recordAutomation", json!({"on": true}));
            // The song has been playing for a while, not recorded.
            app.exec("transport.play", json!({}));
            advance(&mut app, 12000);
            advance(&mut app, 12000);
            let before = app.session.project.clone();
            // Record (as its shortcut runs it) and the wheel in the same frame.
            app.exec("transport.record", json!({"on": true}));
            queued.borrow_mut().push(vec![0xE0, 0x7F, 0x7F]);
            app.midi_input();
            advance(&mut app, 12000);
            queued.borrow_mut().extend([vec![0x90, 60, 100], vec![0xE0, 0, 0x40]]);
            app.midi_input();
            advance(&mut app, 12000);
            queued.borrow_mut().push(vec![0x80, 60, 0]);
            app.midi_input();
            advance(&mut app, 0);
            assert!(!app.session.project.automation.is_empty() && !notes(&app).is_empty(), "the take wrote the wheel and the note");
            app.exec(if cancel { "transport.cancelRecording" } else { "edit.undo" }, json!({}));
            assert_eq!(app.session.project, before, "cancelled: {cancel}");
        }
    }

    #[test]
    fn the_wheel_moved_in_the_frame_the_play_shortcut_starts_the_song_is_in_the_take() {
        for cancel in [false, true] {
            let queued = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
            let (mut app, _) = app("play-key-wheel");
            app.attach_midi_input(Box::new(Queued(queued.clone())));
            app.exec("playlist.addClip", json!({"pattern": 0, "track": 0, "start": 0}));
            app.exec("playlist.setClip", json!({"clip": 0, "len": 8 * app.session.project.bar_ticks()}));
            app.exec("transport.mode", json!({"mode": "song"}));
            app.exec("options.recordAutomation", json!({"on": true}));
            app.exec("transport.record", json!({"on": true}));
            advance(&mut app, 0);
            let before = app.session.project.clone();
            // Play (as the shortcut runs it) and the wheel in the same frame, before a frame has seen the song playing.
            app.exec("transport.play", json!({}));
            queued.borrow_mut().push(vec![0xE0, 0x7F, 0x7F]);
            app.midi_input();
            advance(&mut app, 12000);
            queued.borrow_mut().extend([vec![0x90, 60, 100], vec![0xE0, 0, 0x40]]);
            app.midi_input();
            advance(&mut app, 12000);
            queued.borrow_mut().push(vec![0x80, 60, 0]);
            app.midi_input();
            advance(&mut app, 0);
            assert!(!app.session.project.automation.is_empty() && !notes(&app).is_empty(), "the take wrote the wheel and the note");
            app.exec(if cancel { "transport.cancelRecording" } else { "edit.undo" }, json!({}));
            assert_eq!(app.session.project, before, "cancelled: {cancel}");
        }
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
        app.attach_audio_recorder(Box::new(Input(false, Default::default(), None)));
        app.session.execute("transport.mode", &json!({"mode": "song"})).unwrap();
        app.session.record_audio = true;
        frame(&mut app, true);
        assert!(app.status.contains("no audio input device") && app.take.is_none());
        frame(&mut app, false);
        assert_eq!(app.session.project.channels.len(), channels);

        // Pattern mode has no playlist position to record at.
        app.attach_audio_recorder(Box::new(Input(true, Default::default(), None)));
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

    /// What a full disk left of a take is kept as a file when the playlist cannot take it (here,
    /// it is all over before the punch region), and the message says why and where. Run in a child
    /// process that may write no more than 512 bytes to a file, which stands in for the full disk.
    #[cfg(unix)]
    #[test]
    fn what_a_full_disk_left_of_a_take_the_playlist_refuses_is_kept_as_a_file() {
        let exe = std::env::current_exe().unwrap();
        let script = r#"trap '' XFSZ; ulimit -f 1; exec "$0" --exact tests::take_refused_on_a_full_disk --ignored --nocapture"#;
        let out = std::process::Command::new("sh").arg("-c").arg(script).arg(&exe).output().unwrap();
        let text = String::from_utf8_lossy(&out.stdout).into_owned() + &String::from_utf8_lossy(&out.stderr);
        assert!(out.status.success() && text.contains("1 passed"), "{text}");
    }

    #[test]
    #[ignore = "run under a file size limit by what_a_full_disk_left_of_a_take_the_playlist_refuses_is_kept_as_a_file"]
    fn take_refused_on_a_full_disk() {
        let (mut app, dir) = app("take-refused");
        app.attach_audio_recorder(Box::new(Input(true, Default::default(), None)));
        (app.session.song_mode, app.session.record_audio) = (true, true);
        app.session.execute("options.punch", &json!({"on": true})).unwrap();
        app.session.execute("playlist.selectTime", &json!({"start": 96, "end": 192})).unwrap();
        let clips = app.session.project.clips.len();
        frame(&mut app, true);
        frame(&mut app, true);
        // The take's 480 frames still wait in memory: the disk fills as they are written at Stop.
        frame(&mut app, false);
        let status = app.status.clone();
        let wav = status.rsplit_once("kept as it was recorded, in ").map(|(_, path)| std::fs::read(path).unwrap());
        std::fs::remove_dir_all(&dir).unwrap();
        assert!(status.contains("File too large") && status.contains("What was recorded before that is kept"), "{status}");
        assert_eq!(app.session.project.clips.len(), clips, "nothing is placed");
        let kept = loopcraft_audiofile::decode(wav.unwrap_or_else(|| panic!("no file is kept: {status}")), Some("wav")).unwrap();
        let frames = kept.frames();
        assert!(frames > 0 && frames < 480, "{frames} frames");
        assert_eq!(kept.channels[0], (0..frames).map(|i| i as f32 / 480.0).collect::<Vec<_>>(), "the file holds what reached the disk");
    }

    /// A take a full disk cut short that the playlist takes says where it is kept: the file the
    /// playlist plays, not the one it was captured into. Run under the same file size limit.
    #[cfg(unix)]
    #[test]
    fn a_take_a_full_disk_cut_short_names_the_file_it_is_kept_in() {
        let exe = std::env::current_exe().unwrap();
        let script = r#"trap '' XFSZ; ulimit -f 1; exec "$0" --exact tests::take_placed_on_a_full_disk --ignored --nocapture"#;
        let out = std::process::Command::new("sh").arg("-c").arg(script).arg(&exe).output().unwrap();
        let text = String::from_utf8_lossy(&out.stdout).into_owned() + &String::from_utf8_lossy(&out.stderr);
        assert!(out.status.success() && text.contains("1 passed"), "{text}");
    }

    #[test]
    #[ignore = "run under a file size limit by a_take_a_full_disk_cut_short_names_the_file_it_is_kept_in"]
    fn take_placed_on_a_full_disk() {
        let (mut app, dir) = app("take-placed");
        app.attach_audio_recorder(Box::new(Input(true, Default::default(), None)));
        (app.session.song_mode, app.session.record_audio) = (true, true);
        let clips = app.session.project.clips.len();
        frame(&mut app, true);
        frame(&mut app, true);
        frame(&mut app, false);
        let status = app.status.clone();
        let named = status.rsplit_once(", in ").map(|(_, path)| path.to_string());
        let sample = app.session.project.channels.last().map(|ch| ch.plugin.sample.clone());
        let exists = named.as_ref().is_some_and(|path| std::path::Path::new(path).exists());
        std::fs::remove_dir_all(&dir).unwrap();
        assert!(status.contains("File too large") && status.contains("What was recorded before that is kept"), "{status}");
        assert_eq!(app.session.project.clips.len(), clips + 1, "the take is placed: {status}");
        assert!(exists && named == sample, "the status names the file the playlist plays: {status}, {sample:?}");
    }

    #[test]
    fn closing_the_window_during_a_take_keeps_the_take_and_asks_about_it() {
        let dir = rig::sandbox("take-closed");
        let mut app = LoopcraftApp::new(Session::default());
        app.session.path = Some(dir.join("song.loopproj").to_string_lossy().into_owned());
        app.attach_audio_recorder(Box::new(Input(true, Default::default(), None)));
        (app.session.song_mode, app.session.record_audio) = (true, true);
        frame(&mut app, true);
        assert!(app.take.is_some() && !app.session.dirty, "capturing, and nothing else to save: {}", app.status);

        let held = matches!(dialogs::close_requested(&mut app), craft::ui::shell::embed::CloseDecision::Hold);
        assert!(held && app.dialogs.shows_modal(), "the window waits for an answer");
        assert!(app.take.is_none() && app.session.project.clips.len() == 1 && app.session.dirty);
        assert_eq!(app.session.project.channels.last().unwrap().name, "Take 1");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// The audio device plays on, and the app sees it.
    fn play_on(rig: &mut rig::Rig) {
        rig.h.state_mut().session.with_renderer(|r| r.render(&mut vec![0.0; 12000]));
        rig.frames(1);
    }

    /// File ▸ Exit, up to the question it asks.
    fn ask(rig: &mut rig::Rig) {
        rig.h.state_mut().invoke("file.exit");
        rig.frames(3);
    }

    /// Turns the knob in the editor of the project's plugin.
    fn turn_knob(rig: &mut rig::Rig, to: u8) {
        rig::turn_knob(&rig.app().session.project.hosted().next().unwrap().path, to);
    }

    /// A project saved in `dir`, with a clip and an installed plugin whose own editor is shown.
    fn with_plugin_editor(dir: &std::path::Path) -> rig::Rig {
        use loopcraft_project::{Hosted, Plugin, Project};
        std::fs::create_dir_all(dir).unwrap();
        // Else what `edit_unwritable_sample` left.
        let _ = std::fs::remove_file(dir.join("recordings"));
        rig::load_plugins();
        let path = dir.to_string_lossy().into_owned();
        rig::turn_knob(&path, 1);
        let mut project = Project::default();
        project.channels[0].plugin = Plugin::of_hosted(Hosted { id: rig::KEPT.into(), path, name: "Kept".into(), ..Hosted::default() }, true);
        let sampler = Plugin { sample: "pad.wav".into(), ..Plugin::new(loopcraft_project::PluginKind::Sampler) };
        project.channels.push(loopcraft_project::Channel { plugin: sampler, ..Default::default() });
        let mut session = Session::new(project);
        session.add_sample("pad.wav", loopcraft_dsp::AudioBuffer { sample_rate: 8000, channels: vec![vec![0.5; 800]] });
        let mut rig = rig::Rig::hosted(session, 1.0 / 60.0, |mut app| {
            app.attach_audio_recorder(Box::new(Input(true, Default::default(), None)));
            app.attach_plugin_host(Box::new(Idles(Default::default())));
            app.with_recovery()
        });
        let uid = rig.app().session.project.hosted().next().unwrap().uid;
        let loaded = (0..3000).any(|_| {
            std::thread::sleep(std::time::Duration::from_millis(10));
            rig.h.state_mut().session.with_renderer(|r| r.hosts().get(uid).is_some())
        });
        assert!(loaded, "the plugin loads");
        let id = rig.app().session.project.channels[0].id;
        rig.h.state_mut().open_plugin(PluginTarget::Channel(id));
        rig.frames(3);
        rig.click("plugin.Channel(0).editor");
        rig.run("playlist.addClip", json!({"start": 0}));
        rig.run("file.save", json!({"path": dir.join("song.loopproj").to_string_lossy()}));
        assert!(!rig.app().session.dirty, "{}", rig.app().status);
        rig
    }

    /// A kind of unsaved work: its name, how it is done, and whether a project has it.
    type Work = (&'static str, fn(&mut rig::Rig), fn(&loopcraft_project::Project) -> bool);

    /// Every kind there is, on the project of [`with_plugin_editor`]. A new one belongs here.
    const WORK: [Work; 7] = [
        ("an edit", |rig| _ = rig.run("transport.tempo", json!({"bpm": 135})), |project| project.tempo == 135.0),
        ("a plugin's own editor", |rig| turn_knob(rig, 2), |project| project.hosted().any(|plugin| plugin.state_bytes() == [2])),
        ("an audio take", begin_take, |project| project.clips.iter().any(|clip| matches!(clip.source, loopcraft_project::ClipSource::Audio { .. }))),
        ("a note still held", hold_note, |project| project.patterns[0].notes.values().flatten().any(|note| note.key == 60)),
        ("a performance", perform, |project| project.clips.len() == 2),
        (SAMPLE_EDIT, edit_sample, has_sample_edit),
        (UNWRITABLE, edit_unwritable_sample, has_sample_edit),
    ];

    const SAMPLE_EDIT: &str = "an edit of a sample, not applied";
    const UNWRITABLE: &str = "an edit of a sample, not applied, that its folder does not take";

    /// Whether the edited sample is in the project, and its file is there.
    fn has_sample_edit(project: &loopcraft_project::Project) -> bool {
        let sample = &project.channels.last().unwrap().plugin.sample;
        sample.contains("pad edit ") && std::path::Path::new(sample).is_file()
    }

    /// Whether the project has it only once it ends, so that a save alone does not keep it.
    fn is_under_way(kind: &str) -> bool {
        !["an edit", "a plugin's own editor", SAMPLE_EDIT, UNWRITABLE].contains(&kind)
    }

    /// Every kind of unsaved work, in every order with the question about it. Work that came after
    /// Don't Save, or that no one was asked about, is there at the next start.
    #[test]
    fn every_kind_of_work_is_kept_unless_it_was_saved_or_let_go() {
        let dir = rig::sandbox("every-kind");
        let other_work = |rig: &mut rig::Rig| _ = rig.run("transport.tempo", json!({"bpm": 133}));
        for (kind, change, has) in WORK {
            type Order<'a> = (&'a str, &'a dyn Fn(&mut rig::Rig), bool);
            let orders: [Order; 7] = [
                ("the only change, never asked", &|rig| change(rig), true),
                (
                    "with other work, never asked",
                    &|rig| {
                        other_work(rig);
                        assert!(rig.h.state_mut().session.autosave().unwrap());
                        change(rig);
                    },
                    true,
                ),
                (
                    "asked, and cancelled",
                    &|rig| {
                        other_work(rig);
                        change(rig);
                        ask(rig);
                        rig.key("Escape");
                    },
                    true,
                ),
                (
                    "let go",
                    &|rig| {
                        other_work(rig);
                        change(rig);
                        ask(rig);
                        rig.click("confirm.dontSave");
                    },
                    false,
                ),
                (
                    "the only change, let go",
                    &|rig| {
                        change(rig);
                        ask(rig);
                        rig.click("confirm.dontSave");
                    },
                    false,
                ),
                (
                    "after the rest was let go",
                    &|rig| {
                        other_work(rig);
                        ask(rig);
                        rig.click("confirm.dontSave");
                        change(rig);
                    },
                    true,
                ),
                (
                    "saved when asked",
                    &|rig| {
                        other_work(rig);
                        change(rig);
                        ask(rig);
                        rig.click("confirm.save");
                    },
                    false,
                ),
            ];
            for (order, steps, kept) in orders {
                let mut rig = with_plugin_editor(&dir);
                steps(&mut rig);
                eframe::App::on_exit(rig.h.state_mut());
                let left = loopcraft_engine::autosave::recovery();
                // A save does not hold what could not be applied.
                let kept = kept || (kind == UNWRITABLE && order == "saved when asked");
                assert_eq!(left.is_some(), kept, "{kind}, {order}");
                assert!(left.is_none_or(|project| has(&project)), "{kind}, {order}: it lacks the change");
                rig.run("file.discardRecovery", json!({}));
            }
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// Records a key that is not let go.
    fn hold_note(rig: &mut rig::Rig) {
        rig.run("transport.record", json!({"on": true}));
        rig.run("transport.play", json!({}));
        play_on(rig);
        rig.h.state_mut().play(60, true, None);
        play_on(rig);
        let written = rig.app().session.project.patterns[0].notes.values().any(|notes| !notes.is_empty());
        assert!(!written && rig.app().notes_to_finish(), "it is written when it ends");
    }

    /// Reverses a sample in the audio editor, and leaves that there.
    fn edit_sample(rig: &mut rig::Rig) {
        let channel = rig.app().session.project.channels.len() - 1;
        rig.run("audio.edit", json!({"channel": channel}));
        rig.run("audio.op", json!({"op": "reverse"}));
        assert!(rig.app().session.editor_pending());
    }

    fn draw_envelope(rig: &mut rig::Rig, channel: usize) {
        rig.run("audio.edit", json!({"channel": channel}));
        rig.run("audio.envelope", json!({"points": [[0, -6.0]]}));
        assert!(rig.app().session.editor_pending());
    }

    /// Draws a gain envelope over it, where the folder for its file can't be made.
    fn edit_unwritable_sample(rig: &mut rig::Rig) {
        let project = std::path::PathBuf::from(rig.app().session.path.as_ref().unwrap());
        let folder = project.with_file_name("recordings");
        let _ = std::fs::remove_dir_all(&folder);
        std::fs::write(folder, "no folder").unwrap();
        let channel = rig.app().session.project.channels.len() - 1;
        draw_envelope(rig, channel);
    }

    /// Performs the project's clip, and records that.
    fn perform(rig: &mut rig::Rig) {
        rig.run("transport.mode", json!({"mode": "song"}));
        rig.run("perform.toggle", json!({"on": true}));
        rig.run("perform.record", json!({"on": true}));
        rig.run("perform.launch", json!({"clip": 0}));
        rig.run("transport.play", json!({}));
        play_on(rig);
        assert!(rig.app().session.perform.take.is_some() && rig.app().session.project.clips.len() == 1);
    }

    /// Begins an audio take, and lets it run.
    fn begin_take(rig: &mut rig::Rig) {
        let app = rig.h.state_mut();
        (app.session.song_mode, app.session.record_audio) = (true, true);
        rig.run("transport.record", json!({"on": true}));
        rig.run("transport.play", json!({}));
        play_on(rig);
        assert!(rig.app().take.is_some(), "capturing: {}", rig.app().status);
    }

    /// Whatever was asked before the chooser came up.
    #[test]
    fn work_done_while_a_file_is_chosen_is_asked_about() {
        use craft::host::{Files, Picked, ScriptedFiles};
        let dir = rig::sandbox("work-while-choosing");
        std::fs::create_dir_all(&dir).unwrap();
        let path = |name: &str| dir.join(name).to_string_lossy().into_owned();
        let mut other = Session::new(loopcraft_project::Project { tempo: 77.0, ..Default::default() });
        other.execute("file.save", &json!({"path": path("other.loopproj")})).unwrap();
        other.execute("file.exportZip", &json!({"path": path("other.zip")})).unwrap();
        let timed_copy: fn(&mut rig::Rig) = |rig| {
            turn_knob(rig, 2);
            rig.h.state_mut().session.autosave().unwrap();
        };
        let changes: Vec<_> = [("nothing", None), ("a plugin's own editor, and the timed copy", Some(timed_copy))]
            .into_iter()
            .chain(WORK.map(|(kind, work, _)| (kind, Some(work))))
            .collect();
        for (command, file) in [("file.open", "other.loopproj"), ("file.openZip", "other.zip")] {
            // Both go the same way: one kind of work will do for the second.
            let changes = if command == "file.open" { &changes[..] } else { &changes[..3] };
            for asked in [None, Some("confirm.save"), Some("confirm.dontSave")] {
                for &(what, change) in changes {
                    let case = format!("{command}, asked before: {asked:?}, then {what}");
                    let mut rig = with_plugin_editor(&dir);
                    let files = Arc::new(ScriptedFiles::held());
                    rig.h.state_mut().attach_files(files.clone());
                    if asked.is_some() {
                        rig.run("transport.tempo", json!({"bpm": 133}));
                    }
                    rig.h.state_mut().invoke(command);
                    rig.frames(3);
                    if let Some(answer) = asked {
                        rig.click(answer);
                        rig.frames(3);
                    }
                    assert!(files.pending_pick().is_some(), "{case}: the chooser is up");
                    if let Some(change) = change {
                        change(&mut rig);
                    }
                    files.answer_next(Picked::Paths(vec![dir.join(file)])).unwrap();
                    rig.frames(3);
                    assert_eq!(rig.has("confirm.save"), change.is_some(), "{case}");
                    if change.is_some() {
                        rig.click("confirm.dontSave");
                        rig.frames(3);
                    }
                    assert_eq!((rig.app().session.project.tempo, files.requests().len()), (77.0, 1), "{case}: {}", rig.app().status);
                }
            }
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// Else it could not be left without saving.
    #[test]
    fn a_plugin_whose_settings_never_read_the_same_is_asked_about_only_once_more() {
        let dir = rig::sandbox("restless");
        for command in ["file.exit", "file.new"] {
            let mut rig = with_plugin_editor(&dir);
            turn_knob(&mut rig, rig::RESTLESS);
            rig.h.state_mut().invoke(command);
            for asked in [true, true, false] {
                rig.frames(3);
                assert_eq!(rig.has("confirm.dontSave"), asked, "{command}");
                if asked {
                    rig.click("confirm.dontSave");
                }
            }
            eframe::App::on_exit(rig.h.state_mut());
            assert!(loopcraft_engine::autosave::recovery().is_none(), "{command}: it was let go");
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// The files in `dir` and its folders.
    fn files_in(dir: &std::path::Path) -> Vec<std::path::PathBuf> {
        let paths = std::fs::read_dir(dir).unwrap().map(|file| file.unwrap().path());
        let mut files: Vec<_> = paths.flat_map(|path| if path.is_dir() { files_in(&path) } else { vec![path] }).collect();
        files.sort();
        files
    }

    /// Whoever asks to leave, an agent without a write grant for the project's folder too, writes no
    /// edit by it.
    #[test]
    fn edits_of_a_sample_are_written_only_once_save_is_chosen() {
        type Leave = fn(&mut rig::Rig);
        let ways: [(&str, Leave); 3] = [
            ("Exit over the control channel", |rig| _ = rig.send("engine.execute", json!({"command": "file.exit", "params": {}}))),
            ("New", |rig| rig.h.state_mut().invoke("file.new")),
            ("the window's close button", |rig| assert!(dialogs::close_requested(rig.h.state_mut()) == craft::ui::shell::embed::CloseDecision::Hold)),
        ];
        let edits: [(&str, Leave); 2] = [("edits", edit_sample), ("a gain envelope", |rig| draw_envelope(rig, rig.app().session.project.channels.len() - 1))];
        for (way, leave) in ways {
            for (kind, edit) in edits {
                for (answer, written) in [("confirm.cancel", 0), ("confirm.dontSave", 0), ("confirm.save", 1)] {
                    let case = format!("{way}, {kind}, {answer}");
                    let dir = rig::sandbox("only-save-writes");
                    let mut rig = with_plugin_editor(&dir);
                    edit(&mut rig);
                    let (before, project) = (files_in(&dir), rig.app().session.project.clone());
                    leave(&mut rig);
                    rig.frames(3);
                    assert!(rig.has(answer) && files_in(&dir) == before, "{case}: nothing is written while it is asked");
                    assert!(rig.app().session.editor_pending() && rig.app().session.project == project, "{case}: nor applied");
                    rig.click(answer);
                    rig.frames(3);
                    let edits = files_in(&dir).into_iter().filter(|file| file.extension().is_some_and(|ext| ext == "wav")).count();
                    assert_eq!(edits, written, "{case}");
                    if answer == "confirm.cancel" {
                        assert!(rig.app().session.editor_pending() && !rig.app().session.dirty, "{case}: the edits stay in the editor");
                        // Taken back, they are no work: nothing is asked again.
                        rig.run("audio.revert", json!({}));
                        assert!(dialogs::close_requested(rig.h.state_mut()) == craft::ui::shell::embed::CloseDecision::Close, "{case}");
                    }
                    std::fs::remove_dir_all(&dir).unwrap();
                }
            }
        }
    }

    /// Edits that can't be written are asked about, and stay in the editor when that is cancelled.
    #[test]
    fn an_edit_of_a_sample_that_cannot_be_applied_is_asked_about() {
        let dir = rig::sandbox("unapplied");
        let mut rig = with_plugin_editor(&dir);
        edit_unwritable_sample(&mut rig);
        for answer in ["confirm.cancel", "confirm.dontSave"] {
            assert!(rig.app().session.editor_pending());
            rig.h.state_mut().invoke("file.new");
            rig.frames(3);
            rig.click(answer);
            rig.frames(3);
        }
        assert!(!rig.has("confirm.save") && !rig.app().session.editor_pending() && rig.app().session.path.is_none());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// With the envelope that was let go drawn alike on another sample meanwhile.
    #[test]
    fn an_envelope_moved_to_another_sample_in_the_chooser_is_asked_about() {
        use craft::host::{Files, Picked, ScriptedFiles};
        let dir = rig::sandbox("moved-envelope");
        let mut rig = with_plugin_editor(&dir);
        let other = dir.join("other.loopproj");
        Session::default().execute("file.save", &json!({"path": other.to_string_lossy()})).unwrap();
        let files = Arc::new(ScriptedFiles::held());
        rig.h.state_mut().attach_files(files.clone());
        let channel = rig.app().session.project.channels.len() - 1;
        rig.run("channel.clone", json!({"channel": channel}));
        edit_unwritable_sample(&mut rig);
        rig.h.state_mut().invoke("file.open");
        rig.frames(3);
        rig.click("confirm.dontSave");
        rig.frames(3);
        rig.run("audio.revert", json!({}));
        draw_envelope(&mut rig, channel);
        files.answer_next(Picked::Paths(vec![other])).unwrap();
        rig.frames(3);
        assert!(rig.has("confirm.save"), "{}", rig.app().status);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// The question comes up, before and after an answer, so that where the take is can be read.
    #[test]
    fn a_take_that_cannot_be_written_as_its_own_file_is_asked_about() {
        let dir = rig::sandbox("unwritten-take");
        for asked_before in [false, true] {
            let mut rig = with_plugin_editor(&dir);
            if asked_before {
                rig.run("transport.tempo", json!({"bpm": 133}));
                rig.h.state_mut().invoke("file.new");
                rig.frames(3);
            }
            begin_take(&mut rig);
            // The folder of the take's own file would have to be made inside the unfinished one.
            let unfinished = dir.join("recordings").join("Unfinished take 1.wav");
            assert!(unfinished.is_file());
            rig.h.state_mut().session.path = Some(unfinished.join("song.loopproj").to_string_lossy().into_owned());
            if asked_before {
                rig.click("confirm.dontSave");
            } else {
                rig.h.state_mut().invoke("file.new");
            }
            rig.frames(3);
            assert!(rig.has("confirm.save") && rig.app().status.contains("Unfinished take 1.wav"), "{asked_before}: {}", rig.app().status);
            rig.click("confirm.dontSave");
            rig.frames(3);
            assert!(!rig.has("confirm.save") && rig.app().session.path.is_none() && unfinished.is_file());
            std::fs::remove_dir_all(dir.join("recordings")).unwrap();
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// And where it is stays to be read, though the note still held is written after it.
    #[test]
    fn a_take_that_no_track_takes_is_asked_about() {
        let dir = rig::sandbox("locked-take");
        let mut rig = with_plugin_editor(&dir);
        for track in 0..rig.app().session.project.tracks.len() {
            rig.run("playlist.track", json!({"track": track, "locked": true}));
        }
        rig.run("file.save", json!({}));
        begin_take(&mut rig);
        rig.h.state_mut().play(60, true, None);
        play_on(&mut rig);
        assert!(rig.app().notes_to_finish());
        rig.h.state_mut().invoke("file.new");
        rig.frames(3);
        let status = &rig.app().status;
        assert!(rig.has("confirm.save") && status.contains("locked") && status.contains("Unfinished take 1.wav"), "{status}");
        assert!(!dir.join("recordings").join("Take 1.wav").exists());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// In a process of its own, whose terminal is read: the hint bar is gone with the window.
    #[test]
    fn an_exit_says_where_a_take_that_no_track_takes_is() {
        const CHILD: &str = "LOOPCRAFT_TEST_LOCKED_TAKE";
        if std::env::var_os(CHILD).is_some() {
            let dir = rig::sandbox("locked-take-exit");
            let mut rig = with_plugin_editor(&dir);
            for track in 0..rig.app().session.project.tracks.len() {
                rig.run("playlist.track", json!({"track": track, "locked": true}));
            }
            begin_take(&mut rig);
            eframe::App::on_exit(rig.h.state_mut());
            rig.run("file.discardRecovery", json!({}));
            std::fs::remove_dir_all(&dir).unwrap();
            return;
        }
        let child = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "--nocapture", "tests::an_exit_says_where_a_take_that_no_track_takes_is"])
            .env(CHILD, "1")
            .output()
            .unwrap();
        let said = String::from_utf8_lossy(&child.stderr);
        assert!(child.status.success() && said.contains("locked") && said.contains("Unfinished take 1.wav"), "{said}");
    }

    /// Its envelope can't be applied, whatever folder there is: a save would bring the question back
    /// each time.
    #[test]
    fn an_envelope_over_a_sample_that_was_taken_back_is_no_work() {
        let dir = rig::sandbox("no-sample");
        let mut rig = with_plugin_editor(&dir);
        let channel = rig.app().session.project.channels.len() - 1;
        rig.run("audio.edit", json!({"channel": channel}));
        rig.run("audio.envelope", json!({"points": [[0, -6.0]]}));
        assert!(rig.app().session.editor_pending());
        std::sync::Arc::make_mut(&mut rig.h.state_mut().session.project).channels[channel].plugin.sample.clear();
        rig.h.state_mut().invoke("file.new");
        rig.frames(3);
        assert!(!rig.has("confirm.save") && rig.app().session.path.is_none(), "{}", rig.app().status);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// What was asked about plugins before a save says nothing about what they change after it.
    #[test]
    fn a_plugin_turned_in_the_chooser_after_a_save_is_asked_about() {
        use craft::host::{Files, Picked, ScriptedFiles};
        let dir = rig::sandbox("turned-twice");
        let mut rig = with_plugin_editor(&dir);
        let other = dir.join("other.loopproj");
        Session::default().execute("file.save", &json!({"path": other.to_string_lossy()})).unwrap();
        let files = Arc::new(ScriptedFiles::held());
        rig.h.state_mut().attach_files(files.clone());
        rig.run("transport.tempo", json!({"bpm": 133}));
        rig.h.state_mut().invoke("file.open");
        rig.frames(3);
        turn_knob(&mut rig, 2);
        for answer in ["confirm.dontSave", "confirm.save"] {
            rig.click(answer);
            rig.frames(3);
        }
        turn_knob(&mut rig, 3);
        files.answer_next(Picked::Paths(vec![other])).unwrap();
        rig.frames(3);
        assert!(rig.has("confirm.save"));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// In a process of its own, whose terminal is gone: it has a warning to print, and work to keep.
    #[test]
    fn an_exit_keeps_the_work_though_the_terminal_takes_no_message() {
        const CHILD: &str = "LOOPCRAFT_TEST_NO_TERMINAL";
        if std::env::var_os(CHILD).is_some() {
            let dir = rig::sandbox("no-terminal");
            let mut rig = with_plugin_editor(&dir);
            rig.run("transport.tempo", json!({"bpm": 133}));
            turn_knob(&mut rig, rig::STUCK);
            eframe::App::on_exit(rig.h.state_mut());
            let kept = loopcraft_engine::autosave::recovery().map(|project| project.tempo);
            rig.run("file.discardRecovery", json!({}));
            std::fs::remove_dir_all(&dir).unwrap();
            assert_eq!(kept, Some(133.0));
            return;
        }
        let mut child = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "--nocapture", "tests::an_exit_keeps_the_work_though_the_terminal_takes_no_message"])
            .env(CHILD, "1")
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        drop(child.stderr.take());
        assert!(child.wait().unwrap().success());
    }

    /// What its editor changed can't be read, so no one can tell that nothing is lost.
    #[test]
    fn a_plugin_that_fails_to_give_its_settings_is_asked_about_once() {
        let dir = rig::sandbox("unkept-settings");
        let failing = || {
            let mut rig = with_plugin_editor(&dir);
            turn_knob(&mut rig, rig::STUCK);
            rig
        };
        let closes = |rig: &mut rig::Rig| dialogs::close_requested(rig.h.state_mut()) == craft::ui::shell::embed::CloseDecision::Close;
        for discards in ["file.exit", "file.new"] {
            let mut rig = failing();
            rig.h.state_mut().invoke(discards);
            rig.frames(3);
            rig.click("confirm.save");
            rig.frames(3);
            let app = rig.app();
            assert!(app.status.contains("Kept: it failed to give its current settings"), "{discards}: {}", app.status);
            assert!(!app.session.dirty && app.session.path.is_some(), "{discards}: the project stays open to read that");
            assert!(closes(&mut rig), "{discards}: it was said");
            // In its editor again, more can be changed.
            rig.click("plugin.Channel(0).editor");
            assert!(!closes(&mut rig), "{discards}");
        }
        for (answer, kept) in [(Some("confirm.dontSave"), false), (Some("confirm.cancel"), true), (None, true)] {
            let mut rig = failing();
            if let Some(answer) = answer {
                ask(&mut rig);
                rig.click(answer);
            }
            eframe::App::on_exit(rig.h.state_mut());
            let left = loopcraft_engine::autosave::recovery();
            assert_eq!(left.is_some(), kept, "{answer:?}");
            assert!(left.is_none_or(|project| project.hosted().any(|plugin| plugin.state_bytes() == [1])), "{answer:?}: the last settings it gave");
            rig.run("file.discardRecovery", json!({}));
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn what_goes_on_by_itself_after_the_answer_brings_no_work_back() {
        let dir = rig::sandbox("goes-on");
        for answer in ["confirm.save", "confirm.dontSave"] {
            for blend in [true, false] {
                let mut rig = with_plugin_editor(&dir);
                rig.run("options.blendNotes", json!({"on": blend}));
                rig.run("note.add", json!({"start": 0, "key": 70, "len": STEP}));
                // The end of the take replaces the note when Blend is off.
                rig.run("transport.record", json!({"on": true}));
                rig.run("transport.play", json!({}));
                play_on(&mut rig);
                play_on(&mut rig);
                ask(&mut rig);
                // Automation turns the knob until the window is gone.
                turn_knob(&mut rig, 2);
                rig.click(answer);
                rig.frames(2);
                turn_knob(&mut rig, 3);
                if answer == "confirm.dontSave" {
                    // It could have been the user: asked about once more, and then no longer.
                    rig.click(answer);
                    rig.frames(2);
                    assert!(!rig.has(answer));
                    turn_knob(&mut rig, 4);
                }
                eframe::App::on_exit(rig.h.state_mut());
                assert!(loopcraft_engine::autosave::recovery().is_none(), "{answer}, blend: {blend}");
            }
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// Every kind of unsaved work alone, in every way to leave the project.
    #[test]
    fn every_kind_of_work_is_asked_about_before_the_project_goes() {
        type Way = (&'static str, fn(&mut rig::Rig));
        let dir = rig::sandbox("every-way");
        let ways: [Way; 6] = [
            ("the window's close button", |rig| assert!(dialogs::close_requested(rig.h.state_mut()) == craft::ui::shell::embed::CloseDecision::Hold)),
            ("Exit", |rig| rig.h.state_mut().invoke("file.exit")),
            ("New", |rig| rig.h.state_mut().invoke("file.new")),
            ("Revert", |rig| rig.h.state_mut().invoke("file.revert")),
            ("a template", |rig| rig.h.state_mut().invoke("file.newFromTemplate.fourTrackBeat")),
            ("a file given at once", |rig| {
                let path = rig.app().session.path.clone().unwrap();
                rig.h.state_mut().invoke_with("file.open", json!({"path": path}));
            }),
        ];
        for (way, leave) in ways {
            for (kind, change, _) in WORK {
                let mut rig = with_plugin_editor(&dir);
                change(&mut rig);
                leave(&mut rig);
                rig.frames(3);
                assert!(rig.has("confirm.save"), "{way}, {kind}: {}", rig.app().status);
            }
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// Save keeps what was changed meanwhile, but not what is still under way.
    #[test]
    fn work_done_while_the_question_is_up_is_asked_about_unless_it_was_saved() {
        let dir = rig::sandbox("work-in-question");
        for command in ["file.exit", "file.new"] {
            for (kind, change, _) in WORK {
                for answer in ["confirm.save", "confirm.dontSave"] {
                    let (case, asked) = (format!("{command}, {kind}, {answer}"), answer == "confirm.dontSave" || is_under_way(kind));
                    let mut rig = with_plugin_editor(&dir);
                    rig.run("transport.tempo", json!({"bpm": 133}));
                    rig.h.state_mut().invoke(command);
                    rig.frames(3);
                    change(&mut rig);
                    rig.click(answer);
                    rig.frames(3);
                    assert_eq!(rig.has("confirm.save"), asked, "{case}: {}", rig.app().status);
                    assert!(!asked || rig.app().session.dirty && rig.app().take.is_none(), "{case}: nothing is lost");
                    // A save that fails leaves the project open, and says why.
                    if kind == UNWRITABLE && !asked {
                        assert!(rig.app().session.editor_pending() && rig.app().session.dirty && rig.app().status.contains("recordings"), "{case}");
                    }
                }
            }
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_dropped_soundfont_gets_its_player_and_a_dropped_project_asks_about_unsaved_work() {
        let dir = rig::sandbox("drops");
        // `file.save` writes into a folder that is there; the sandbox is only a name.
        let _ = std::fs::create_dir_all(&dir);
        let song = dir.join("another song.loopproj").to_string_lossy().into_owned();
        let mut rig = rig::Rig::with(Session::default(), 1.0 / 60.0);
        // The project to drop: kept at 133 BPM; the open one then changed and not saved.
        rig.run("transport.tempo", json!({"bpm": 133}));
        rig.run("file.save", json!({"path": song}));
        rig.run("transport.tempo", json!({"bpm": 99}));

        // As out of the browser: a SoundFont is no sample to decode. (The file is not there: the channel waits for it.)
        // A drop has a place: the window's own target takes the files at the pointer.
        let at = rig.rect("transport.position").center();
        rig.send("ui.drop", json!({"paths": ["Grand Piano.SF2"], "x": at.x, "y": at.y}));
        rig.frames(3);
        let added = rig.app().session.project.channels.last().cloned().unwrap();
        assert_eq!(
            (added.plugin.kind, added.name.as_str(), added.plugin.sample.as_str()),
            (loopcraft_project::PluginKind::SoundFont, "Grand Piano", "Grand Piano.SF2")
        );

        // A project is asked about first, and nothing is thrown away while the question is open.
        let project = rig.app().session.project.clone();
        rig.send("ui.drop", json!({"paths": [song], "x": at.x, "y": at.y}));
        let app = rig.app();
        // The framework's Unsaved dialog keys its Don't Save button by its answer name.
        assert!(rig.has("confirm.dontSave") && app.session.project == project && app.session.dirty, "{}", app.status);
        // The question holds the command that would open it: letting the changes go opens the dropped project.
        rig.click("confirm.dontSave");
        let app = rig.app();
        assert!(!rig.has("confirm.dontSave") && app.session.project.tempo == 133.0 && !app.session.dirty, "{}", app.status);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_project_named_with_a_dot_in_the_save_dialog_is_still_a_project_file() {
        use crate::tests_journeys::{answer, chord, start};
        let (mut rig, dir) = start("dotted save", |_| {});
        rig.click("rack.0.step0");
        // "My Song v1.2" has no project extension: the dot is part of the name.
        answer(&rig, &dir.join("My Song v1.2"));
        chord(&mut rig, "ctrl", "S");
        let saved = dir.join("My Song v1.2.loopproj");
        assert!(saved.is_file() && rig.app().session.path.as_deref() == saved.to_str(), "{:?}: {}", rig.app().session.path, rig.app().status);
        // Save as, typed with the extension in another case, is not given a second one.
        answer(&rig, &dir.join("Mix.LOOPPROJ"));
        rig.click("menu.file");
        rig.click("menu.file.saveAs");
        assert!(rig.app().session.path.as_deref().is_some_and(|path| path.ends_with("Mix.LOOPPROJ")), "{:?}", rig.app().session.path);
        // And a new version of the dotted name keeps its name whole.
        answer(&rig, &dir.join("Take 2.final"));
        rig.click("menu.file");
        rig.click("menu.file.saveAs");
        rig.run("file.saveNewVersion", json!({}));
        let version = dir.join("Take 2.final_2.loopproj");
        assert!(version.is_file() && rig.app().session.path.as_deref() == version.to_str(), "{:?}", rig.app().session.path);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_save_dialog_asks_before_the_extension_it_adds_names_a_file_there_is_already() {
        use crate::tests_journeys::{answer, chord, start};
        let (mut rig, dir) = start("save replaces", |_| {});
        let (dotted, plain) = (dir.join("My Song v1.2.loopproj"), dir.join("Other.loopproj"));
        std::fs::write(&dotted, "theirs").unwrap();
        std::fs::write(&plain, "theirs").unwrap();
        rig.click("rack.0.step0");
        // The host asked about "My Song v1.2" only: the file the save would write is asked about.
        answer(&rig, &dir.join("My Song v1.2"));
        chord(&mut rig, "ctrl", "S");
        assert!(rig.has("confirm.replace") && rig.has("confirm.cancel"), "{}", rig.app().status);
        rig.click("confirm.cancel");
        let session = &rig.app().session;
        assert!(std::fs::read_to_string(&dotted).unwrap() == "theirs" && session.path.is_none() && session.dirty, "Cancel writes nothing");
        // A project changed while it asked does not replace the file it asked about.
        answer(&rig, &dir.join("My Song v1.2"));
        chord(&mut rig, "ctrl", "S");
        rig.run("channel.step", json!({"step": 2}));
        rig.click("confirm.replace");
        let session = &rig.app().session;
        assert!(std::fs::read_to_string(&dotted).unwrap() == "theirs" && session.path.is_none() && session.dirty, "{}", rig.app().status);
        // A save the unsaved question asked for is not followed by what waited for it after Cancel.
        let worked = rig.app().session.project.clone();
        rig.click("menu.file");
        rig.click("menu.file.new");
        answer(&rig, &dir.join("Other"));
        rig.click("confirm.save");
        assert!(rig.has("confirm.replace"), "a name without a dot is asked about too: {}", rig.app().status);
        rig.click("confirm.cancel");
        let session = &rig.app().session;
        assert!(std::fs::read_to_string(&plain).unwrap() == "theirs" && session.dirty && *session.project == *worked, "nothing went on");
        // Nor when another save leaves the project clean while it asks.
        let elsewhere = dir.join("Elsewhere.loopproj");
        rig.click("menu.file");
        rig.click("menu.file.new");
        answer(&rig, &dir.join("Other"));
        rig.click("confirm.save");
        rig.run("file.saveAs", json!({"path": elsewhere.to_str().unwrap()}));
        assert!(rig.has("confirm.replace") && rig.app().session.path.as_deref() == elsewhere.to_str(), "File > New waits: {}", rig.app().status);
        rig.click("confirm.cancel");
        assert!(rig.app().session.path.as_deref() == elsewhere.to_str(), "File > New went on after Cancel");
        rig.run("file.new", json!({}));
        rig.click("rack.0.step1");
        // Replace writes the project there, and what waited for the save goes on.
        rig.click("menu.file");
        rig.click("menu.file.new");
        answer(&rig, &dir.join("Other"));
        rig.click("confirm.save");
        rig.click("confirm.replace");
        assert!(std::fs::read_to_string(&plain).unwrap().contains("channels"), "{}", rig.app().status);
        assert!(!rig.app().session.dirty && rig.app().session.path.is_none(), "File > New went on: {:?}", rig.app().session.path);
        // Saving again to the project's own file, named without its extension, asks nothing.
        rig.run("file.open", json!({"path": plain.to_str().unwrap()}));
        rig.click("rack.0.step1");
        answer(&rig, &dir.join("Other"));
        rig.click("menu.file");
        rig.click("menu.file.saveAs");
        assert!(!rig.has("confirm.replace") && !rig.app().session.dirty, "{}", rig.app().status);
        // Nor when it was opened by a path spelled otherwise.
        std::fs::create_dir_all(dir.join("sub")).unwrap();
        rig.run("file.open", json!({"path": dir.join("sub").join("..").join("Other.loopproj").to_str().unwrap()}));
        rig.click("rack.0.step2");
        answer(&rig, &dir.join("Other"));
        rig.click("menu.file");
        rig.click("menu.file.saveAs");
        assert!(!rig.has("confirm.replace") && !rig.app().session.dirty, "{}", rig.app().status);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn an_export_named_with_a_dot_gets_its_format_extension_and_asks_before_replacing() {
        use crate::tests_journeys::{answer, start};
        let (mut rig, dir) = start("dotted export", |_| {});
        rig.click("rack.0.step0");
        let export = |rig: &mut crate::rig::Rig, name: &str| {
            answer(rig, &dir.join(name));
            for id in ["menu.file", "menu.file.sub.export", "menu.file.exportMidi", "export.go"] {
                rig.click(id);
            }
        };
        export(&mut rig, "Mix v1.2");
        let file = dir.join("Mix v1.2.mid");
        assert!(file.is_file() && rig.app().session.view.export.is_none(), "{}", rig.app().status);
        // The format's other extension, in any case, is kept as it is.
        export(&mut rig, "Score.MIDI");
        assert!(dir.join("Score.MIDI").is_file() && !dir.join("Score.MIDI.mid").exists(), "{}", rig.app().status);
        // The same name again: asked, and Cancel leaves the file and the dialog as they were.
        std::fs::write(&file, "theirs").unwrap();
        export(&mut rig, "Mix v1.2");
        assert!(rig.has("confirm.replace"), "{}", rig.app().status);
        rig.click("confirm.cancel");
        assert!(std::fs::read_to_string(&file).unwrap() == "theirs" && rig.app().session.view.export.is_some());
        answer(&rig, &dir.join("Mix v1.2"));
        rig.click("export.go");
        rig.click("confirm.replace");
        assert!(std::fs::read(&file).unwrap().starts_with(b"MThd") && rig.app().session.view.export.is_none(), "{}", rig.app().status);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_score_export_replaces_a_file_only_with_the_score_selected_when_asked() {
        use crate::tests_journeys::start;
        let (mut rig, dir) = start("score replace", |_| {});
        // Two patterns with notes, the first selected.
        rig.click("rack.0.step0");
        rig.run("pattern.add", json!({}));
        rig.run("pattern.select", json!({"pattern": 1}));
        rig.run("channel.step", json!({"step": 4}));
        rig.run("pattern.select", json!({"pattern": 0}));
        let file = dir.join("Score.mid");
        std::fs::write(&file, "theirs").unwrap();
        crate::export::finish(rig.h.state_mut(), crate::export::Pending::Score, dir.join("Score"));
        rig.frames(2);
        assert!(rig.has("confirm.replace"), "{}", rig.app().status);
        // Another pattern selected while it asked: the file it asked about is not replaced with it.
        let asked = rig.app().session.project.clone();
        rig.run("pattern.select", json!({"pattern": 1}));
        assert!(std::sync::Arc::ptr_eq(&asked, &rig.app().session.project), "the project itself is as it was");
        rig.click("confirm.replace");
        assert!(std::fs::read_to_string(&file).unwrap() == "theirs", "{}", rig.app().status);
        // Asked with that selection, Replace writes its score.
        crate::export::finish(rig.h.state_mut(), crate::export::Pending::Score, dir.join("Score"));
        rig.frames(2);
        rig.click("confirm.replace");
        assert!(std::fs::read(&file).unwrap().starts_with(b"MThd"), "{}", rig.app().status);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[cfg(unix)]
    #[test]
    fn an_export_over_a_link_to_the_open_project_asks_before_replacing_it() {
        use crate::tests_journeys::{answer, start};
        let (mut rig, dir) = start("export link", |_| {});
        rig.click("rack.0.step0");
        let song = dir.join("Song.loopproj");
        rig.run("file.saveAs", json!({"path": song.to_str().unwrap()}));
        let saved = std::fs::read(&song).unwrap();
        std::os::unix::fs::symlink(&song, dir.join("Mix.mid")).unwrap();
        // "Mix" becomes "Mix.mid", the project's file by another name: an export asks first.
        answer(&rig, &dir.join("Mix"));
        for id in ["menu.file", "menu.file.sub.export", "menu.file.exportMidi", "export.go"] {
            rig.click(id);
        }
        assert!(rig.has("confirm.replace"), "{}", rig.app().status);
        rig.click("confirm.cancel");
        assert!(std::fs::read(&song).unwrap() == saved, "Cancel leaves the project's file");
        // Save as to the project's own file still asks nothing.
        rig.h.state_mut().session.view.export = None;
        rig.click("rack.0.step1");
        answer(&rig, &dir.join("Song"));
        rig.click("menu.file");
        rig.click("menu.file.saveAs");
        assert!(!rig.has("confirm.replace") && !rig.app().session.dirty, "{}", rig.app().status);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_save_to_a_path_that_is_not_utf8_writes_nothing_anywhere() {
        use crate::tests_journeys::{answer, chord, start};
        use std::os::unix::ffi::OsStrExt as _;
        let (mut rig, dir) = start("lossy save", |_| {});
        // A folder whose name is not UTF-8, and the one its name would be written as.
        let raw = dir.join(std::ffi::OsStr::from_bytes(b"a\xff"));
        let lossy = dir.join("a\u{FFFD}");
        std::fs::create_dir_all(&raw).unwrap();
        std::fs::create_dir_all(&lossy).unwrap();
        let theirs = lossy.join("Mix.loopproj");
        std::fs::write(&theirs, "theirs").unwrap();
        let untouched = |rig: &crate::rig::Rig, what: &str| {
            assert!(!rig.has("confirm.replace"), "{what}: nothing to replace is asked about");
            assert!(std::fs::read_dir(&raw).unwrap().next().is_none(), "{what}: nothing in the folder picked");
            let left: Vec<_> = std::fs::read_dir(&lossy).unwrap().map(|e| e.unwrap().file_name()).collect();
            assert!(left == [std::ffi::OsString::from("Mix.loopproj")], "{what}: nothing at the lossy spelling: {left:?}");
            assert!(std::fs::read_to_string(&theirs).unwrap() == "theirs" && !rig.app().status.is_empty(), "{what}");
        };
        // A project save over a file at the lossy spelling, and one where there is none.
        rig.click("rack.0.step0");
        answer(&rig, &raw.join("Mix"));
        chord(&mut rig, "ctrl", "S");
        untouched(&rig, "save over");
        answer(&rig, &raw.join("New"));
        chord(&mut rig, "ctrl", "S");
        untouched(&rig, "new save");
        assert!(rig.app().session.dirty && rig.app().session.path.is_none());
        // An export, which stays open.
        answer(&rig, &raw.join("Mix"));
        for id in ["menu.file", "menu.file.sub.export", "menu.file.exportMidi", "export.go"] {
            rig.click(id);
        }
        untouched(&rig, "export");
        assert!(rig.app().session.view.export.is_some());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_loop_export_replaces_a_file_only_with_the_loop_region_set_when_asked() {
        use crate::tests_journeys::{finish_jobs, start};
        use loopcraft_engine::package::{Format, Range, RenderOptions};
        let (mut rig, dir) = start("loop replace", |_| {});
        rig.click("rack.0.step0");
        rig.h.state_mut().session.loop_range = Some((0, 96));
        let file = dir.join("Loop.wav");
        std::fs::write(&file, "theirs").unwrap();
        let export = |rig: &mut crate::rig::Rig| {
            let options = RenderOptions { format: Format::Wav, mode: Range::Loop, ..RenderOptions::default() };
            let pending = crate::export::Pending::Options { dialog: crate::FileDialog::ExportWav, options };
            crate::export::finish(rig.h.state_mut(), pending, dir.join("Loop"));
            rig.frames(2);
            assert!(rig.has("confirm.replace"), "{}", rig.app().status);
        };
        // The loop region moved while it asked: the file it asked about is not replaced.
        export(&mut rig);
        rig.h.state_mut().session.loop_range = Some((0, 192));
        rig.click("confirm.replace");
        finish_jobs(&mut rig);
        assert!(std::fs::read_to_string(&file).unwrap() == "theirs", "{}", rig.app().status);
        // Asked with that region, Replace writes it.
        export(&mut rig);
        rig.click("confirm.replace");
        finish_jobs(&mut rig);
        assert!(std::fs::read(&file).unwrap().starts_with(b"RIFF"), "{}", rig.app().status);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn the_native_save_panels_keep_a_name_the_save_keeps() {
        use craft::dialogs::service::FilePanels;
        let dir = std::env::temp_dir().join("loopcraft-saved-names-absent");
        let settled = |dialog: FileDialog, name: &str| FilePanels::settled_save_path(dialogs::SAVED_NAMES, &dir.join(name), &dialog.request(), Some(0));
        // MIDI's other extension and an extension typed in capitals reach the app as typed.
        assert_eq!(settled(FileDialog::ExportMidi, "Score.MIDI"), dir.join("Score.MIDI"));
        assert_eq!(settled(FileDialog::Save, "Mix.LOOPPROJ"), dir.join("Mix.LOOPPROJ"));
    }

    #[test]
    fn a_package_opens_by_ctrl_o_and_every_way_in_asks_about_unsaved_work_first() {
        use crate::tests_journeys::{answer, chord, listen, project, rms, start, write_tone};
        let (mut rig, dir) = start("open package", |_| {});
        // A package of a beat on a sample whose file is gone since.
        let tone = dir.join("tone.wav");
        write_tone(&tone, 0.5);
        rig.run("channel.add", json!({"kind": "sampler", "sample": tone.to_str().unwrap()}));
        rig.run("channel.step", json!({"step": 0}));
        let package = dir.join("song.zip");
        rig.run("file.exportZip", json!({"path": package.to_str().unwrap()}));
        let packed = std::fs::read(&package).unwrap();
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
        let at = rig.rect("transport.position").center();
        rig.send("ui.drop", json!({"paths": [package], "x": at.x, "y": at.y}));
        rig.click("confirm.cancel");
        kept(&rig, "drop");
        assert!(rig.files().requests().is_empty(), "an unsaved question precedes any file chooser");

        // A zip without a project is reported, and the open project stays.
        let empty = dir.join("empty.zip");
        std::fs::write(&empty, [&b"PK\x05\x06"[..], &[0; 18]].concat()).unwrap();
        answer(&rig, &empty);
        chord(&mut rig, "ctrl", "O");
        rig.click("confirm.dontSave");
        let requests = rig.files().requests();
        let offers = |ext: &str| requests.last().unwrap().filters.iter().any(|filter| filter.extensions.iter().any(|offered| offered == ext));
        assert!(offers("zip") && offers(loopcraft_engine::PROJECT_EXTENSION));
        assert!(rig.app().status.contains("empty.zip"), "{}", rig.app().status);
        kept(&rig, "a zip without a project");

        // Accepted through Ctrl+O: the packaged sample plays, and the project is untitled.
        answer(&rig, &package);
        chord(&mut rig, "ctrl", "O");
        rig.click("confirm.dontSave");
        let app = rig.app();
        assert!(app.session.path.is_none() && !app.session.dirty && app.session.project.tempo != 133.0, "{}", app.status);
        assert!(app.session.project.channels.iter().any(|c| std::path::Path::new(&c.plugin.sample).starts_with(&unpacked)));
        rig.click("transport.play");
        let sound = listen(&mut rig, 0.3);
        rig.click("transport.stop");
        assert!(rms(&sound, 0.0, 0.2) > 0.05, "the packaged tone plays");
        // Save asks where to keep it (the host's dialog), and does not write over the package.
        answer(&rig, &dir.join("picked 1"));
        chord(&mut rig, "ctrl", "S");
        let saved = dir.join("picked 1.loopproj");
        assert!(saved.is_file() && rig.app().session.path.as_deref() == saved.to_str(), "{}", rig.app().status);
        assert_eq!(std::fs::read(&package).unwrap(), packed);

        // A confirmed drop already carries the package path, so it needs no chooser.
        let picks = rig.files().requests().len();
        rig.run("transport.tempo", json!({"bpm": 133}));
        let at = rig.rect("transport.position").center();
        rig.send("ui.drop", json!({"paths": [package], "x": at.x, "y": at.y}));
        rig.click("confirm.dontSave");
        let app = rig.app();
        assert!(app.session.path.is_none() && !app.session.dirty && app.session.project.tempo != 133.0, "{}", app.status);
        assert_eq!(rig.files().requests().len(), picks);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn install_puts_the_fonts_in_so_the_first_pass_draws_the_workspace() {
        let ctx = egui::Context::default();
        let _app =
            LoopcraftApp::new(Session::default()).install_on(&ctx, Arc::new(craft::window::system::NoWindows)).expect("the runtime installs on a bare context");
        let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
            // Fonts installed before the first pass are active on pass 0 (including custom families).
            let galley = ui.ctx().fonts_mut(|f| f.layout_no_wrap("LoopCraft".into(), egui::TextStyle::Body.resolve(ui.style()), ui.visuals().text_color()));
            assert!(galley.size().x > 0.0);
        });
        assert!(!output.textures_delta.set.is_empty());
        // No renderer to hand the font atlas to.
        output.textures_delta.clear();
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn install_passes_the_display_backend_so_wayland_keeps_floating_panels_in_app() {
        let wayland = egui::Context::default();
        let _app = LoopcraftApp::new(Session::default())
            .install_with(&wayland, Arc::new(craft::window::system::NoWindows), SystemReader::unwatched(), Backend::Wayland, None)
            .expect("the runtime installs on a bare context");
        let host = WindowHost::of(&wayland);
        assert_eq!(host.shell().backend, Backend::Wayland);
        assert!(!host.positions_reported(), "Wayland keeps floating dock panels inside the main window");

        let x11 = egui::Context::default();
        let _app = LoopcraftApp::new(Session::default())
            .install_with(&x11, Arc::new(craft::window::system::NoWindows), SystemReader::unwatched(), Backend::X11, None)
            .expect("the runtime installs on a bare context");
        let host = WindowHost::of(&x11);
        assert_eq!(host.shell().backend, Backend::X11);
        assert!(host.positions_reported());
    }
}

#[cfg(not(target_arch = "wasm32"))]
pub mod updates;
