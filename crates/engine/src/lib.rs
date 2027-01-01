//! The LoopCraft command engine. A [`Session`] owns the project, its undo history, the audio
//! renderer and the serde view state. Every user-visible action is a registered [`Command`]; menus,
//! shortcuts, the CLI, the control channel and MCP all dispatch the same commands by id through
//! [`Session::execute`]. Nothing here depends on a UI toolkit.
#![deny(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::unimplemented, clippy::todo, clippy::unreachable)]

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use craft_mcp::roots::Roots;
use loopcraft_audio::{PlayMode, Renderer, SampleBank};
pub use loopcraft_audio::{SPECTRUM_BINS, Snapshot};
use loopcraft_dsp::{AudioBuffer, SoundFont};
use loopcraft_project::{Plugin, PluginKind, Project};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

pub mod arrange;
mod arrangements;
mod audiochain;
pub mod audioedit;
pub mod autoedit;
pub mod autosave;
pub mod bounce;
pub mod catalog;
mod chansettings;
mod chanstate;
mod clipcursor;
pub mod clips;
mod cliptrim;
mod commands;
pub mod composer;
pub mod controllers;
pub mod demo;
pub mod gridkeys;
pub mod hosting;
pub mod jobs;
pub mod library;
pub mod midiio;
pub mod package;
pub mod pads;
mod patterns;
pub mod perform;
pub mod pianoroll;
pub mod prefs;
pub mod presets;
pub mod recopts;
pub mod recording;
mod routing;
pub mod scope;
pub mod scripts;
mod slicer;
pub mod songs;
pub mod steps;
mod stretch;
pub mod surface;
pub mod templates;
pub mod tempolane;
mod unpack;
pub mod userpresets;
pub mod views;
pub mod workspace;

pub use chanstate::CHANNEL_STATE_EXTENSION;
pub use commands::{Command, PLAYLIST_GRID};
pub use routing::{MAX_INSERTS, MIXER_STATE_EXTENSION, MixerLayout};

/// Every command, assembled once from the modules that define them. To add a group of commands,
/// write a module with its own `pub const COMMANDS: &[Command]` (using the `pub(crate)` helpers in
/// `commands.rs`) and list it here.
// One module per line, so branches that each add one merge cleanly.
#[rustfmt::skip]
pub static COMMANDS: std::sync::LazyLock<Vec<Command>> = std::sync::LazyLock::new(|| {
    [
        commands::CORE,
        autosave::COMMANDS,
        arrange::COMMANDS,
        arrangements::COMMANDS,
        clips::COMMANDS,
        presets::COMMANDS,
        recording::COMMANDS,
        recopts::COMMANDS,
        routing::COMMANDS,
        library::COMMANDS,
        bounce::COMMANDS,
        package::COMMANDS,
        pianoroll::COMMANDS,
        gridkeys::COMMANDS,
        steps::COMMANDS,
        prefs::COMMANDS,
        stretch::COMMANDS,
        hosting::COMMANDS,
        slicer::COMMANDS,
        pads::COMMANDS,
        views::COMMANDS,
        workspace::COMMANDS,
        controllers::COMMANDS,
        composer::COMMANDS,
        audioedit::COMMANDS,
        chansettings::COMMANDS,
        autoedit::COMMANDS,
        songs::COMMANDS,
        scripts::COMMANDS,
        templates::COMMANDS,
        tempolane::COMMANDS,
        userpresets::COMMANDS,
        chanstate::COMMANDS,
        patterns::COMMANDS,
        jobs::COMMANDS,
        midiio::COMMANDS,
        perform::COMMANDS,
        clipcursor::COMMANDS,
        surface::COMMANDS,
    ]
    .concat()
});

/// Native project file extension (JSON inside).
pub const PROJECT_EXTENSION: &str = "loopproj";

pub const LINKS: &[(&str, &str, &str)] = &[
    ("help.discord", "Join us on Discord", "https://discord.gg/artcraft"),
    ("help.website", "LoopCraft website", "https://getartcraft.com/apps/loopcraft"),
    ("help.artcraft", "ArtCraft", "https://getartcraft.com/"),
    ("help.apps", "All Crafting Apps", "https://getartcraft.com/apps"),
    ("help.github", "LoopCraft on GitHub", "https://github.com/storytold/loopcraft"),
    ("help.index", "Help index", "https://github.com/storytold/loopcraft#readme"),
    ("help.whatsNew", "What's new", "https://github.com/storytold/loopcraft/releases"),
    ("help.tutorials", "Tutorials", "https://github.com/storytold/loopcraft/tree/main/docs/manual"),
];

/// The most bytes read from one file: more is no project, sample or SoundFont, and may not fit in memory.
const MAX_FILE_BYTES: u64 = 1 << 31;

/// Reads a whole file a user, an agent or a project named. Only a regular file of a size that
/// fits is read: a device (`CON`, `/dev/zero`), a pipe or a folder is an error, never a read
/// that does not end or a buffer that does not fit.
pub(crate) fn read_file(path: impl AsRef<std::path::Path>) -> std::io::Result<Vec<u8>> {
    if regular_file(&path)? > MAX_FILE_BYTES {
        return Err(std::io::Error::new(std::io::ErrorKind::InvalidInput, "the file is too large to load"));
    }
    std::fs::read(path)
}

/// The length of the regular file at `path`, told before it is opened: a device, a pipe or a folder
/// is an error.
pub(crate) fn regular_file(path: impl AsRef<std::path::Path>) -> std::io::Result<u64> {
    match std::fs::metadata(path)? {
        meta if meta.is_file() => Ok(meta.len()),
        _ => Err(std::io::Error::new(std::io::ErrorKind::InvalidInput, "not a file")),
    }
}

/// Decodes an audio file a project plays, with the cue markers a WAV holds. A capture the recorder
/// wrote (a take played from it), more than [`read_file`] reads whole or a file decodes to, is read
/// as it was written instead ([`recording::read_large_capture`]); any other file keeps those limits.
pub(crate) fn read_audio(path: &str, ext: Option<&str>) -> std::result::Result<(AudioBuffer, Vec<usize>), String> {
    if let Some(capture) = recording::read_large_capture(std::path::Path::new(path)) {
        return capture.map(|buf| (buf, Vec::new()));
    }
    let bytes = read_file(path).map_err(|e| e.to_string())?;
    let markers = loopcraft_audiofile::wav_markers(&bytes);
    loopcraft_audiofile::decode(bytes, ext).map(|buf| (buf, markers)).map_err(|e| e.to_string())
}

#[derive(Debug, Clone, PartialEq)]
pub enum Error {
    UnknownCommand(String),
    /// A parameter is missing, of the wrong type or out of range.
    BadParam(String),
    /// The addressed channel, pattern, note, clip, insert or effect doesn't exist.
    NotFound(String),
    Io(String),
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Error::UnknownCommand(id) => write!(f, "unknown command '{id}'"),
            Error::BadParam(m) => write!(f, "bad parameter: {m}"),
            Error::NotFound(m) => write!(f, "not found: {m}"),
            Error::Io(m) => write!(f, "{m}"),
        }
    }
}

impl std::error::Error for Error {}

pub type Result<T> = std::result::Result<T, Error>;

/// What the commands of one gesture share: the command and its `drag`.
fn gesture_key(id: &str, params: &Value) -> Option<String> {
    params.get("drag").and_then(Value::as_str).map(|drag| format!("{id}:{drag}"))
}

/// The colour theme. Serde data like the rest of the view, so agents can read and set it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Theme {
    /// (A theme of earlier versions, Slate, is Charcoal now: files that name it load.)
    #[default]
    #[serde(alias = "slate")]
    Charcoal,
    Dark,
    Light,
}

impl Theme {
    pub const ALL: [Theme; 3] = [Theme::Charcoal, Theme::Dark, Theme::Light];

    /// The one after this in [`Theme::ALL`], round to the first.
    pub fn next(self) -> Theme {
        let at = Theme::ALL.iter().position(|t| *t == self).unwrap_or(0);
        Theme::ALL.get(at + 1).copied().unwrap_or(Theme::Charcoal)
    }
}

/// Which windows are open. Serde data so agents can read and drive it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct View {
    pub browser: bool,
    pub channel_rack: bool,
    pub piano_roll: bool,
    pub playlist: bool,
    pub mixer: bool,
    pub about: bool,
    /// The welcome window: where to start, what was open before and where to learn.
    pub welcome: bool,
    pub theme: Theme,
    /// The settings window: closed, or open on this tab.
    pub settings: Option<prefs::Tab>,
    /// The export dialog: closed, or open on these options.
    pub export: Option<package::RenderOptions>,
    /// The MIDI import dialog: closed, or open on a file and these options.
    pub midi_import: Option<midiio::Dialog>,
    /// The list of controller links, and the on-screen keyboard and pads.
    pub remote_control: bool,
    pub touch_controller: bool,
    /// Tools ▸ Control creator: the control surface, where its controls are added, named and linked.
    pub control_creator: bool,
    /// The pickers and the smaller tool windows.
    pub tools: views::Tools,
    /// The file settings, the plugin manager or the background options: closed, or the one that is open.
    pub workspace: Option<workspace::Window>,
    /// The riff machine and the chord progression tool, and what the Patterns menu asks of the
    /// playlist and the browser.
    pub composer: composer::State,
    /// The audio editor: the sampler channel it is open on, its selection and its settings.
    pub audio_editor: audioedit::State,
    /// The playlist's time selection and tool, and what its commands ask of the playlist.
    pub arrange: arrange::State,
    /// Instrument windows show the channel's note settings under the instrument's own.
    pub channel_settings: bool,
    /// The piano roll's switches, its time selection and its tool dialog.
    pub piano: pianoroll::State,
    /// How wide the mixer draws its strips.
    pub mixer_layout: MixerLayout,
    /// The channel rack's selected channels and the group it shows.
    pub rack: steps::State,
    /// The automation editor and the automation clip properties.
    pub automation: autoedit::State,
    /// How the workspace windows are laid out, which of them float, where and whether folded.
    pub layout: views::Layout,
    pub floating: views::Floating,
    pub frames: views::Frames,
    /// What edits snap to.
    pub snap: views::Snap,
}

impl Default for View {
    fn default() -> Self {
        View {
            browser: true,
            channel_rack: true,
            piano_roll: false,
            playlist: true,
            // (Under the channel rack on the tiled desk.)
            mixer: true,
            about: false,
            welcome: false,
            theme: Theme::default(),
            settings: None,
            export: None,
            midi_import: None,
            remote_control: false,
            touch_controller: false,
            control_creator: false,
            tools: views::Tools::default(),
            workspace: None,
            composer: composer::State::default(),
            audio_editor: audioedit::State::default(),
            arrange: arrange::State::default(),
            channel_settings: false,
            piano: pianoroll::State::default(),
            mixer_layout: MixerLayout::default(),
            rack: steps::State::default(),
            automation: autoedit::State::default(),
            layout: views::Layout::default(),
            floating: views::Floating::default(),
            frames: views::Frames::default(),
            snap: views::Snap::default(),
        }
    }
}

/// Guards a selection that names things by their place in the project (clips, notes, effect slots)
/// or by ids the project hands out again: it keeps the project the selection was made or last
/// brought in line with, so that its holder can tell when what it points into was changed behind
/// its back (an undo, a redo, a command from elsewhere) and let go rather than act on what took
/// those places.
#[derive(Clone, Default)]
pub struct Held(Option<Arc<Project>>);

impl Held {
    /// The project as it was when the selection was last kept, when it is another one by now.
    /// The selection counts as kept for the project as it is now.
    pub fn changed(&mut self, now: &Arc<Project>) -> Option<Arc<Project>> {
        self.0.replace(now.clone()).filter(|then| !Arc::ptr_eq(then, now))
    }

    /// Whether the part of the project the selection points into is no longer what it was when the
    /// selection was last kept: `same` compares that part of the project then and now.
    pub fn stale(&mut self, now: &Arc<Project>, same: impl FnOnce(&Project, &Project) -> bool) -> bool {
        self.changed(now).is_some_and(|then| !same(&then, now))
    }

    /// The holder has brought the selection in line with the project as it is now.
    pub fn keep(&mut self, now: &Arc<Project>) {
        self.0 = Some(now.clone());
    }
}

/// A command's answer with `warnings` added to those it gave (an answer of nothing becomes one of them).
fn with_warnings(value: Value, warnings: Vec<String>) -> Value {
    if warnings.is_empty() {
        return value;
    }
    let mut value = if value.is_null() { json!({}) } else { value };
    if let Some(answer) = value.as_object_mut() {
        let listed = answer.entry("warnings").or_insert_with(|| json!([]));
        if let Some(list) = listed.as_array_mut() {
            list.extend(warnings.into_iter().map(Value::from));
        }
    }
    value
}

/// The last uid given to an installed plugin in this process. A running copy is known by its uid
/// and keeps its own settings, and the running copies are the process's (a fresh copy starts in
/// the state of the live one under its uid, `loopcraft_audio::hosted::set_live`), so every uid,
/// in any session, is taken from here ([`new_uid`]).
static LAST_UID: AtomicU64 = AtomicU64::new(0);

/// A uid no plugin of this process has had, taken at once: two sessions never get the same one.
pub(crate) fn new_uid() -> u64 {
    LAST_UID.fetch_add(1, Ordering::Relaxed).saturating_add(1)
}

/// `project`, come in from outside the session (a file, a host), as the session holds it: its
/// installed plugins are its own, never running copies some session has under the same uids.
fn adopted(mut project: Project) -> Arc<Project> {
    project.hosted_mut().for_each(|hosted| hosted.uid = 0);
    let mut project = Arc::new(project);
    prune(&mut project);
    project
}

/// Drops the note lists that hold nothing: a channel without notes in a pattern is one the
/// pattern does not list. Kept true of every project a session holds, so that a command which
/// only looked at a channel's notes, or took the last of them away, leaves the project as one
/// that never had them. A plugin without a uid of its own gets a new one ([`new_uid`]).
fn prune(project: &mut Arc<Project>) {
    if project.patterns.iter().any(|pattern| pattern.notes.values().any(Vec::is_empty)) {
        for pattern in &mut Arc::make_mut(project).patterns {
            pattern.notes.retain(|_, notes| !notes.is_empty());
        }
    }
    // A copied plugin plays a copy of its own.
    if !project.uids_given() {
        Arc::make_mut(project).give_uids(new_uid);
    }
}

const UNDO_LIMIT: usize = 200;
pub const DEFAULT_SAMPLE_RATE: f32 = 48000.0;

/// Equal-looking tracks and effects can still be different destinations for live audio.
fn same_project(a: &Arc<Project>, b: &Arc<Project>) -> bool {
    Arc::ptr_eq(a, b) || (**a == **b && loopcraft_project::same_effects(a, b))
}

/// Whether the edit from `a` to `b` changed what the channel rack shows, and what the mixer shows. Every field is
/// named, so a new one has to say here who shows it.
fn shown_in_panels(a: &Project, b: &Project) -> (bool, bool) {
    let Project {
        swing,
        beats_per_bar,
        beat_unit,
        channels,
        patterns,
        mixer,
        tempo,
        master_pitch,
        controllers,
        surface,
        jumps,
        play_cut_notes,
        // The file's own, and the playlist's.
        version: _,
        read_in_part: _,
        title: _,
        info: _,
        tracks: _,
        track_groups: _,
        clips: _,
        automation: _,
        markers: _,
        arrangements: _,
        arrangement: _,
    } = a;
    let both = (swing, beats_per_bar, beat_unit, tempo, master_pitch, jumps, play_cut_notes)
        != (&b.swing, &b.beats_per_bar, &b.beat_unit, &b.tempo, &b.master_pitch, &b.jumps, &b.play_cut_notes)
        || (channels, controllers, surface) != (&b.channels, &b.controllers, &b.surface);
    (both || *patterns != b.patterns, both || *mixer != b.mixer || !loopcraft_project::same_effects(a, b))
}

type HistoryStep = (Arc<Project>, &'static str, bool, Arc<Vec<u64>>);

pub struct Session {
    /// Checked at dispatch so that a script cannot bypass its caller's restrictions.
    command_guard: Option<Box<dyn Fn(&str, &Value) -> Result<()> + Send + Sync>>,
    /// The folders an agent may read from, for the files a command finds by a name (a preset and
    /// what it plays) instead of being given: they are checked where they are opened.
    pub(crate) read_roots: Option<Roots>,
    pub project: Arc<Project>,
    /// Earlier states, oldest first, each with the label of the command that left it and whether
    /// that step put playlist tracks elsewhere: an undo or redo of such a step disarms the armed
    /// track, as the history keeps projects, not where each track went.
    undo: Vec<HistoryStep>,
    redo: Vec<HistoryStep>,
    /// Session-only pattern identities, shared with history until the pattern order changes.
    pattern_ids: Arc<Vec<u64>>,
    /// How many times playlist tracks have been put elsewhere: by a command (insert, delete,
    /// move) or by an undo or redo of such a step. A command or script that changed it is one.
    pub(crate) track_edits: u64,
    /// Shared with the audio callback.
    pub renderer: Arc<Mutex<Renderer>>,
    bank: Arc<SampleBank>,
    /// How many times audio was registered under each sample name: what is drawn from a sample is
    /// made again when its audio is replaced under the same name.
    sample_revisions: std::collections::HashMap<String, u64>,
    /// The stretched sampler audio waiting to be made for the renderer.
    restretch: Arc<Mutex<stretch::Restretch>>,
    /// Selected pattern, channel and mixer insert.
    pub pattern: usize,
    pub channel: usize,
    pub insert: usize,
    /// The mixer tracks selected together, whose faders move as one: see [`Session::inserts`].
    /// Positions, so whatever renumbers the tracks ends it.
    pub together: Vec<usize>,
    /// How many times the mixer tracks may have been renumbered: moved, added or deleted, by an
    /// undo or redo, or by another project. What a UI keeps by a track's place was another's then.
    pub(crate) mixer_edits: u64,
    /// The [`Session::mixer_edits`] the renderer's meters were last installed at.
    metered: u64,
    pub song_mode: bool,
    pub metronome: bool,
    /// Saved preference and its track instance, retained while deletion can be undone.
    metronome_insert: Option<(i32, u64)>,
    monitor_insert: Option<(i32, u64)>,
    /// The mixer tracks in the order the project's file has them (as opened or last saved), by
    /// instance: the click's saved slot counts in this order, so a revert finds its track.
    saved_mixer: Vec<u64>,
    /// Playback goes at half the project's tempo, which stays as it is. Never saved.
    pub half_speed: bool,
    /// The region (start, end) in ticks that song-mode playback loops over.
    pub loop_range: Option<(u32, u32)>,
    /// The computer keyboard plays the selected channel.
    pub typing_keyboard: bool,
    /// With Record armed, Play also captures the audio input into the playlist.
    pub record_audio: bool,
    /// The live audio input is passed on to the output (through the mixer track the
    /// preferences name). Never remembered: a microphone left open beside speakers feeds back.
    pub monitor_input: bool,
    /// How recording behaves (the Options menu's switches), and the recording in progress.
    pub record: recopts::RecordOptions,
    pub live: recopts::Live,
    /// MIDI remote control and output: the switches, the last tweaked parameter, what waits for a controller.
    pub controllers: controllers::Controllers,
    pub view: View,
    pub path: Option<String>,
    pub dirty: bool,
    /// Bumped on every project change; UIs cache against it.
    pub revision: u64,
    /// The revision that last changed what the channel rack shows, and the one for the mixer: a clip dragged in the
    /// playlist moves neither, so neither panel is laid out again for it.
    pub rack_revision: u64,
    pub mixer_revision: u64,
    last_drag: Option<String>,
    /// Clock readings of the current run of tempo taps.
    pub(crate) taps: Vec<f64>,
    /// The revision the recovery copy holds.
    pub(crate) autosaved: Option<u64>,
    /// The recovery copy this session wrote or adopted, and the one it offered that waits for an answer.
    pub(crate) copy: Option<std::path::PathBuf>,
    pub(crate) offered: Option<std::path::PathBuf>,
    /// Notes cut or copied in the piano roll.
    pub(crate) clipboard: Vec<loopcraft_project::Note>,
    /// The steps of a channel rack row taken by `step.copyRow`.
    pub(crate) steps: Option<Vec<loopcraft_project::Note>>,
    /// Clips cut or copied in the playlist.
    pub(crate) clips: arrange::Clipboard,
    /// The jumps that follow the marker held in the `marker.set` drag going on.
    pub(crate) marker_drag: Option<arrange::MarkerDrag>,
    /// The effect slot copied in the mixer.
    effect_clip: Option<routing::CopiedEffect>,
    /// The commands that ran last, oldest first (Options ▸ Debugging log).
    pub(crate) log: std::collections::VecDeque<views::LogEntry>,
    /// What scripts answered, and the macro being recorded (View ▸ Script output).
    pub(crate) scripts: scripts::Console,
    /// The warnings for the installed plugins the command running let go of with older settings
    /// than they ran with ([`hosting::let_go`]): its answer gives them.
    pub(crate) unkept: Vec<String>,
    /// The project the rack's selection (channel ids) was last checked against.
    rack_held: Held,
    /// The most frames an export or a render to audio makes at once: a longer range is refused
    /// with an error rather than rendered for hours into memory the machine may not have.
    pub render_limit: usize,
    /// Projects opened and saved here go on the user's list of recent ones (File ▸ Recent). For
    /// hosts with a real user: a headless run leaves the list alone.
    pub keep_recent: bool,
    /// Exports and bounces running in the background ([`Session::poll_jobs`] carries them on).
    pub jobs: jobs::Jobs,
    /// The audio editor's edits not yet applied, and its clipboard.
    pub(crate) editing: audiochain::Editing,
    /// Performance mode: on or off, the launch quantisation, the clips' launch modes, the take.
    pub perform: perform::State,
}

impl Default for Session {
    fn default() -> Self {
        Session::new(Project::default())
    }
}

impl Session {
    pub fn new(mut project: Project) -> Self {
        autoedit::restore_placement_modes(&mut project);
        let project = adopted(project);
        let saved_mixer = project.mixer.iter().map(|t| t.instance).collect();
        let bank = Arc::new(SampleBank::new());
        let mut s = Session {
            command_guard: None,
            read_roots: None,
            renderer: Arc::new(Mutex::new(Renderer::new(project.clone(), bank.clone(), DEFAULT_SAMPLE_RATE))),
            project,
            pattern_ids: Arc::default(),
            undo: Vec::new(),
            redo: Vec::new(),
            track_edits: 0,
            bank,
            sample_revisions: std::collections::HashMap::new(),
            restretch: Arc::default(),
            pattern: 0,
            channel: 0,
            insert: 0,
            together: Vec::new(),
            mixer_edits: 0,
            metered: 0,
            song_mode: false,
            metronome: false,
            metronome_insert: None,
            monitor_insert: None,
            saved_mixer,
            half_speed: false,
            loop_range: None,
            typing_keyboard: true,
            record_audio: false,
            monitor_input: false,
            record: recopts::RecordOptions::default(),
            live: recopts::Live::default(),
            controllers: controllers::Controllers::default(),
            view: View::default(),
            path: None,
            dirty: false,
            revision: 0,
            rack_revision: 0,
            mixer_revision: 0,
            last_drag: None,
            taps: Vec::new(),
            autosaved: None,
            copy: None,
            offered: None,
            clipboard: Vec::new(),
            steps: None,
            clips: arrange::Clipboard::default(),
            marker_drag: None,
            effect_clip: None,
            log: std::collections::VecDeque::new(),
            scripts: scripts::Console::default(),
            unkept: Vec::new(),
            rack_held: Held::default(),
            render_limit: loopcraft_audio::MAX_RENDER_FRAMES,
            keep_recent: false,
            jobs: jobs::Jobs::default(),
            editing: audiochain::Editing::default(),
            perform: perform::State::default(),
        };
        s.load_samples();
        s.sync();
        s
    }

    /// Runs `f` on the renderer (a poisoned lock is recovered: the renderer holds no invariants a
    /// panic could break beyond a glitched block). The audio callback plays a fade to silence for
    /// as long as this holds the renderer, so `f` reads, sets or swaps and leaves: what takes
    /// time or memory is made before and freed after (hand it out of `f` for that).
    pub fn with_renderer<T>(&self, f: impl FnOnce(&mut Renderer) -> T) -> T {
        f(&mut self.renderer.lock().unwrap_or_else(PoisonError::into_inner))
    }

    /// Copy-on-write access for commands; [`Session::execute`] turns the change into an undo step.
    pub(crate) fn edit(&mut self) -> &mut Project {
        Arc::make_mut(&mut self.project)
    }

    pub fn play_mode(&self) -> PlayMode {
        if self.song_mode { PlayMode::Song } else { PlayMode::Pattern(self.pattern) }
    }

    /// Pushes the project, sample bank and play mode to the renderer: what the project needs is
    /// made between two short holds of it, and what it replaces is freed after the second.
    /// Stretched sampler audio and reverb impulse responses the project newly asks for follow
    /// from a worker: until they are there, the renderer plays what it has.
    pub(crate) fn sync(&mut self) {
        let last = |len: usize| len.saturating_sub(1);
        self.pattern = self.pattern.min(last(self.project.patterns.len()));
        self.channel = self.channel.min(last(self.project.channels.len()));
        self.insert = self.insert.min(last(self.project.mixer.len()));
        // Channels came or went, by whatever path: the id of one that is gone may be handed out
        // again, and must not come back selected.
        let ids = |project: &Project| project.channels.iter().map(|c| c.id).collect::<Vec<_>>();
        if self.rack_held.stale(&self.project, |then, now| ids(then) == ids(now)) {
            let now = ids(&self.project);
            self.view.rack.selected.retain(|id| now.contains(id));
            self.live.retain_channels(&now);
        }
        audioedit::check(self);
        // Audio takes are cut and placed at the real tempo: Record armed to capture audio plays at full speed.
        let half_speed = self.half_speed_active();
        let (project, bank, mode, metronome) = (self.project.clone(), self.bank.clone(), self.play_mode(), self.metronome);
        let (lead_in, count_bars, recording) = (self.lead_in(), self.record.precount_bars, self.live.armed);
        let start = if self.record.remember_start { self.live.start } else { 0.0 };
        let performing = (self.perform.on, f64::from(self.perform.home));
        let (monitor, click) = self.follow_input_routes();
        let monitor = self.monitor_input.then_some(monitor as usize);
        let metronome_track = match click {
            -1 => Some(0),
            0 => None,
            insert => usize::try_from(insert).ok(),
        };
        let click_sound = prefs::with(|p| p.metronome_sound);
        // The tracks were renumbered: the peaks the meters gathered by place go with the project
        // they were heard in, or the next frame shows them on other tracks.
        let renumbered = std::mem::replace(&mut self.metered, self.mixer_edits) != self.mixer_edits;
        // Staged again while what it was staged from was swapped out meanwhile (plugins the worker
        // finished loading, which plan other delays; a device that opened at another rate).
        let (stretched, impulses, (hosts, rate), _replaced) = loop {
            let (basis, pos) = self.with_renderer(|r| (r.basis(), r.pos_ticks()));
            // shortcut: the loop marker ahead is looked for here, after a command; a song left to wrap
            // round by itself past its last loop marker passes the first until the next command.
            // Follow the playhead from the host's frame if that shows.
            let (loop_range, mut staged) = (self.looped(pos), Some(basis.stage(project.clone())));
            let installed = self.with_renderer(|r| {
                let staged = staged.take_if(|staged| r.current(staged))?;
                (r.metronome, r.click_sound, r.metronome_track) = (metronome, click_sound, metronome_track);
                r.set_half_speed(half_speed);
                r.set_monitor(monitor);
                if recording != r.recording {
                    r.recording_end = (!recording && r.playing).then(|| r.pos_ticks());
                }
                if recording != r.recording || mode != r.mode {
                    r.recording_start = (recording && r.playing).then(|| r.pos_ticks());
                }
                (r.lead_in, r.count_bars, r.recording, r.start) = (lead_in, count_bars, recording, start);
                r.set_loop(loop_range);
                r.mode = mode;
                r.perform(performing.0, performing.1);
                if renumbered {
                    r.forget_peaks();
                }
                Some((r.stretched(), r.impulses(), (r.hosts(), r.sample_rate()), (r.install(staged), r.set_bank(bank.clone()))))
            });
            if let Some(installed) = installed {
                break installed;
            }
            // (The stale staging goes here, off the renderer's lock.)
            drop(staged);
        };
        if !stretched.fits(&project, &bank) || !impulses.fits(&project, &bank) || !hosts.fits(&project, rate) {
            stretch::restretch(&self.restretch, &self.renderer, project, bank);
        }
    }

    /// The region song-mode playback goes round with the playhead at `tick`: the one the user
    /// set, else the one the loop marker ahead makes with the marker before it.
    pub fn looped(&self, tick: f64) -> Option<(u32, u32)> {
        self.loop_range.or_else(|| self.project.marker_loop(tick))
    }

    /// Seconds from the start of what plays (the pattern, or the song with its tempo automation) to `tick`.
    pub fn secs_at(&self, tick: f64) -> f64 {
        if self.song_mode { loopcraft_audio::song_secs(&self.project, tick) } else { tick * loopcraft_audio::ticks_to_secs(&self.project, 1) }
    }

    /// Decodes every file a plugin plays (audio, a SoundFont for its player, a convolution
    /// reverb's impulse response) that isn't in the bank yet. Missing or unreadable files stay
    /// silent (a reverb plays its synthesised space) and are reported, never fatal.
    pub(crate) fn load_samples(&mut self) -> Vec<String> {
        let project = self.project.clone();
        self.load_files(project.plugins())
    }

    /// [`Session::load_samples`] for the files of `plugins` alone.
    fn load_files<'a>(&mut self, plugins: impl Iterator<Item = &'a Plugin>) -> Vec<String> {
        let (mut problems, mut tried) = (Vec::new(), std::collections::BTreeSet::new());
        for (plugin, path) in plugins.flat_map(|plugin| plugin.files().map(move |path| (plugin, path))) {
            let font = plugin.kind == PluginKind::SoundFont;
            // (A file that several pads or channels play is read, and reported, once.)
            if if font { self.bank.fonts.contains_key(path) } else { self.bank.contains_key(path) } || !tried.insert((path, font)) {
                continue;
            }
            let ext = std::path::Path::new(path).extension().and_then(|e| e.to_str()).map(str::to_ascii_lowercase);
            let loaded = if font {
                crate::read_file(path)
                    .map_err(|e| e.to_string())
                    .and_then(|bytes| loopcraft_audiofile::parse_sf2(&bytes).map(|parsed| self.add_soundfont(path, parsed)).map_err(|e| e.to_string()))
            } else {
                // The markers a WAV file holds are where a Slicer in Markers mode cuts it.
                crate::read_audio(path, ext.as_deref()).map(|(buf, markers)| self.add_marked_sample(path, buf, markers))
            };
            if let Err(e) = loaded {
                problems.push(format!("{path}: {e}"));
            }
        }
        problems
    }

    /// [`Session::load_samples`], and then a warning for each impulse response of `plugins` (the
    /// effects an operation just gave a file, or those of a project just opened) that cannot be
    /// played, or not at the output's rate, whether its file was read now or was in the bank
    /// already. A file is reported once.
    pub(crate) fn load_impulses(&mut self, plugins: &[Plugin]) -> Vec<String> {
        let problems = self.load_samples();
        self.check_impulses(plugins, problems)
    }

    /// [`Session::load_impulses`] for an effect just added, reading its own files alone: the rest of
    /// the project's missing files are neither tried again nor reported.
    pub(crate) fn load_added(&mut self, plugin: &Plugin) -> Vec<String> {
        let problems = self.load_files(std::iter::once(plugin));
        self.check_impulses(std::slice::from_ref(plugin), problems)
    }

    /// `problems`, with the warnings for the impulse responses of `plugins` that cannot be played.
    fn check_impulses(&mut self, plugins: &[Plugin], mut problems: Vec<String>) -> Vec<String> {
        let rate = self.with_renderer(|r| r.sample_rate()) as u32;
        for path in plugins.iter().filter(|p| p.kind == PluginKind::Convolution).flat_map(Plugin::files) {
            let told = format!("{path}: ");
            let why = self.bank.get(path).and_then(|audio| {
                loopcraft_audio::unplayable_impulse(audio)
                    .or_else(|| loopcraft_audio::impulse_rate_problem(audio.sample_rate, rate).map(|why| format!("{why}; the synthesised space plays")))
            });
            if let Some(why) = why
                && !problems.iter().any(|p| p.starts_with(&told))
            {
                problems.push(format!("{told}{why}"));
            }
        }
        problems
    }

    /// Registers decoded audio under `name` (the web app and tests have no file system).
    pub fn add_sample(&mut self, name: &str, buf: AudioBuffer) {
        self.add_marked_sample(name, buf, Vec::new());
    }

    /// [`Session::add_sample`] with the frames marked in the audio (a WAV file's cue points),
    /// where a Slicer in Markers mode cuts it.
    pub fn add_marked_sample(&mut self, name: &str, buf: AudioBuffer, mut markers: Vec<usize>) {
        let bank = Arc::make_mut(&mut self.bank);
        // The Slicer cuts at the transients: they are found here, once, not while notes play.
        bank.onsets.insert(name.to_string(), loopcraft_dsp::onsets(&buf).into());
        markers.sort_unstable();
        markers.dedup();
        if markers.is_empty() {
            bank.markers.remove(name);
        } else {
            bank.markers.insert(name.to_string(), markers.into());
        }
        bank.insert(name.to_string(), Arc::new(buf));
        *self.sample_revisions.entry(name.to_string()).or_default() += 1;
    }

    pub fn sample(&self, name: &str) -> Option<&Arc<AudioBuffer>> {
        self.bank.get(name)
    }

    /// The revision of the sample `name`: it changes each time audio is registered under the name
    /// ([`Session::add_sample`]), so a picture of the sample is redrawn only when the sample
    /// changes. 0 for a name with no audio.
    pub fn sample_revision(&self, name: &str) -> u64 {
        self.sample_revisions.get(name).copied().unwrap_or(0)
    }

    /// Registers a parsed SoundFont under `name`, as [`Session::add_sample`] does audio.
    pub fn add_soundfont(&mut self, name: &str, font: SoundFont) {
        Arc::make_mut(&mut self.bank).fonts.insert(name.to_string(), Arc::new(font));
    }

    /// Drops what the bank holds of each file in `paths`, so the next load reads it again, and the
    /// audio editor's edits of any of them: a file written where one was read before (a package
    /// unpacked into a folder that was removed and freed its name) must not play, or be edited
    /// from, what was read then.
    pub(crate) fn forget_files(&mut self, paths: &[String]) {
        audioedit::forget_files(self, paths);
        let held = |bank: &SampleBank, path: &String| bank.contains_key(path) || bank.fonts.contains_key(path);
        if !paths.iter().any(|path| held(&self.bank, path)) {
            return;
        }
        let bank = Arc::make_mut(&mut self.bank);
        for path in paths {
            let (audio, font) = (bank.remove(path), bank.fonts.remove(path));
            bank.onsets.remove(path);
            bank.markers.remove(path);
            if audio.is_some() || font.is_some() {
                // A picture of the old audio is redrawn even if the new file does not load.
                *self.sample_revisions.entry(path.clone()).or_default() += 1;
            }
        }
    }

    /// Reads those of `files` the bank holds again, as they are now: one written over since it was
    /// read (a sample replaced, or edited in another program) must not play the audio read then,
    /// and [`Session::forget_files`] drops what was read of it. One that reads as before is left
    /// as it is, with the audio editor's work on it. One that has gone, or goes while it is read,
    /// keeps playing what was read of it.
    pub(crate) fn reread_files<'a>(&mut self, files: impl Iterator<Item = &'a String>) {
        for path in files.collect::<std::collections::BTreeSet<_>>() {
            let (audio, font) = (self.bank.get(path).cloned(), self.bank.fonts.contains_key(path));
            if audio.is_none() && !font {
                continue;
            }
            let ext = std::path::Path::new(path).extension().and_then(|e| e.to_str()).map(str::to_ascii_lowercase);
            let read = audio.as_ref().map(|_| crate::read_audio(path, ext.as_deref()));
            let parse = |bytes: Vec<u8>| loopcraft_audiofile::parse_sf2(&bytes).map_err(|e| e.to_string());
            let read_font = font.then(|| crate::read_file(path).map_err(|e| e.to_string()).and_then(parse));
            let failed = matches!(read, Some(Err(_))) || matches!(read_font, Some(Err(_)));
            if failed && !std::path::Path::new(path).is_file() {
                continue;
            }
            let held_markers = self.bank.markers.get(path).map_or(&[][..], |m| &m[..]);
            let same = !font
                && matches!((&read, &audio), (Some(Ok((buf, markers))), Some(held)) if **held == *buf && {
                    let mut markers = markers.clone();
                    markers.sort_unstable();
                    markers.dedup();
                    markers == held_markers
                });
            if same {
                continue;
            }
            // (One that cannot be read now is dropped, so the load says why.)
            self.forget_files(std::slice::from_ref(path));
            if let Some(Ok((buf, markers))) = read {
                self.add_marked_sample(path, buf, markers);
            }
            if let Some(Ok(font)) = read_font {
                self.add_soundfont(path, font);
            }
        }
    }

    pub fn soundfont(&self, name: &str) -> Option<&Arc<SoundFont>> {
        self.bank.fonts.get(name)
    }

    /// The decoded audio and SoundFonts the project plays, as the renderer has them.
    pub fn bank(&self) -> Arc<SampleBank> {
        self.bank.clone()
    }

    pub fn can_undo(&self) -> bool {
        !self.undo.is_empty()
    }

    /// What can be undone (oldest first) and redone (next first), by command label.
    pub fn history(&self) -> (Vec<&'static str>, Vec<&'static str>) {
        (self.undo.iter().map(|e| e.1).collect(), self.redo.iter().rev().map(|e| e.1).collect())
    }

    pub fn can_redo(&self) -> bool {
        !self.redo.is_empty()
    }

    /// The selected mixer tracks, ascending: those selected together while the selected insert is
    /// one of them, else the selected insert alone.
    pub fn inserts(&self) -> Vec<usize> {
        if self.together.contains(&self.insert) { self.together.clone() } else { vec![self.insert] }
    }

    /// Counts the times the mixer tracks may have been renumbered (see [`Session::together`]): a UI
    /// that keeps something by a track's place forgets it when this changes.
    pub fn mixer_edits(&self) -> u64 {
        self.mixer_edits
    }

    /// The mixer tracks went from `before` to the project now by the command `id`: when they may
    /// have been renumbered, those selected together are other tracks now, and the selection ends.
    fn renumbered(&mut self, before: &Project, id: &str) {
        if id == "mixer.moveInsert" || before.mixer.len() != self.project.mixer.len() {
            self.together.clear();
            self.mixer_edits = self.mixer_edits.wrapping_add(1);
        }
    }

    pub(crate) fn step_history(&mut self, back: bool) -> bool {
        let from = if back { &mut self.undo } else { &mut self.redo };
        let Some((mut p, label, moves_tracks, ids)) = from.pop() else { return false };
        // The focus is an index: it follows its channel to where the step leaves it.
        let focus = self.project.channels.get(self.channel).map(|c| c.id);
        self.channel = p.channels.iter().position(|c| Some(c.id) == focus).unwrap_or(self.channel);
        // The armed track is an index too, but a step that put tracks elsewhere does not say
        // where: a take must not land on a track that was not armed. Stepping over it puts tracks
        // elsewhere again, which a command that undoes or redoes it is told by the count.
        if moves_tracks {
            self.view.arrange.armed = None;
            self.track_edits = self.track_edits.wrapping_add(1);
        }
        self.controllers.retain_waiting(|target| routing::same_target(&self.project, &p, target));
        let (left, mut was) = (self.project.clone(), self.project.clone());
        hosting::let_go(self, &left, Some(&mut was), &p);
        hosting::carry_states(&self.project, &mut p);
        self.project = p;
        let to = if back { &mut self.redo } else { &mut self.undo };
        to.push((was, label, moves_tracks, std::mem::replace(&mut self.pattern_ids, ids)));
        self.last_drag = None;
        self.scripts.stepped = self.scripts.stepped.wrapping_add(1);
        // The step may hold any number of mixer track moves (a script's), and tracks alike look the
        // same in either order: the tracks selected together may be others now.
        self.together.clear();
        self.mixer_edits = self.mixer_edits.wrapping_add(1);
        // A step can also swap identical patterns and remap their clips.
        self.view.arrange.pattern_picks = None;
        self.dirty = true;
        midiio::forget_places(self);
        self.live.follow_patterns(&|_| None);
        // What a control was last written at may be what the step takes back: nothing holds it on.
        self.live.automation.end();
        true
    }

    /// Replaces the project (new, open): clears history and stops playback. Returns what had to be
    /// repaired in it and which of its samples did not load.
    pub(crate) fn replace_project(&mut self, mut project: Project, path: Option<String>) -> Vec<String> {
        // Whatever the project came from, it is held to what the commands keep true of it.
        let mut warnings = project.sanitise();
        autoedit::restore_placement_modes(&mut project);
        self.perform = perform::State::default();
        self.live.start = 0.0;
        self.with_renderer(|r| {
            r.perform(false, 0.0);
            r.start = 0.0;
            r.stop();
        });
        self.cancel_placing_jobs();
        self.metronome_insert = None;
        self.monitor_insert = None;
        // Its installed plugins are its own, not the running ones of the project it replaces.
        let project = adopted(project);
        // Those of the project it replaces go: only a script running, should it fail, has a use for
        // their settings, as it goes back to that project.
        if !self.scripts.bases.is_empty() {
            hosting::let_go(self, &self.project.clone(), None, &project);
        }
        self.project = project;
        self.saved_mixer = self.project.mixer.iter().map(|t| t.instance).collect();
        self.pattern_ids = Arc::default();
        self.view.composer.render = None;
        self.undo.clear();
        self.redo.clear();
        self.path = path;
        self.dirty = false;
        // The work it replaces was saved or discarded: its recovery copy goes with it.
        self.clear_autosave();
        self.controllers.forget();
        (self.pattern, self.channel, self.insert, self.song_mode, self.loop_range) = (0, 0, 0, false, None);
        self.together.clear();
        self.mixer_edits = self.mixer_edits.wrapping_add(1);
        // The tool in hand is the user's, not the project's.
        self.view.arrange = self.view.arrange.kept();
        self.view.rack = steps::State::default();
        self.live.retain_channels(&[]);
        midiio::forget_places(self);
        self.live.follow_patterns(&|_| None);
        autoedit::forget(self);
        // Its reverbs' impulse responses are checked whether they are read now or were in the bank.
        let reverbs: Vec<Plugin> = self.project.plugins().filter(|p| p.kind == PluginKind::Convolution).cloned().collect();
        warnings.extend(self.load_impulses(&reverbs));
        warnings
    }

    /// Apply the host's command policy, including to nested commands in scripts.
    pub fn with_command_guard(mut self, guard: impl Fn(&str, &Value) -> Result<()> + Send + Sync + 'static) -> Self {
        self.command_guard = Some(Box::new(guard));
        self
    }

    /// Holds the files a named preset reads to `roots`.
    pub fn with_read_roots(mut self, roots: Roots) -> Self {
        self.read_roots = Some(roots);
        self
    }

    /// Runs a command by id. A failed command leaves the project untouched. Pass `"drag": "<key>"`
    /// in `params` to merge a continuous gesture (a knob drag) into one undo step.
    pub fn execute(&mut self, id: &str, params: &Value) -> Result<Value> {
        if let Some(check) = &self.command_guard {
            check(id, params)?;
        }
        let result = self.run(id, params);
        if result.is_ok() {
            controllers::tweaked(self, id, params);
        }
        views::record(&mut self.log, id, params, result.as_ref().err());
        scripts::capture(self, id, params, result.is_ok());
        result
    }

    /// The pitch wheel of the selected channel is held at `amount` as a key is about to end the wait
    /// for input: the key starts at the pitch the take it opens will hold, if the wheel is recorded.
    pub fn expect_wheel(&mut self, amount: f32) {
        autoedit::expect_wheel(self, amount);
    }

    /// The project as the gesture in progress found it, the start of its undo step, when command `id` with `params`
    /// carries that gesture on.
    pub(crate) fn gesture_base(&self, id: &str, params: &Value) -> Option<&Arc<Project>> {
        let key = gesture_key(id, params)?;
        self.undo.last().filter(|_| self.last_drag.as_ref() == Some(&key)).map(|(began, ..)| began)
    }

    fn run(&mut self, id: &str, params: &Value) -> Result<Value> {
        let cmd = COMMANDS.iter().find(|c| c.id == id).ok_or_else(|| Error::UnknownCommand(id.to_string()))?;
        // A save keeps the plugins' own state in the open project too, before the snapshot the
        // command is compared with: what is saved is no edit, but later undo steps, copies and
        // saves start from it.
        let mut unstored = self.project.clone();
        let too_large = if commands::saves(self, id, params) { hosting::store_states(self) } else { Vec::new() };
        let (mut before, selected, armed) = (self.project.clone(), (self.pattern, self.channel, self.insert), self.view.arrange.armed);
        patterns::identify_appended(self);
        let pattern_ids = self.pattern_ids.clone();
        let track_edits = self.track_edits;
        let drag = gesture_key(id, params);
        // A gesture-relative command applies its totals to the project as the gesture found it: a total clamps once.
        let mut from_base = false;
        if cmd.from_gesture_base
            && cmd.history
            && let Some(began) = self.gesture_base(id, params).cloned()
        {
            self.project = began;
            from_base = true;
        }
        autoedit::leaving(self, id, params);
        let result = (cmd.run)(self, params);
        if result.is_err() {
            // What it let go of comes back as it was.
            self.unkept.clear();
            // A script that failed may have let go of installed plugins, which load again: it put
            // the project back with the settings they had. The gesture's start holds older ones,
            // and a save that failed left the project it stored, which goes back too.
            if !from_base && !Arc::ptr_eq(&before, &self.project) {
                hosting::carry_states(&self.project, &mut unstored);
            }
            // The selection and the armed track go back with the project: they may name what the
            // command made or moved before it failed. A save that failed stored nothing either.
            (self.project, (self.pattern, self.channel, self.insert), self.view.arrange.armed) = (unstored, selected, armed);
            self.pattern_ids = pattern_ids;
            return result;
        }
        // A script running starts its one step from what was saved too, the states it loaded aside.
        // It is carried into each script's start as it happens: nothing is kept per save.
        if !Arc::ptr_eq(&unstored, &before) {
            for base in &mut self.scripts.bases {
                hosting::carry_stored(&unstored, &before, Arc::make_mut(base));
            }
        }
        // A gesture under way goes on from the project as it began, but with what was just saved.
        if !Arc::ptr_eq(&unstored, &before)
            && self.last_drag.is_some()
            && let Some((began, ..)) = self.undo.last_mut()
        {
            let was = began.clone();
            hosting::copy_states(&before, Arc::make_mut(began));
            self.live.take_begins_at(&was, began);
        }
        // A parameter moved while automation is recorded writes its curve too: the whole pass is one step.
        let (pass, failed) = autoedit::follow(self, id, params, &before);
        if !Arc::ptr_eq(&before, &self.project) {
            prune(&mut self.project);
            midiio::follow_channel(self);
            self.renumbered(&before, id);
            // Before the check below, which takes an edit that left the project as it was for none.
            pianoroll::follow(self);
        }
        // A command that took the project to edit and left it as it was has changed nothing: no
        // undo step, no unsaved work. (The whole project is compared, but only after the copy the
        // edit made of it anyway, and only as far as the first difference.) Effects that are the
        // same but not the same ones (a paste over its like, a copy moved past its original) are
        // a change: the renderer tells them apart. So is a track that took the armed one elsewhere
        // among tracks like it: an undo of the step disarms.
        if !Arc::ptr_eq(&before, &self.project) && same_project(&before, &self.project) && self.view.arrange.armed == armed && self.pattern_ids == pattern_ids {
            self.project = before.clone();
        }
        if !Arc::ptr_eq(&before, &self.project) {
            let (rack, mixer) = shown_in_panels(&before, &self.project);
            self.revision += 1;
            if rack {
                self.rack_revision = self.revision;
            }
            if mixer {
                self.mixer_revision = self.revision;
            }
            // A recorded pass is one undo step even for linked controller moves.
            if cmd.history || pass.is_some() {
                let drag = pass.or(drag);
                if drag.is_none() || drag != self.last_drag {
                    let (left, now) = (before.clone(), self.project.clone());
                    hosting::let_go(self, &left, Some(&mut before), &now);
                    if drag.is_some() && drag.as_deref() == self.live.take_key() {
                        self.live.take_began(&before);
                    }
                    self.undo.push((before, cmd.label, self.track_edits != track_edits, pattern_ids));
                    if self.undo.len() > UNDO_LIMIT {
                        self.undo.remove(0);
                    }
                    self.last_drag = drag;
                } else {
                    // A plugin the gesture lets go of later leaves its settings in its step too,
                    // and one it put in on the way (not in the step) in each script's start.
                    if let Some(mut began) = self.undo.pop() {
                        let now = self.project.clone();
                        hosting::let_go(self, &before, Some(&mut began.0), &now);
                        self.undo.push(began);
                    }
                    if self.undo.last().is_some_and(|(began, _, _, ids)| same_project(began, &self.project) && ids == &self.pattern_ids) {
                        // The gesture is back where it began: its step would undo nothing. What it
                        // does next starts a step again.
                        self.undo.pop();
                        self.last_drag = None;
                    }
                }
                self.redo.clear();
                self.dirty = true;
            }
        }
        self.sync();
        // A plugin whose state is too large to keep is named: the file has the one it was last saved with.
        let failed = failed.into_iter().chain(hosting::too_large_warnings(&self.project, &too_large, "file")).chain(std::mem::take(&mut self.unkept)).collect();
        result.map(|value| with_warnings(value, failed))
    }

    /// The engine half of the control protocol (`engine.execute`, `engine.executeWithin`,
    /// `engine.commands`, `engine.inspect`), shared by the running app and the headless MCP server. `None` when
    /// `method` isn't an engine method.
    pub fn control(&mut self, method: &str, p: &Value) -> Option<std::result::Result<Value, String>> {
        // A host with no frames of its own (the headless MCP server) carries its jobs on here.
        self.poll_jobs();
        Some(match method {
            "engine.execute" => self.execute_request(p),
            // The bridge's `engine.execute` for a command that names a preset, which this process
            // looks up and reads: an app that does not know the method refuses, rather than reads unchecked.
            "engine.executeWithin" => self.execute_within(p),
            "engine.commands" => Ok(COMMANDS
                .iter()
                .map(|c| json!({"id": c.id, "label": c.label, "menu": c.menu, "shortcut": prefs::shortcut_of(c.id), "scope": c.scope, "params": c.params}))
                .collect()),
            "engine.inspect" => Ok(self.inspect()),
            _ => return None,
        })
    }

    fn execute_request(&mut self, p: &Value) -> std::result::Result<Value, String> {
        let command = p.get("command").and_then(Value::as_str).ok_or("'command' is required")?;
        self.execute(command, p.get("params").unwrap_or(&json!({}))).map_err(|e| e.to_string())
    }

    /// [`Session::execute_request`] with the request's `read_roots` in force while it runs.
    fn execute_within(&mut self, p: &Value) -> std::result::Result<Value, String> {
        let folders = p.get("read_roots").and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_str);
        let folders: Vec<std::path::PathBuf> = folders.map(Into::into).collect();
        if folders.is_empty() {
            return Err("'read_roots' is required".into());
        }
        let roots = Roots::new(&folders, &[]).map_err(|e| e.to_string())?;
        let own = self.read_roots.replace(roots);
        let reply = self.execute_request(p);
        self.read_roots = own;
        reply
    }

    /// Why a requested half speed is temporarily inactive, if it is.
    pub fn half_speed_suspended(&self) -> Option<&'static str> {
        (self.half_speed && self.live.armed && self.record_audio && self.song_mode).then_some("Audio recording is armed in Song mode")
    }

    /// Whether the transport currently plays at half speed.
    pub fn half_speed_active(&self) -> bool {
        self.half_speed && self.half_speed_suspended().is_none()
    }

    /// Everything an agent needs to verify its work without a screenshot.
    pub fn inspect(&self) -> Value {
        // Room for the meters and the scope is made here, not while the renderer is held.
        let mut heard = Snapshot { peaks: Vec::with_capacity(self.project.mixer.len().max(1)), scope: Vec::with_capacity(128), ..Snapshot::default() };
        self.with_renderer(|r| r.snapshot(&mut heard));
        let Snapshot { playing, tick: pos, peaks, lanes, load, voices, .. } = heard;
        json!({
            "project": &*self.project,
            "selection": {"pattern": self.pattern, "channel": self.channel, "insert": self.insert, "inserts": self.inserts()},
            "transport": {"playing": playing, "tick": pos, "mode": if self.song_mode { "song" } else { "pattern" }, "loop": self.looped(pos).map(|(start, end)| json!({"start": start, "end": end})), "metronome": self.metronome, "half_speed": self.half_speed, "half_speed_active": self.half_speed_active(), "half_speed_suspended": self.half_speed_suspended(), "typing_keyboard": self.typing_keyboard, "song_ticks": self.project.song_len(), "song_secs": loopcraft_audio::song_secs(&self.project, f64::from(self.project.song_len())), "pattern_ticks": self.project.pattern_len(self.pattern)},
            "options": self.options(),
            "controllers": &self.controllers,
            "view": &self.view,
            "file": {"path": &self.path, "dirty": self.dirty, "can_undo": self.can_undo(), "can_redo": self.can_redo(), "revision": self.revision},
            "meters": peaks,
            "monitor": {"load": load.average, "peak": load.peak, "memory_mb": memory_mb(), "dropouts": load.dropouts(), "voices": voices},
            "jobs": self.jobs(),
            "perform": perform::inspect(self, &lanes),
        })
    }
}

/// The memory the app holds (its resident set) in MB, where the standard library can read it:
/// Linux and Android (`/proc/self/status`). `None` elsewhere: those ask for a system call, which
/// takes `unsafe` code or another dependency.
pub fn memory_mb() -> Option<f64> {
    let status = std::fs::read_to_string("/proc/self/status").ok()?;
    let kb: f64 = status.lines().find_map(|line| line.strip_prefix("VmRSS:"))?.trim().trim_end_matches("kB").trim().parse().ok()?;
    Some(kb / 1024.0)
}

#[cfg(test)]
mod bench;
#[cfg(test)]
mod tests;
#[cfg(test)]
mod tests_audioedit;
#[cfg(test)]
mod tests_extras;
#[cfg(test)]
mod tests_jobs;
#[cfg(test)]
mod tests_realtime;
