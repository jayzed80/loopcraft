//! Preferences: what LoopCraft remembers between runs (theme, options, audio and MIDI devices,
//! keyboard shortcuts, UI scale), kept as JSON in the user's data folder, and the commands that read, change and reset them.
//!
//! The theme and the on/off options live in the [`Session`]; the rest has no place there (it
//! belongs to the machine, not to a session), so it is kept here, process-wide, the way the
//! browser's folder list is. Hosts watch [`revision`] to learn that something changed.

use std::collections::{BTreeMap, BTreeSet};

use loopcraft_audio::ClickSound;
use loopcraft_project::{PITCH_BEND, Project, Target};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::commands::{Command, cmd, flag, index, missing, no_history, text};
use crate::controllers::{GlobalLink, Switches};
use crate::recopts::RecordOptions;
use crate::scope::Scoped;
use crate::{COMMANDS as ALL, Error, Result, Roots, Session, Theme, autosave, bounce, gridkeys, views, workspace};

pub const COMMANDS: &[Command] = &[
    cmd("options.get", "Read the preferences", "", "", "", |s, _| Ok(json!(s.prefs()))),
    cmd(
        "options.set",
        "Change preferences",
        "",
        "",
        "any of: theme (charcoal|dark|light), layout (tiled|windows), metronome, metronome_sound (beep|wood|cowbell|tick: the click of the metronome and the count-in), typing_keyboard, record_audio, precount, precount_bars (1–4), start_on_input, blend_notes, loop_record, record_steps, step_edit, \
         auto_scroll, smooth_scroll, record_automation, punch, remember_start, output_device, input_device ('' = system default), \
         input_channel (the first input channel recorded, counted from 0), input_stereo (it and the next one, as a stereo pair), \
         mono_files (one channel is kept as a mono file), record_offset_ms (-500–500: takes are moved this much earlier on top of the reported latency), \
         record_bits (16|24|32: kept takes are written as 16- or 24-bit integer or 32-bit float WAV files), \
         monitor_track (the mixer track Options > Monitor input plays through; 0 = master), \
         metronome_track (0 = direct output, -1 = master, positive = mixer insert), \
         buffer_size (frames, 0 = device default), sample_rate (Hz, 0 = device default), ui_scale (0.5–2.5; null = the system's text scale), autosave_secs (5–3600), default_tempo (10–522), \
         midi_inputs (names of the MIDI input ports to listen to), midi_velocity (see options.velocity), midi_output_port ('' = none), midi_rack_preview (1–16: the MIDI channel whose keys play the channel rack's rows in turn from C4 (48); 0 = none), midi_remote, midi_output, midi_sync, midi_clock_in, midi_timecode, timecode_fps (24|25|30), global_links (controller links of every project: see controller.link), shortcuts, script_shortcuts (see options.shortcut), hidden_toolbars (see view.toolbars), \n         backups_keep (0–100), backup_folder ('' = in the user data folder), favorite_plugins, hidden_plugins (plugin ids), plugin_folders (folders looked through for installed plugins), favorite_installed, hidden_installed (keys of installed plugins: see plugin.installed), \n         background (shade|solid|grid), background_tone (desk|panel|well|deep|accent|mint), groups, \n         recent_projects (paths, newest first: see file.recent), reopen_last (open the newest of them on start), \n         show_welcome (the welcome window on start, when no project opens), \n         always_piano_roll (a double-click on a pattern opens the piano roll even when the pattern is only steps), \n         piano_roll_at_click (a double-click on a pattern clip opens the piano roll at the pattern's bar under the pointer, else at its first bar), \n         position_in_time (the toolbar's song position shows minutes:seconds:centiseconds, else bar:step:tick), \n         high_contrast, reduce_motion (Settings > General: stronger lettering and outlines; no fades, easing or smooth scrolling; null = as the system's own setting says)",
        set,
    ),
    no_history(cmd(
        "file.recent",
        "Recent projects",
        "",
        "",
        "index? (opens that one; one whose file is gone is taken off the list), clear? (empties the list); with neither, lists them newest first",
        recent,
    )),
    // The projects worked on are no setting: the list of recent ones stays.
    cmd("options.reset", "Reset preferences to defaults", "", "", "", |s, _| {
        let prefs = Prefs { recent_projects: recent_projects(), ..Prefs::default() };
        may_change(s, &prefs)?;
        s.metronome_insert = None;
        s.monitor_insert = None;
        commit(s, prefs)
    }),
    cmd(
        "options.shortcut",
        "Change a keyboard shortcut",
        "",
        "",
        "command (its id) | script (one of yours, by name: see script.list), shortcut? (like Ctrl+Shift+K, keys by their egui names; '' = none; \
         left out = the command's own, and none for a script). A combination another command or script had is taken from it: unbound and unbound_scripts name them",
        shortcut,
    ),
    cmd("options.resetShortcuts", "Reset keyboard shortcuts", "", "", "", |s, _| {
        let prefs = Prefs { shortcuts: BTreeMap::new(), script_shortcuts: BTreeMap::new(), ..s.prefs() };
        commit(s, prefs)
    }),
    cmd(
        "options.velocity",
        "MIDI input velocity curve",
        "",
        "",
        "port (a MIDI input port's name), curve? (linear|soft|hard|fixed|custom), amount? (0–1: how far soft or hard bends; the velocity fixed plays at), \
         points? ([[struck, played], …] MIDI velocities 0–127 that custom runs through in straight lines, from [0, 0] to [127, 127]; at most 16, one per struck velocity; \
         given alone, they make the curve custom)",
        velocity,
    ),
    cmd("options.midi", "MIDI settings", "Options/MIDI settings", "", "", |s, _| open(s, Tab::Midi)),
    cmd("options.audio", "Audio settings", "Options/Audio settings", "", "", |s, _| open(s, Tab::Audio)),
    cmd("options.general", "General settings", "Options/General settings", "", "", |s, _| open(s, Tab::General)),
    cmd("options.theme", "Theme settings", "Options/Theme settings", "", "theme? (charcoal|dark|light: also switches to it)", |s, p| {
        if let Some(theme) = text(p, "theme") {
            set(s, &json!({"theme": theme}))?;
        }
        open(s, Tab::Theme)
    }),
    cmd("options.keyboard", "Keyboard shortcuts", "Options/Keyboard shortcuts", "", "", |s, _| open(s, Tab::Keyboard)),
    cmd("options.nextTheme", "Next theme", "Options/Next theme", "", "", |s, _| {
        let theme = s.view.theme.next();
        set(s, &json!({"theme": theme}))?;
        Ok(json!({"theme": theme}))
    }),
];

/// What the preferences file says of its own shape. Before 2 there was another default theme:
/// a file from then starts on Charcoal once; before 3 the desk was laid out as windows by
/// default: a file from then starts tiled once. Before 4 interface scale, high contrast and reduce
/// motion could not follow the system, and every file written named them: one from then that has
/// them as they came (100%, off, off) follows the system for each, since nothing in it tells a
/// value chosen from one left alone; one set otherwise holds. After that the user's choice holds
/// again. Before 5 Find next empty had no keys of its own (F4 and Ctrl+F4 since): a command or
/// script the user bound to one of them keeps it, and Find next empty goes without. Version 6
/// likewise preserves existing assignments when Quantize clips gains Shift+Q, as does version 7 when
/// Render to audio file gains Shift+Alt+R.
pub const PREFS_VERSION: u32 = 7;

/// A page of the settings window.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Tab {
    Audio,
    Midi,
    General,
    Keyboard,
    Theme,
}

impl Tab {
    pub const ALL: [Tab; 5] = [Tab::Audio, Tab::Midi, Tab::General, Tab::Keyboard, Tab::Theme];

    /// The tab's name in ids: `options.<id>` opens it.
    pub fn id(self) -> &'static str {
        match self {
            Tab::Audio => "audio",
            Tab::Midi => "midi",
            Tab::Keyboard => "keyboard",
            Tab::General => "general",
            Tab::Theme => "theme",
        }
    }
}

fn open(s: &mut Session, tab: Tab) -> Result<Value> {
    s.view.settings = Some(tab);
    Ok(json!({"settings": tab, "theme": s.view.theme}))
}

/// Everything remembered between runs. Missing fields take their defaults and unknown ones are
/// ignored, so files from older and newer versions both load.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Prefs {
    /// [`PREFS_VERSION`] of the file; one that has none is from before 1.
    #[serde(default)]
    pub version: u32,
    pub theme: Theme,
    /// How the workspace windows are laid out (`view.layout`).
    pub layout: views::Layout,
    pub metronome: bool,
    /// What the metronome and the count-in click with.
    pub metronome_sound: ClickSound,
    pub typing_keyboard: bool,
    /// With Record armed, Play also captures the audio input.
    pub record_audio: bool,
    /// The recording switches of the Options menu.
    #[serde(flatten)]
    pub record: RecordOptions,
    /// Device names as the system reports them; empty is the system default.
    pub output_device: String,
    pub input_device: String,
    /// Requested output buffer in frames; 0 leaves it to the device.
    pub buffer_size: u32,
    /// Requested output rate in Hz; 0 leaves it to the device.
    pub sample_rate: u32,
    /// The first channel of the input device that is recorded (from 0), and whether the next one
    /// is recorded with it as a stereo pair.
    pub input_channel: u32,
    pub input_stereo: bool,
    /// A take of one channel is kept as a mono file (off: as a stereo file, the same on both sides).
    pub mono_files: bool,
    /// Milliseconds a take is moved earlier on top of the latency the devices report, for
    /// interfaces that misreport it (negative: later).
    pub record_offset_ms: f64,
    /// What a kept take is written in: 16- or 24-bit integer PCM, or 32-bit float (one of
    /// [`RECORD_BITS`]). The device records at its own depth either way.
    pub record_bits: u32,
    /// The mixer track the monitored input plays through; 0 is the master.
    pub monitor_track: u32,
    /// Click destination: 0 keeps direct output, -1 selects the master, positive values select an insert.
    pub metronome_track: i32,
    /// The size of everything on screen; `None` follows the system's text scale.
    pub ui_scale: Option<f64>,
    /// Seconds between recovery copies of unsaved work.
    pub autosave_secs: u32,
    /// Tempo of new projects.
    pub default_tempo: f64,
    /// The MIDI input ports that are listened to, by name. One that is not connected just waits.
    pub midi_inputs: BTreeSet<String>,
    /// How the notes of each MIDI input port are struck, by port name; one not named is linear.
    pub midi_velocity: BTreeMap<String, Velocity>,
    /// The MIDI output port notes and clock are sent to, by name; empty is none.
    pub midi_output_port: String,
    /// The MIDI channel, 1–16, whose keys play the channel rack's rows in turn from
    /// [`RACK_PREVIEW_KEY`] up, each at its own pitch; 0 is none.
    pub midi_rack_preview: u8,
    /// MIDI remote control, output, master sync, external clock and time code (the Options menu's switches).
    #[serde(flatten)]
    pub controllers: Switches,
    /// Controller links that work in every project (`controller.link` with `global`): one whose
    /// target the open project lacks is skipped, and the project's own link on the same
    /// controller wins.
    pub global_links: Vec<GlobalLink>,
    /// Keyboard shortcuts that differ from the commands' own: command id to shortcut; empty is none.
    pub shortcuts: BTreeMap<String, String>,
    /// Keyboard shortcuts of the user's scripts (Tools ▸ Scripts): script name to shortcut. A
    /// script has none of its own, so only the bound ones are kept.
    pub script_shortcuts: BTreeMap<String, String>,
    /// The toolbar groups that are not shown, by id (see [`views::TOOLBARS`]).
    pub hidden_toolbars: BTreeSet<String>,
    /// Backups, the plugins on offer, the desk and clip groups.
    #[serde(flatten)]
    pub workspace: workspace::Options,
    /// The projects last opened or saved, newest first (File ▸ Recent).
    pub recent_projects: Vec<String>,
    /// The newest of them opens when LoopCraft starts.
    pub reopen_last: bool,
    /// The welcome window shows when LoopCraft starts on no project.
    pub show_welcome: bool,
    /// A double-click on a pattern opens it in the piano roll even when it is only steps, which
    /// otherwise open in the channel rack.
    pub always_piano_roll: bool,
    /// A double-click on a pattern clip opens the piano roll at the pattern's bar under the pointer
    /// (counting the clip's trimmed start), instead of at the pattern's first bar.
    pub piano_roll_at_click: bool,
    /// The toolbar's song position shows real time, minutes:seconds:centiseconds, instead of
    /// bar:step:tick.
    pub position_in_time: bool,
    /// Lettering and the outlines of controls stand out more from what they are on; `None`
    /// follows the system's high-contrast setting.
    pub high_contrast: Option<bool>,
    /// Nothing fades, eases or scrolls smoothly; `None` follows the system's reduced-motion setting.
    pub reduce_motion: Option<bool>,
}

impl Default for Prefs {
    fn default() -> Self {
        Prefs {
            version: PREFS_VERSION,
            theme: Theme::default(),
            layout: views::Layout::default(),
            metronome: false,
            metronome_sound: ClickSound::default(),
            typing_keyboard: true,
            record_audio: false,
            record: RecordOptions::default(),
            output_device: String::new(),
            input_device: String::new(),
            buffer_size: 0,
            sample_rate: 0,
            input_channel: 0,
            input_stereo: true,
            mono_files: true,
            record_offset_ms: 0.0,
            record_bits: 24,
            monitor_track: 0,
            metronome_track: 0,
            ui_scale: None,
            autosave_secs: 15,
            default_tempo: f64::from(Project::default().tempo),
            midi_inputs: BTreeSet::new(),
            midi_velocity: BTreeMap::new(),
            midi_output_port: String::new(),
            midi_rack_preview: 0,
            controllers: Switches::default(),
            global_links: Vec::new(),
            shortcuts: BTreeMap::new(),
            script_shortcuts: BTreeMap::new(),
            hidden_toolbars: BTreeSet::new(),
            workspace: workspace::Options::default(),
            recent_projects: Vec::new(),
            reopen_last: false,
            show_welcome: true,
            always_piano_roll: false,
            piano_roll_at_click: false,
            position_in_time: false,
            high_contrast: None,
            reduce_motion: None,
        }
    }
}

/// Most projects File ▸ Recent remembers, and the longest path it keeps.
pub const MAX_RECENT: usize = 10;
const MAX_PATH: usize = 1024;
/// Longest device name kept.
const MAX_NAME: usize = 256;
/// The last input channel that can be chosen, and the furthest a take can be moved, in milliseconds.
const MAX_INPUT_CHANNEL: u32 = 63;
pub const MAX_OFFSET_MS: f64 = 500.0;
/// The depths a kept take can be written in ([`Prefs::record_bits`]): 32 is float.
pub const RECORD_BITS: [u32; 3] = [16, 24, 32];
/// Most MIDI input ports remembered.
pub const MAX_PORTS: usize = 64;
const MODIFIERS: [&str; 3] = ["Ctrl", "Shift", "Alt"];

/// How hard the notes of a MIDI input port play, from how hard its keys are struck: what
/// [`Velocity::apply`] makes of a velocity, before the channel's own response to it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Velocity {
    pub curve: VelocityCurve,
    /// 0–1: how far a soft or hard curve bends, or the velocity a fixed one plays at.
    pub amount: f64,
    /// The `[struck, played]` MIDI velocities (0–127) a custom curve runs through in straight
    /// lines, by struck velocity, one point to a struck velocity; from 0 to the first and from the
    /// last to 127 it runs to `[0, 0]` and `[127, 127]`. Kept when another curve is chosen.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub points: Vec<[u8; 2]>,
}

/// Most points a custom velocity curve keeps.
pub const MAX_VELOCITY_POINTS: usize = 16;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum VelocityCurve {
    /// As struck.
    #[default]
    Linear,
    /// Light touches play louder.
    Soft,
    /// It takes a firmer strike to play loud.
    Hard,
    /// Every note at `amount`.
    Fixed,
    /// Through `points`.
    Custom,
}

impl Default for Velocity {
    fn default() -> Self {
        Velocity { curve: VelocityCurve::Linear, amount: 0.5, points: Vec::new() }
    }
}

impl Velocity {
    fn clamped(mut self) -> Self {
        self.amount = self.amount();
        // In order of struck velocity, the last given for one kept.
        let mut points = BTreeMap::new();
        for [x, y] in self.points {
            points.insert(x.min(127), y.min(127));
        }
        self.points = points.into_iter().take(MAX_VELOCITY_POINTS).map(|(x, y)| [x, y]).collect();
        self
    }

    fn amount(&self) -> f64 {
        if self.amount.is_finite() { self.amount.clamp(0.0, 1.0) } else { 0.5 }
    }

    /// The MIDI velocity (1–127) a key struck at `vel` plays at; 0, a key let go, stays 0.
    pub fn apply(&self, vel: u8) -> u8 {
        if vel == 0 {
            return 0;
        }
        let (x, amount) = (f64::from(vel.min(127)) / 127.0, self.amount());
        // Up to x^4 hard and x^(1/4) soft: at amount 0 both are linear.
        let y = match self.curve {
            VelocityCurve::Linear => x,
            VelocityCurve::Soft => x.powf(1.0 / (1.0 + 3.0 * amount)),
            VelocityCurve::Hard => x.powf(1.0 + 3.0 * amount),
            VelocityCurve::Fixed => amount,
            VelocityCurve::Custom => self.through(vel.min(127)) / 127.0,
        };
        (y * 127.0).round().clamp(1.0, 127.0) as u8
    }

    /// Where the custom curve is at the struck velocity `vel`, 0–127, between the points either side.
    fn through(&self, vel: u8) -> f64 {
        let below = self.points.iter().rev().find(|[x, _]| *x <= vel).unwrap_or(&[0, 0]);
        let above = self.points.iter().find(|[x, _]| *x >= vel).unwrap_or(&[127, 127]);
        let ([x0, y0], [x1, y1]) = (below.map(f64::from), above.map(f64::from));
        if x1 <= x0 { y0 } else { y0 + (y1 - y0) * (f64::from(vel) - x0) / (x1 - x0) }
    }
}

/// The key of the rack preview's MIDI channel that plays the first row: C4.
pub const RACK_PREVIEW_KEY: u8 = 48;

/// The MIDI channel (0..=15) whose keys play the channel rack's rows in turn, if one is set.
pub fn rack_preview_channel() -> Option<u8> {
    with(|prefs| prefs.midi_rack_preview.checked_sub(1))
}

/// The velocity curve of the MIDI input port `port`.
pub fn velocity_of(port: &str) -> Velocity {
    with(|prefs| prefs.midi_velocity.get(port).cloned().unwrap_or_default())
}

fn velocity(s: &mut Session, p: &Value) -> Result<Value> {
    let port = text(p, "port").ok_or_else(|| Error::BadParam("'port' (a MIDI input port's name) is required".into()))?;
    let mut prefs = s.prefs();
    let mut velocity = prefs.midi_velocity.get(port).cloned().unwrap_or_default();
    // Points given make the curve custom, unless a curve is named too.
    if let Some(points) = p.get("points") {
        velocity.points = serde_json::from_value(points.clone())
            .map_err(|_| Error::BadParam(format!("'points' is a list of [struck, played] velocities (0–127), not {points}")))?;
        velocity.curve = VelocityCurve::Custom;
    }
    if let Some(curve) = p.get("curve") {
        velocity.curve =
            serde_json::from_value(curve.clone()).map_err(|_| Error::BadParam(format!("{curve} is not a curve: linear, soft, hard, fixed or custom")))?;
    }
    if let Some(amount) = p.get("amount") {
        velocity.amount = amount.as_f64().ok_or_else(|| Error::BadParam(format!("'amount' is 0–1, not {amount}")))?;
    }
    prefs.midi_velocity.insert(port.to_string(), velocity);
    commit(s, prefs.clamped())
}

/// The keys a shortcut can end in, each by its one name: the names the desktop frontend gives its
/// keys (its tests hold this list to that keyboard's). A key the frontend knows by more than one
/// name (`S`, `s`, `KeyS`) is taken by this one alone, so two shortcuts are the same keys exactly
/// when they are spelled the same, and a conflict is found by comparing spellings.
pub const KEYS: &[&str] = &[
    "Down",
    "Left",
    "Right",
    "Up",
    "Escape",
    "Tab",
    "Backspace",
    "Enter",
    "Insert",
    "Delete",
    "Home",
    "End",
    "PageUp",
    "PageDown",
    "Copy",
    "Cut",
    "Paste",
    "Space",
    "Colon",
    "Comma",
    "Minus",
    "Period",
    "Plus",
    "Equals",
    "Semicolon",
    "OpenBracket",
    "CloseBracket",
    "OpenCurlyBracket",
    "CloseCurlyBracket",
    "Backtick",
    "Backslash",
    "Slash",
    "Pipe",
    "Questionmark",
    "Exclamationmark",
    "Quote",
    "0",
    "1",
    "2",
    "3",
    "4",
    "5",
    "6",
    "7",
    "8",
    "9",
    "NumpadEnter",
    "Numpad0",
    "Numpad1",
    "Numpad2",
    "Numpad3",
    "Numpad4",
    "Numpad5",
    "Numpad6",
    "Numpad7",
    "Numpad8",
    "Numpad9",
    "NumpadAdd",
    "NumpadSubtract",
    "NumpadMultiply",
    "NumpadDivide",
    "NumpadDecimal",
    "NumpadComma",
    "NumpadEqual",
    "A",
    "B",
    "C",
    "D",
    "E",
    "F",
    "G",
    "H",
    "I",
    "J",
    "K",
    "L",
    "M",
    "N",
    "O",
    "P",
    "Q",
    "R",
    "S",
    "T",
    "U",
    "V",
    "W",
    "X",
    "Y",
    "Z",
    "F1",
    "F2",
    "F3",
    "F4",
    "F5",
    "F6",
    "F7",
    "F8",
    "F9",
    "F10",
    "F11",
    "F12",
    "F13",
    "F14",
    "F15",
    "F16",
    "F17",
    "F18",
    "F19",
    "F20",
    "F21",
    "F22",
    "F23",
    "F24",
    "F25",
    "F26",
    "F27",
    "F28",
    "F29",
    "F30",
    "F31",
    "F32",
    "F33",
    "F34",
    "F35",
    "BrowserBack",
    "BrowserForward",
    "BrowserRefresh",
    "BrowserSearch",
    "BrowserHome",
    "BrowserFavorites",
    "BrowserStop",
    "MediaPlayPause",
    "MediaTrackNext",
    "MediaTrackPrevious",
    "MediaStop",
    "AudioVolumeMute",
    "AudioVolumeDown",
    "AudioVolumeUp",
    "LaunchMail",
    "LaunchApp1",
    "LaunchApp2",
    "ShiftLeft",
    "ShiftRight",
    "ControlLeft",
    "ControlRight",
    "AltLeft",
    "AltRight",
    "SuperLeft",
    "SuperRight",
    "IntlBackslash",
    "CapsLock",
    "NumLock",
    "ScrollLock",
    "PrintScreen",
    "Pause",
    "Menu",
    "Fn",
    "Eject",
    "Help",
    "Power",
    "Sleep",
    "Clear",
];

/// The other names the frontend knows keys by (beside a letter in lower case, `KeyA`, `Digit0`
/// and `Digit0`; see [`key_named`]), each with the one name in [`KEYS`] it stands for. Shortcuts
/// saved by earlier versions may use them: they are read as that key.
pub const KEY_ALIASES: &[(&str, &str)] = &[
    ("Esc", "Escape"),
    ("Return", "Enter"),
    ("Backquote", "Backtick"),
    ("Grave", "Backtick"),
    ("BracketLeft", "OpenBracket"),
    ("BracketRight", "CloseBracket"),
    ("Equal", "Equals"),
    ("ArrowDown", "Down"),
    ("ArrowUp", "Up"),
    ("ArrowLeft", "Left"),
    ("ArrowRight", "Right"),
    ("OSLeft", "SuperLeft"),
    ("OSRight", "SuperRight"),
    ("MetaLeft", "SuperLeft"),
    ("MetaRight", "SuperRight"),
];

/// The one name in [`KEYS`] of the key `name` names (by that name or another), if any.
pub fn key_named(name: &str) -> Option<&'static str> {
    let one = |name: &str| KEYS.iter().copied().find(|key| *key == name);
    if let Some(key) = one(name) {
        return Some(key);
    }
    if let Some(&(_, key)) = KEY_ALIASES.iter().find(|(alias, _)| *alias == name) {
        return Some(key);
    }
    let letter = name.strip_prefix("Key").unwrap_or(name);
    let digit = name.strip_prefix("Digit");
    match (letter.as_bytes(), digit.map(str::as_bytes)) {
        ([c], _) if c.is_ascii_alphabetic() && (letter.len() < name.len()) == c.is_ascii_uppercase() => one(&letter.to_ascii_uppercase()),
        (_, Some([c])) if c.is_ascii_digit() => one(digit.unwrap_or_default()),
        _ => None,
    }
}

/// Whether `keys` (spelled as `spelled` spells them) is a combination the desktop's window
/// system turns into copy, cut or paste before any shortcut sees it as keys: Ctrl with C, X or V
/// (whatever else is held), Ctrl or Shift with Insert, Shift with Delete, and the Copy, Cut and
/// Paste keys. The commands that are bound to them by default (Edit ▸ Copy, Cut, Paste) are the
/// clipboard's own; a script given one would never run from the keyboard, so none is. (Held to
/// on every system, so that the preferences mean the same wherever they are taken.)
pub fn clipboard(keys: &str) -> bool {
    let mut held: Vec<&str> = keys.split('+').collect();
    let key = held.pop().unwrap_or_default();
    let has = |modifier: &str| held.contains(&modifier);
    matches!(key, "Copy" | "Cut" | "Paste")
        || (has("Ctrl") && matches!(key, "C" | "X" | "V" | "Insert"))
        || (has("Shift") && matches!(key, "Insert" | "Delete"))
}

/// `shortcut` in its one spelling (`Ctrl+Shift+Alt+Key`, the key by its name in [`KEYS`]), or
/// `None` when it is not modifiers and a key.
fn spelled(shortcut: &str) -> Option<String> {
    let mut held: Vec<&str> = shortcut.split('+').collect();
    let key = held.pop().and_then(key_named)?;
    held.iter().all(|m| MODIFIERS.contains(m)).then(|| MODIFIERS.into_iter().filter(|m| held.contains(m)).chain([key]).collect::<Vec<_>>().join("+"))
}

fn own_shortcut(id: &str) -> Option<&'static str> {
    ALL.iter().find(|c| c.id == id).map(|c| c.shortcut)
}

/// Whether the playlist grid runs `command` itself: its cursor commands, and Quantize clips, which
/// takes its key there before them.
pub fn on_playlist(command: &Command) -> bool {
    command.scope == crate::PLAYLIST_GRID || command.id == "playlist.quantizeClips"
}

fn reserved_shortcut(command: &Command, keys: &str) -> Option<&'static str> {
    gridkeys::reserved(keys).filter(|_| gridkeys::on_grid(command.id) || on_playlist(command) || !command.scope.is_empty())
}

impl Prefs {
    /// Without the shortcuts of the scripts known to be gone (a folder that cannot be read just now
    /// loses nothing, nor does a script that `grants` keep from).
    fn without_gone_scripts(mut self, grants: Option<&Roots>) -> Self {
        if !self.script_shortcuts.is_empty() {
            let all = crate::scripts::scan(grants);
            self.script_shortcuts.retain(|name, _| !crate::scripts::gone(name, all.as_ref()));
        }
        self
    }

    /// Every number brought into the range the app can honour: a hand-edited or hostile file (or
    /// command) cannot ask for a zero-frame buffer or a 90x interface.
    pub fn clamped(mut self) -> Self {
        let or_default = |v: u32, min: u32, max: u32| if v == 0 { 0 } else { v.clamp(min, max) };
        let finite = |v: f64, fallback: f64, min: f64, max: f64| if v.is_finite() { v.clamp(min, max) } else { fallback };
        let defaults = Prefs::default();
        if self.version < 2 {
            self.theme = Theme::Charcoal;
        }
        if self.version < 3 {
            self.layout = views::Layout::Tiled;
        }
        if self.version < 4 {
            self.ui_scale = self.ui_scale.filter(|scale| *scale != 1.0);
            self.high_contrast = self.high_contrast.filter(|on| *on);
            self.reduce_motion = self.reduce_motion.filter(|on| *on);
        }
        self.buffer_size = or_default(self.buffer_size, 16, 8192);
        self.sample_rate = or_default(self.sample_rate, 8000, 192_000);
        self.input_channel = self.input_channel.min(MAX_INPUT_CHANNEL);
        self.record_offset_ms = finite(self.record_offset_ms, 0.0, -MAX_OFFSET_MS, MAX_OFFSET_MS);
        if !RECORD_BITS.contains(&self.record_bits) {
            self.record_bits = defaults.record_bits;
        }
        self.monitor_track = self.monitor_track.min(loopcraft_project::MAX_INSERTS as u32);
        self.metronome_track = self.metronome_track.clamp(-1, loopcraft_project::MAX_INSERTS as i32);
        self.record.precount_bars = self.record.precount_bars.clamp(1, crate::recopts::MAX_PRECOUNT_BARS);
        self.ui_scale = self.ui_scale.filter(|scale| scale.is_finite()).map(|scale| scale.clamp(0.5, 2.5));
        self.autosave_secs = self.autosave_secs.clamp(5, 3600);
        self.default_tempo = finite(self.default_tempo, defaults.default_tempo, 10.0, 522.0);
        self.midi_rack_preview = self.midi_rack_preview.min(16);
        self.controllers.timecode_fps = loopcraft_midi::sync::Rate::of(self.controllers.timecode_fps).fps();
        // As `controller.link` keeps them: one parameter per controller and one controller per
        // parameter (the last named wins), and none that a MIDI controller cannot drive.
        let drivable = |global: &GlobalLink| {
            let l = &global.link;
            l.channel <= 15 && l.cc <= PITCH_BEND && !matches!(l.target, Target::ChannelPluginParam { .. } | Target::EffectPluginParam { .. })
        };
        for link in std::mem::take(&mut self.global_links).into_iter().filter(drivable) {
            // Past the most kept, the rest are dropped.
            let _full = crate::controllers::relink_global(&mut self.global_links, link);
        }
        for name in [&mut self.output_device, &mut self.input_device, &mut self.midi_output_port] {
            if name.chars().count() > MAX_NAME {
                *name = name.chars().take(MAX_NAME).collect();
            }
        }
        self.midi_inputs = std::mem::take(&mut self.midi_inputs).into_iter().take(MAX_PORTS).map(|name| name.chars().take(MAX_NAME).collect()).collect();
        // Only what differs from linear is kept.
        self.midi_velocity = std::mem::take(&mut self.midi_velocity)
            .into_iter()
            .map(|(name, velocity)| (name.chars().take(MAX_NAME).collect(), velocity.clamped()))
            .filter(|(_, velocity)| *velocity != Velocity::default())
            .take(MAX_PORTS)
            .collect();
        // Only real commands and well-formed shortcuts survive a hand-edited file. One of the keys
        // that move the keyboard among the controls leaves its command with none: its own could
        // have been given to another since.
        let usable = |keys: &str| spelled(keys).filter(|keys| navigation(keys).is_none());
        self.shortcuts = std::mem::take(&mut self.shortcuts)
            .into_iter()
            .filter_map(|(id, keys)| {
                let keys = if keys.is_empty() { keys } else { spelled(&keys)? };
                Some((own_shortcut(&id).map(|_| id)?, usable(&keys).unwrap_or_default()))
            })
            .collect();
        for (version, id) in [(5, "pattern.nextEmpty"), (5, "pattern.nextEmptyNoName"), (6, "playlist.quantizeClips"), (7, "mixer.renderTracks")] {
            if self.version < version {
                let mut saved = self.shortcuts.values().chain(self.script_shortcuts.values());
                if saved.any(|keys| spelled(keys).as_deref() == own_shortcut(id)) {
                    self.shortcuts.entry(id.to_string()).or_default();
                }
            }
        }
        self.version = self.version.max(PREFS_VERSION);
        // And of the scripts, each bound to a well-formed shortcut that nothing else has: a command
        // keeps its combination, and of two scripts the first by name does (`options.shortcut`
        // moves a combination; a file or `options.set` cannot share one).
        if !self.script_shortcuts.is_empty() {
            let mut taken: BTreeSet<String> = ALL
                .iter()
                .filter(|c| c.scope.is_empty() && !gridkeys::on_grid(c.id))
                .map(|c| self.shortcut_of(c.id).to_string())
                .filter(|keys| !keys.is_empty())
                .collect();
            self.script_shortcuts = std::mem::take(&mut self.script_shortcuts)
                .into_iter()
                .filter_map(|(name, keys)| Some((name, usable(&keys).filter(|keys| !clipboard(keys))?)))
                .filter(|(_, keys)| taken.insert(keys.clone()))
                .collect();
        }
        self.hidden_toolbars.retain(|id| views::TOOLBARS.iter().any(|group| group.0 == id));
        self.workspace = self.workspace.clamped();
        // Each project once, where it was first named.
        let mut seen = BTreeSet::new();
        self.recent_projects.retain(|path| !path.is_empty() && path.chars().count() <= MAX_PATH && seen.insert(path.clone()));
        self.recent_projects.truncate(MAX_RECENT);
        self
    }

    /// The shortcut of the command `id`: the user's, else the command's own. Empty is none.
    pub fn shortcut_of(&self, id: &str) -> &str {
        self.shortcuts.get(id).map(String::as_str).or_else(|| own_shortcut(id)).unwrap_or_default()
    }

    /// The shortcut of the user's script `name`. Empty is none.
    pub fn script_shortcut(&self, name: &str) -> &str {
        self.script_shortcuts.get(name).map(String::as_str).unwrap_or_default()
    }
}

/// The preferences as last read or written, so asking costs a clone, not a file read.
#[derive(Default)]
struct Store {
    prefs: Option<Prefs>,
    /// Whether [`drop_gone_scripts`] has nothing more to look over: it did, or they were changed since.
    looked_over: bool,
    revision: u64,
}

static STORE: Scoped<Store> = Scoped::new();

fn file() -> Option<std::path::PathBuf> {
    Some(autosave::data_dir()?.join("prefs.json"))
}

/// Bumped whenever the preferences change: hosts compare it instead of the whole struct.
pub fn revision() -> u64 {
    STORE.with(|store| store.revision)
}

/// Reads the saved preferences in place. A missing, unreadable or damaged file gives the defaults.
pub(crate) fn with<T>(read: impl FnOnce(&Prefs) -> T) -> T {
    STORE.with(|store| {
        read(store.prefs.get_or_insert_with(|| {
            store.looked_over = false;
            on_disk().clamped()
        }))
    })
}

/// The preferences as their file has them.
fn on_disk() -> Prefs {
    file().and_then(|path| crate::read_file(path).ok()).and_then(|bytes| serde_json::from_slice(&bytes).ok()).unwrap_or_default()
}

/// Drops the shortcuts of the user's scripts that are gone, as the user starts LoopCraft. Reading the
/// preferences doesn't: an agent's session reads them too, and may not be let into the scripts folder.
pub(crate) fn drop_gone_scripts() {
    with(|_| ());
    if STORE.with(|store| std::mem::replace(&mut store.looked_over, true)) {
        return;
    }
    let read = on_disk();
    let prefs = read.clone().without_gone_scripts(None).clamped();
    // A script's shortcut that was dropped stays dropped: a script made again under its name later
    // does not get it back. (Unwritable, it is dropped again at the next start.)
    if prefs.script_shortcuts != read.script_shortcuts {
        let _ = save(&prefs);
        store(Some(prefs));
    }
}

/// The colour theme in force.
pub fn theme() -> Theme {
    with(|prefs| prefs.theme)
}

/// The saved preferences.
pub fn stored() -> Prefs {
    with(Prefs::clone)
}

/// The shortcut that runs the command `id` (see [`Prefs::shortcut_of`]). The key dispatcher and
/// the menus both ask here, so what a menu shows is what the keyboard does.
pub fn shortcut_of(id: &str) -> String {
    with(|prefs| prefs.shortcut_of(id).to_string())
}

/// The shortcuts of the user's scripts, by script name: what the key dispatcher runs them by, and
/// what Tools ▸ Scripts shows.
pub fn script_shortcuts() -> BTreeMap<String, String> {
    with(|prefs| prefs.script_shortcuts.clone())
}

/// The shortcut of the user's script `name`; empty is none.
pub fn script_shortcut(name: &str) -> String {
    with(|prefs| prefs.script_shortcut(name).to_string())
}

/// Forgets the preferences as last read, and reads them from the data folder again as a new start
/// of the app would.
pub fn reload() {
    store(None);
    drop_gone_scripts();
}

/// The controller links that work in every project ([`Prefs::global_links`]).
pub fn global_links() -> Vec<GlobalLink> {
    with(|prefs| prefs.global_links.clone())
}

/// Saves a global link edit independently of the open session's settings. A failed write
/// leaves the edit in memory and returns a warning alongside the result.
pub(crate) fn edit_global_links<T>(change: impl FnOnce(&mut Vec<GlobalLink>) -> Result<T>) -> Result<(T, Value)> {
    let mut prefs = stored();
    let result = change(&mut prefs.global_links)?;
    let warning = save(&prefs).err().map(|e| format!("not saved: {e}"));
    store(Some(prefs));
    Ok((result, json!(warning)))
}

/// Whether the toolbar shows the group `id` (View ▸ Toolbars).
pub fn toolbar_shown(id: &str) -> bool {
    with(|prefs| !prefs.hidden_toolbars.contains(id))
}

fn store(prefs: Option<Prefs>) {
    STORE.with(|store| {
        store.looked_over = prefs.is_some();
        store.prefs = prefs;
        store.revision += 1;
    });
}

/// Written atomically, so a crash mid-write leaves the old file.
fn save(prefs: &Prefs) -> Result<()> {
    let path = file().ok_or_else(|| Error::Io("no user data folder to keep preferences in".into()))?;
    let io = |e: std::io::Error| Error::Io(format!("{}: {e}", path.display()));
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(io)?;
    }
    let json = serde_json::to_vec_pretty(prefs).map_err(|e| Error::Io(e.to_string()))?;
    craft_atomic::atomic_write(&path, &json).map_err(io)
}

/// Remember the mixer just saved or opened and, for a host with a real user, the click's slot in
/// it and the recent file. A headless save leaves the shared preferences alone.
pub(crate) fn remember(s: &mut Session, path: &str) {
    s.saved_mixer = s.project.mixer.iter().map(|t| t.instance).collect();
    if !s.keep_recent {
        return;
    }
    let mut prefs = stored();
    // In full, so that it opens from wherever LoopCraft is started next.
    let path = std::path::absolute(path).map_or_else(|_| path.to_string(), |full| full.to_string_lossy().into_owned());
    // The first of the list can be what the next start opens, for the user: an agent chooses no other.
    if s.grants().is_some() && prefs.recent_projects.first() != Some(&path) {
        return;
    }
    let click = s.mixer_slot(prefs.metronome_track, s.metronome_insert);
    let monitor = s.mixer_slot(prefs.monitor_track as i32, s.monitor_insert);
    for (slot, saved, binding) in [(click, prefs.metronome_track, &mut s.metronome_insert), (monitor, prefs.monitor_track as i32, &mut s.monitor_insert)] {
        if let Some((bound, _)) = binding.as_mut().filter(|(bound, _)| *bound == saved) {
            *bound = slot;
        }
    }
    prefs.metronome_track = click;
    prefs.monitor_track = monitor as u32;
    prefs.recent_projects.insert(0, path);
    let prefs = prefs.clamped();
    let _ = save(&prefs);
    store(Some(prefs));
}

/// The projects last opened or saved, newest first.
pub fn recent_projects() -> Vec<String> {
    with(|prefs| prefs.recent_projects.clone())
}

/// The project the app starts on when it is given none: the last one opened or saved, for a user
/// who asked for that (Settings ▸ General) and still has the file.
pub fn reopen() -> Option<String> {
    with(|prefs| prefs.recent_projects.first().filter(|path| prefs.reopen_last && std::path::Path::new(path).is_file()).cloned())
}

/// Whether `port` is the MIDI output port picked (Settings ▸ MIDI).
pub fn midi_output_port_is(port: &str) -> bool {
    with(|prefs| prefs.midi_output_port == port)
}

/// Whether a double-click on a pattern always opens the piano roll, steps or not (Settings ▸ General).
pub fn always_piano_roll() -> bool {
    with(|prefs| prefs.always_piano_roll)
}

/// Whether a double-click on a pattern clip opens the piano roll at the bar clicked (Settings ▸ General).
pub fn piano_roll_at_click() -> bool {
    with(|prefs| prefs.piano_roll_at_click)
}

/// Whether the toolbar's song position shows minutes:seconds:centiseconds (a click on it switches).
pub fn position_in_time() -> bool {
    with(|prefs| prefs.position_in_time)
}

/// Whether the app starts on the welcome window: when it `opened` no project (none was named, and
/// none was reopened) and the user has not turned the window off (Settings ▸ General).
pub fn welcome(opened: bool) -> bool {
    !opened && with(|prefs| prefs.show_welcome)
}

fn recent(s: &mut Session, p: &Value) -> Result<Value> {
    let mut prefs = s.prefs();
    if flag(p, "clear")? == Some(true) {
        prefs.recent_projects.clear();
        may_change(s, &prefs)?;
        commit(s, prefs)?;
        return Ok(json!({"recent": []}));
    }
    if p.get("index").is_none() {
        let listed = |path: &String| json!({"path": path, "exists": s.may_read(path).ok().map(|()| s.finds_file(path))});
        return Ok(json!({"recent": prefs.recent_projects.iter().map(listed).collect::<Vec<_>>()}));
    }
    let i = index(p, "index", 0)?;
    let path = prefs.recent_projects.get(i).cloned().ok_or_else(|| missing("recent project", i))?;
    s.may_read(&path)?;
    if !s.finds_file(&path) {
        if s.grants().is_some() {
            return Err(Error::Io(format!("{path} is no longer there")));
        }
        prefs.recent_projects.remove(i);
        commit(s, prefs)?;
        return Err(Error::Io(format!("{path} is no longer there: it was taken off the list of recent projects")));
    }
    bounce::sub(s, "file.open", &json!({"path": path}))
}

/// A new project as the user wants them to start.
pub(crate) fn new_project() -> Project {
    Project { tempo: stored().default_tempo as f32, ..Project::default() }
}

/// What decides, for the user, which files LoopCraft opens at its next start, loads plugins from
/// and keeps its backups in.
const THE_USERS: [&str; 5] = ["backup_folder", "backups_keep", "plugin_folders", "recent_projects", "reopen_last"];

/// The settings that open the audio output again, which can be at another rate: the plugins are
/// loaded again for that.
const OUTPUT: [&str; 4] = ["output_device", "input_device", "buffer_size", "sample_rate"];

/// An error for an agent where `prefs` change what is [`THE_USERS`], or have a plugin loaded that it
/// may not read.
fn may_change(s: &Session, prefs: &Prefs) -> Result<()> {
    if s.grants().is_none() {
        return Ok(());
    }
    let (now, then) = (json!(s.prefs()), json!(prefs));
    let changed = |key: &&str| now[*key] != then[*key];
    if let Some(key) = THE_USERS.into_iter().find(|key| changed(key)) {
        return Err(Error::BadParam(format!("{key} is outside the agent's file grants: only the user can change it")));
    }
    if OUTPUT.iter().any(changed) { s.may_load(s.project.plugins()) } else { Ok(()) }
}

/// Applies and saves. Preferences that cannot be written (no data folder, a full disk) still
/// apply for this run; the result says why they will not be remembered.
fn commit(s: &mut Session, mut prefs: Prefs) -> Result<Value> {
    // An explicit destination change binds its track and gives its saved slot. Other settings
    // must leave the saved slot alone, even if the open project's edits moved the click elsewhere.
    if s.metronome_insert.is_some_and(|(saved, _)| saved != prefs.metronome_track) {
        prefs.metronome_track = with(|p| p.metronome_track);
    }
    if s.monitor_insert.is_some_and(|(saved, _)| saved != prefs.monitor_track as i32) {
        prefs.monitor_track = with(|p| p.monitor_track);
    }
    s.apply_prefs(&prefs);
    let mut out = json!(s.prefs());
    if let Err(e) = save(&prefs) {
        out["warning"] = json!(format!("not saved: {e}"));
    }
    Ok(out)
}

pub(crate) fn set(s: &mut Session, p: &Value) -> Result<Value> {
    let mut merged = json!(s.prefs());
    let (Some(fields), Some(given)) = (merged.as_object_mut(), p.as_object()) else {
        return Err(Error::BadParam("options.set takes an object of settings".into()));
    };
    let unknown: Vec<&str> = given.keys().map(String::as_str).filter(|key| !fields.contains_key(*key)).collect();
    if !unknown.is_empty() {
        let known: Vec<&str> = fields.keys().map(String::as_str).collect();
        return Err(Error::BadParam(format!("unknown setting {}; the settings are {}", unknown.join(", "), known.join(", "))));
    }
    // A depth no file is written in is an error, not quietly another one.
    if let Some(bits) = given.get("record_bits").filter(|bits| !RECORD_BITS.iter().any(|ok| bits.as_u64() == Some(u64::from(*ok)))) {
        return Err(Error::BadParam(format!("record_bits {bits} is not one of 16, 24 or 32 (float)")));
    }
    fields.extend(given.clone());
    let mut prefs = serde_json::from_value::<Prefs>(merged).map_err(|e| Error::BadParam(e.to_string()))?;
    prefs = prefs.without_gone_scripts(s.grants()).clamped();
    may_change(s, &prefs)?;
    if given.contains_key("monitor_track") {
        s.monitor_insert = s.choose_insert(prefs.monitor_track as i32);
        if let Some((saved, _)) = s.monitor_insert {
            prefs.monitor_track = saved as u32;
        }
    }
    if given.contains_key("metronome_track") {
        s.metronome_insert = s.choose_insert(prefs.metronome_track);
        if let Some((saved, _)) = s.metronome_insert {
            prefs.metronome_track = saved;
        }
    }
    commit(s, prefs)
}

/// The keys a combination stands for where a place runs its own commands (a scope: see
/// `Command::scope`), which match keys as typed: = is the key with + on it, and Shift does not
/// count with + or −, which take it to type on some keyboards. Two combinations that stand for the
/// same keys there clash.
pub fn scoped_keys(shortcut: &str) -> String {
    let mut parts: Vec<&str> = shortcut.split('+').collect();
    if let Some(key) = parts.last_mut().filter(|key| **key == "Equals") {
        *key = "Plus";
    }
    if matches!(parts.last(), Some(&"Plus" | &"Minus")) {
        parts.retain(|part| *part != "Shift");
    }
    parts.join("+")
}

/// Why a combination can run no command or script at all: it is one of the keys that move the
/// keyboard among the controls, which the app's shortcuts would otherwise take first.
fn navigation(shortcut: &str) -> Option<&'static str> {
    match shortcut {
        "Tab" | "Shift+Tab" => Some("Tab and Shift+Tab move the keyboard among the controls"),
        "F10" | "Shift+F10" => Some("F10 puts the keyboard on the menu bar and Shift+F10 opens a control's menu"),
        "Escape" => Some("Escape lets go of the control or menu that has the keyboard"),
        "Up" | "Down" | "Left" | "Right" => Some("the arrows move the keyboard within the controls"),
        _ => None,
    }
}

/// Binds a combination to a command or one of the user's scripts, taking it from whichever
/// command or script had it.
fn shortcut(s: &mut Session, p: &Value) -> Result<Value> {
    let (id, script) = match (text(p, "command"), text(p, "script")) {
        (Some(id), _) => (Some(id), None),
        (None, Some(name)) => {
            let name = name.trim();
            // Looked up in the whole folder, as it spells its files: however many scripts there are.
            if !crate::scripts::all_names(s.grants()).is_some_and(|all| all.contains(name)) {
                return Err(Error::NotFound(format!("you have no script called '{name}' (see script.list)")));
            }
            if let Some(keys) = p.get("shortcut").and_then(Value::as_str).and_then(spelled).filter(|keys| clipboard(keys)) {
                return Err(Error::BadParam(format!("{keys} is the system's copy, cut or paste, which never reaches a script: pick other keys")));
            }
            (None, Some(name))
        }
        (None, None) => return Err(Error::BadParam("'command' (a command id) or 'script' (one of your scripts) is required".into())),
    };
    let command = id.map(|id| ALL.iter().find(|c| c.id == id).ok_or_else(|| Error::UnknownCommand(id.to_string()))).transpose()?;
    let wanted = match p.get("shortcut").map(Value::as_str) {
        None => command.map_or("", |c| c.shortcut).to_string(),
        Some(Some("")) => String::new(),
        Some(given) => given.and_then(spelled).ok_or_else(|| Error::BadParam(format!("{} is not a shortcut: write it like Ctrl+Shift+K", p["shortcut"])))?,
    };
    let grid = id.is_some_and(gridkeys::on_grid);
    let scope = command.map_or("", |c| c.scope);
    if let Some(why) = command.and_then(|c| reserved_shortcut(c, &wanted)) {
        return Err(Error::BadParam(format!("{wanted} cannot run a grid command: {why}")));
    }
    if let Some(why) = navigation(&wanted) {
        return Err(Error::BadParam(format!("{wanted} cannot run a command or script: {why}")));
    }
    let mut prefs = s.prefs();
    let playlist = command.is_some_and(on_playlist);
    let taken = |keys: &str| !wanted.is_empty() && if scope.is_empty() && !playlist { keys == wanted } else { scoped_keys(keys) == scoped_keys(&wanted) };
    let unbound: Vec<&str> = ALL
        .iter()
        .filter(|c| {
            Some(c.id) != id && ((c.scope == scope && gridkeys::on_grid(c.id) == grid) || (playlist && on_playlist(c))) && taken(prefs.shortcut_of(c.id))
        })
        .map(|c| c.id)
        .collect();
    let unbound_scripts: Vec<String> = prefs
        .script_shortcuts
        .iter()
        .filter(|(other, keys)| scope.is_empty() && !grid && Some(other.as_str()) != script && taken(keys))
        .map(|(other, _)| other.clone())
        .collect();
    for other in &unbound_scripts {
        prefs.script_shortcuts.remove(other);
    }
    let bound = id.map(|id| (id, wanted.clone()));
    for (id, keys) in unbound.iter().map(|other| (*other, String::new())).chain(bound) {
        // Only what differs from the command's own is kept.
        if own_shortcut(id) == Some(keys.as_str()) {
            prefs.shortcuts.remove(id);
        } else {
            prefs.shortcuts.insert(id.to_string(), keys);
        }
    }
    if let Some(name) = script {
        if wanted.is_empty() {
            prefs.script_shortcuts.remove(name);
        } else {
            prefs.script_shortcuts.insert(name.to_string(), wanted);
        }
    }
    let shadowed = match id.filter(|_| grid) {
        Some(id) => shadowed(&prefs, id),
        None => Vec::new(),
    };
    let mut out = commit(s, prefs)?;
    out["unbound"] = json!(unbound);
    out["unbound_scripts"] = json!(unbound_scripts);
    out["shadowed"] = json!(shadowed.iter().map(|(keys, command)| json!({"shortcut": keys, "command": command})).collect::<Vec<_>>());
    Ok(out)
}

/// The grid's second combinations ([`gridkeys::bindings`]: a move's with Ctrl, the second keys)
/// that a shortcut now runs instead, where `id` is the command whose shortcut wins or whose
/// combination loses. The command that lost one keeps its shortcut and its other combinations.
fn shadowed(prefs: &Prefs, id: &str) -> Vec<(String, &'static str)> {
    let all = gridkeys::bindings(|other| prefs.shortcut_of(other).to_string());
    // The shortcuts themselves come first, one for each command that has one.
    let count = gridkeys::COMMANDS.iter().filter(|c| !prefs.shortcut_of(c.id).is_empty()).count().min(all.len());
    let (firsts, seconds) = all.split_at(count);
    seconds
        .iter()
        .filter_map(|(keys, loser, _)| {
            let winner = firsts.iter().find(|(first, other, _)| first == keys && other != loser).map(|(_, other, _)| *other)?;
            (winner == id || *loser == id).then(|| (keys.clone(), *loser))
        })
        .collect()
}

impl Session {
    /// Resolve the saved preference against this version of the mixer, including undo states.
    fn mixer_slot(&self, saved: i32, binding: Option<(i32, u64)>) -> i32 {
        if let Some((bound, instance)) = binding
            && bound == saved
            && self.project.mixer.get(saved as usize).is_none_or(|t| t.instance != instance)
        {
            return self.project.mixer.iter().position(|t| t.instance == instance).unwrap_or(0) as i32;
        }
        saved
    }

    /// Binds a destination chosen in the live mixer to its instance and its last saved slot.
    /// A track added since the last save has no slot in the file yet and uses the default (0).
    fn choose_insert(&self, live: i32) -> Option<(i32, u64)> {
        let instance = usize::try_from(live).ok().filter(|&i| i > 0).and_then(|i| self.project.mixer.get(i))?.instance;
        let saved = self.saved_mixer.iter().position(|&t| t == instance).filter(|&i| i > 0).and_then(|i| i32::try_from(i).ok());
        Some((saved.unwrap_or(0), instance))
    }

    /// Remember both destinations by file position across a revert, which creates new instances.
    pub(crate) fn saved_input_routes(&self) -> [Option<(i32, usize)>; 2] {
        let (monitor, click) = with(|p| (p.monitor_track as i32, p.metronome_track));
        [(monitor, self.monitor_insert), (click, self.metronome_insert)].map(|(saved, binding)| {
            let (_, instance) = binding.filter(|(bound, _)| *bound == saved)?;
            Some((saved, self.saved_mixer.iter().position(|&t| t == instance).filter(|&i| i > 0)?))
        })
    }

    pub(crate) fn rebind_input_routes(&mut self, routes: [Option<(i32, usize)>; 2]) {
        for (route, binding) in routes.into_iter().zip([&mut self.monitor_insert, &mut self.metronome_insert]) {
            if let Some((saved, slot)) = route {
                *binding = self.project.mixer.get(slot).map(|t| (saved, t.instance));
            }
        }
    }

    pub(crate) fn follow_input_routes(&mut self) -> (i32, i32) {
        let (monitor, click) = with(|p| (p.monitor_track as i32, p.metronome_track));
        for (saved, binding) in [(monitor, &mut self.monitor_insert), (click, &mut self.metronome_insert)] {
            if binding.is_none_or(|(bound, _)| bound != saved) {
                *binding = usize::try_from(saved).ok().filter(|&i| i > 0).and_then(|i| self.project.mixer.get(i)).map(|t| (saved, t.instance));
            }
        }
        (self.mixer_slot(monitor, self.monitor_insert), self.mixer_slot(click, self.metronome_insert))
    }

    /// The preferences as they stand: the saved ones, with this session's theme and options.
    pub fn prefs(&self) -> Prefs {
        let saved = stored();
        Prefs {
            theme: self.view.theme,
            layout: self.view.layout,
            metronome: self.metronome,
            typing_keyboard: self.typing_keyboard,
            record_audio: self.record_audio,
            record: self.record,
            controllers: self.controllers.switches,
            metronome_track: self.mixer_slot(saved.metronome_track, self.metronome_insert),
            monitor_track: self.mixer_slot(saved.monitor_track as i32, self.monitor_insert) as u32,
            ..saved
        }
    }

    /// Makes `prefs` current: the theme and options in this session, the rest for the host to
    /// pick up (see [`revision`]). Does not write the file.
    pub fn apply_prefs(&mut self, prefs: &Prefs) {
        self.view.theme = prefs.theme;
        crate::views::arrange(&mut self.view, prefs.layout);
        self.metronome = prefs.metronome;
        self.typing_keyboard = prefs.typing_keyboard;
        self.record_audio = prefs.record_audio;
        self.record = prefs.record;
        self.controllers.switches = prefs.controllers;
        // The renderer sends the MIDI notes and clock: it hears of the switches before it renders again,
        // and of another port, whose host opens it later: what the song plays from here waits for it.
        let (notes, sync) = (prefs.controllers.midi_output, prefs.controllers.midi_sync);
        let prefs = prefs.clone().clamped();
        let port = self.controllers.has_output_host && with(|old| old.midi_output_port != prefs.midi_output_port);
        self.with_renderer(|r| {
            r.set_midi_out(notes, sync);
            if port {
                r.hold_midi(true);
            }
        });
        store(Some(prefs));
        self.sync();
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// Part of the one test below.
    fn shortcuts(s: &mut Session) {
        s.execute("options.reset", &json!({})).unwrap();
        let bind = |s: &mut Session, p: Value| s.execute("options.shortcut", &p);
        assert_eq!((shortcut_of("file.save"), shortcut_of("options.get"), shortcut_of("no.such")), ("Ctrl+S".into(), String::new(), String::new()));

        // An override is spelled one way, wins over the command's own, and a later run finds it on disk.
        let out = bind(s, json!({"command": "options.get", "shortcut": "Shift+Ctrl+K"})).unwrap();
        assert_eq!((&out["shortcuts"], &out["unbound"]), (&json!({"options.get": "Ctrl+Shift+K"}), &json!([])));
        reload();
        assert_eq!(shortcut_of("options.get"), "Ctrl+Shift+K");

        // A combination in use moves: the command that had it is left without one, and says so.
        let out = bind(s, json!({"command": "file.open", "shortcut": "Ctrl+S"})).unwrap();
        assert_eq!((&out["unbound"], shortcut_of("file.save"), shortcut_of("file.open")), (&json!(["file.save"]), String::new(), "Ctrl+S".into()));
        let out = bind(s, json!({"command": "edit.undo", "shortcut": "Ctrl+Shift+K"})).unwrap();
        assert_eq!((&out["unbound"], out["shortcuts"].get("options.get")), (&json!(["options.get"]), None), "back at its own: nothing to keep");

        // The piano roll grid's keys are its own: the same combination there takes nothing elsewhere, and back.
        let out = bind(s, json!({"command": "pianoRoll.moveLeft", "shortcut": "Ctrl+N"})).unwrap();
        assert_eq!((&out["unbound"], shortcut_of("file.new")), (&json!([]), "Ctrl+N".into()));
        let out = bind(s, json!({"command": "pianoRoll.addNote", "shortcut": "Ctrl+N"})).unwrap();
        assert_eq!((&out["unbound"], shortcut_of("pianoRoll.moveLeft")), (&json!(["pianoRoll.moveLeft"]), String::new()));
        bind(s, json!({"command": "pianoRoll.addNote"})).unwrap();
        bind(s, json!({"command": "pianoRoll.moveLeft"})).unwrap();
        // A grid shortcut that takes another grid command's second combination says so; Tab is refused there.
        let out = bind(s, json!({"command": "pianoRoll.addNote", "shortcut": "Ctrl+Alt+Right"})).unwrap();
        assert_eq!(out["shadowed"], json!([{"shortcut": "Ctrl+Alt+Right", "command": "pianoRoll.moveRight"}]));
        let out = bind(s, json!({"command": "pianoRoll.addNote", "shortcut": "Backspace"})).unwrap();
        assert_eq!(out["shadowed"], json!([{"shortcut": "Backspace", "command": "pianoRoll.deleteNotes"}]));
        bind(s, json!({"command": "pianoRoll.addNote"})).unwrap();
        // Another name for a key is the same combination: Alt+ArrowLeft is Move notes left's Alt+Left, and moves to Delete.
        let out = bind(s, json!({"command": "pianoRoll.deleteNotes", "shortcut": "Alt+ArrowLeft"})).unwrap();
        assert_eq!((&out["unbound"], shortcut_of("pianoRoll.deleteNotes")), (&json!(["pianoRoll.moveLeft"]), "Alt+Left".into()));
        bind(s, json!({"command": "pianoRoll.deleteNotes"})).unwrap();
        bind(s, json!({"command": "pianoRoll.moveLeft"})).unwrap();
        assert_eq!(
            (spelled("Ctrl+a"), spelled("Shift+KeyQ"), spelled("Digit7"), spelled("Return")),
            (Some("Ctrl+A".into()), Some("Shift+Q".into()), Some("7".into()), Some("Enter".into()))
        );
        // Return is Enter, Equal is Equals: each takes the key from the command that had it.
        for (other, holder, own) in [("Return", "pianoRoll.selectNote", "Enter"), ("Equal", "pianoRoll.lengthen", "Equals")] {
            let out = bind(s, json!({"command": "pianoRoll.deleteNotes", "shortcut": other})).unwrap();
            assert_eq!((&out["unbound"], shortcut_of("pianoRoll.deleteNotes")), (&json!([holder]), own.to_string()), "{other}");
            bind(s, json!({"command": "pianoRoll.deleteNotes"})).unwrap();
            bind(s, json!({"command": holder})).unwrap();
        }
        // A name for no key the keyboard has is refused: it could be another name for one that is taken.
        assert!(matches!(bind(s, json!({"command": "pianoRoll.deleteNotes", "shortcut": "Ctrl+Hyperspace"})), Err(Error::BadParam(_))));
        for tab in ["Tab", "Shift+Tab", "Escape", "Esc"] {
            for (id, own) in [("pianoRoll.deleteNotes", "Delete"), ("playlist.cursorDelete", "Delete"), ("pianoRoll.timeOfNotes", "Ctrl+Enter")] {
                let Err(Error::BadParam(why)) = bind(s, json!({"command": id, "shortcut": tab})) else { panic!("{id} accepted {tab}") };
                assert!(why.contains("grid"), "{why}");
                assert_eq!(shortcut_of(id), own);
            }
        }
        // The keys that move the keyboard among the controls run no command or script anywhere,
        // not even from a file or options.set; Ctrl+Tab and Shift+Left still can.
        for keys in ["Tab", "Shift+Tab", "Esc", "F10", "Shift+F10", "Left", "ArrowUp"] {
            let Err(Error::BadParam(why)) = bind(s, json!({"command": "options.metronome", "shortcut": keys})) else { panic!("accepted {keys}") };
            assert!(why.contains("cannot run a command or script"), "{why}");
            assert_eq!(shortcut_of("options.metronome"), "Ctrl+M");
        }
        let saved = Prefs { shortcuts: [("options.metronome".to_string(), "F10".to_string())].into(), ..Prefs::default() }.clamped();
        assert_eq!(saved.shortcut_of("options.metronome"), "");
        bind(s, json!({"command": "options.metronome", "shortcut": "Ctrl+Tab"})).unwrap();
        bind(s, json!({"command": "options.metronome", "shortcut": "Shift+Left"})).unwrap();
        bind(s, json!({"command": "options.metronome"})).unwrap();
        assert_eq!((shortcut_of("pianoRoll.moveLeft"), shortcut_of("marker.prev")), ("Alt+Left".into(), "Alt+Left".into()));

        // '' unbinds; leaving the shortcut out gives the command its own back, taking it from its holder.
        bind(s, json!({"command": "edit.undo", "shortcut": ""})).unwrap();
        assert_eq!(shortcut_of("edit.undo"), "");
        let out = bind(s, json!({"command": "file.save"})).unwrap();
        assert_eq!((&out["unbound"], &out["shortcuts"]), (&json!(["file.open"]), &json!({"file.open": "", "edit.undo": ""})));

        // A shortcut of the playlist's grid clashes only with the grid's: Alt+Left stays the marker's too.
        let out = bind(s, json!({"command": "playlist.cursorEarlier", "shortcut": "Ctrl+S"})).unwrap();
        assert_eq!((&out["unbound"], shortcut_of("file.save")), (&json!([]), "Ctrl+S".into()));
        let out = bind(s, json!({"command": "playlist.cursorDelete", "shortcut": "Ctrl+S"})).unwrap();
        assert_eq!((&out["unbound"], shortcut_of("playlist.cursorEarlier")), (&json!(["playlist.cursorEarlier"]), String::new()));
        let out = bind(s, json!({"command": "playlist.cursorEarlier"})).unwrap();
        assert_eq!((&out["unbound"], shortcut_of("marker.prev")), (&json!([]), "Alt+Left".into()));
        // There = is + and Shift does not count with + and −: such a key is taken from the command that had it.
        for (keys, had) in [
            ("Equals", "playlist.cursorEndLater"),
            ("Equal", "playlist.cursorEndLater"),
            ("Shift+Equal", "playlist.cursorEndLater"),
            ("Shift+Plus", "playlist.cursorEndLater"),
            ("Shift+Minus", "playlist.cursorEndEarlier"),
        ] {
            bind(s, json!({"command": "playlist.cursorEndLater"})).unwrap();
            bind(s, json!({"command": "playlist.cursorEndEarlier"})).unwrap();
            let out = bind(s, json!({"command": "playlist.cursorDelete", "shortcut": keys})).unwrap();
            assert_eq!((&out["unbound"], shortcut_of(had)), (&json!([had]), String::new()), "{keys}");
        }
        bind(s, json!({"command": "playlist.cursorEndLater"})).unwrap();
        bind(s, json!({"command": "playlist.cursorEndEarlier"})).unwrap();
        bind(s, json!({"command": "playlist.cursorDelete"})).unwrap();
        assert_eq!(
            (scoped_keys("Alt+Shift+Equals"), scoped_keys("Shift+Left"), scoped_keys("Ctrl+Minus")),
            ("Alt+Plus".into(), "Shift+Left".into(), "Ctrl+Minus".into())
        );

        // A command that does not exist or a string that is no shortcut is an error, and changes nothing.
        let kept = s.prefs();
        assert!(matches!(bind(s, json!({"command": "no.such", "shortcut": "Ctrl+K"})), Err(Error::UnknownCommand(_))));
        for bad in [
            json!("Ctrl+"),
            json!("Ctrl"),
            json!("Hyper+K"),
            json!("+"),
            json!("Ctrl+K+L"),
            json!("Ctrl+ K"),
            json!(7),
            json!("K".repeat(40)),
            json!("Ctrl+Keys"),
            json!("Ctrl+Key"),
            json!("Ctrl+Digit"),
            json!("Ctrl+Numpad10"),
        ] {
            let Err(Error::BadParam(why)) = bind(s, json!({"command": "file.save", "shortcut": bad})) else { panic!("{bad} was accepted") };
            assert!(why.contains("not a shortcut"), "{why}");
        }
        assert!(bind(s, json!({"shortcut": "Ctrl+K"})).is_err());
        assert_eq!(s.prefs(), kept);

        // The user's scripts are bound by name, and share the combinations with the commands.
        for name in ["Faster", "Slower"] {
            s.execute("script.save", &json!({"name": name, "text": "transport.tempo {\"bpm\": 150}"})).unwrap();
        }
        let out = bind(s, json!({"script": " Faster ", "shortcut": "Shift+Ctrl+Y"})).unwrap();
        assert_eq!((&out["script_shortcuts"], &out["unbound"], &out["unbound_scripts"]), (&json!({"Faster": "Ctrl+Shift+Y"}), &json!([]), &json!([])));
        reload();
        assert_eq!((stored().script_shortcut("Faster"), stored().script_shortcut("Slower")), ("Ctrl+Shift+Y", ""), "a later run finds it on disk");
        // Taken by another script, it moves; taken by a command, the script loses it, and the other way round.
        let out = bind(s, json!({"script": "Slower", "shortcut": "Ctrl+Shift+Y"})).unwrap();
        assert_eq!((&out["unbound_scripts"], &out["script_shortcuts"]), (&json!(["Faster"]), &json!({"Slower": "Ctrl+Shift+Y"})));
        let out = bind(s, json!({"command": "file.open", "shortcut": "Ctrl+Shift+Y"})).unwrap();
        assert_eq!((&out["unbound_scripts"], &out["script_shortcuts"], shortcut_of("file.open")), (&json!(["Slower"]), &json!({}), "Ctrl+Shift+Y".into()));
        let out = bind(s, json!({"script": "Slower", "shortcut": "Ctrl+Shift+Y"})).unwrap();
        assert_eq!((&out["unbound"], shortcut_of("file.open")), (&json!(["file.open"]), String::new()));
        // A script has no shortcut of its own: left out or '' it has none.
        bind(s, json!({"script": "Faster", "shortcut": "Alt+Y"})).unwrap();
        assert_eq!(bind(s, json!({"script": "Faster"})).unwrap()["script_shortcuts"], json!({"Slower": "Ctrl+Shift+Y"}));
        // A script that does not exist, or a string that is no shortcut, is an error that changes nothing.
        let kept = s.prefs();
        assert!(matches!(bind(s, json!({"script": "None such", "shortcut": "Ctrl+K"})), Err(Error::NotFound(_))));
        // The system's copy, cut and paste never reach a script: asked for, they are an error
        // that leaves Edit ▸ Copy and the rest their keys; set directly, they are dropped.
        for keys in ["Ctrl+C", "Ctrl+Shift+V", "Ctrl+Alt+X", "Ctrl+Insert", "Shift+Insert", "Shift+Delete", "Copy", "Paste", "Ctrl+KeyC"] {
            let Err(Error::BadParam(why)) = bind(s, json!({"script": "Faster", "shortcut": keys})) else { panic!("{keys} was given to a script") };
            assert!(why.contains("copy, cut or paste"), "{why}");
        }
        assert_eq!((shortcut_of("edit.copy"), shortcut_of("edit.paste")), ("Ctrl+C".into(), "Ctrl+V".into()));
        assert!(!clipboard("Ctrl+K") && !clipboard("C") && !clipboard("Alt+V") && !clipboard("Delete") && !clipboard("Insert"));
        let out = s.execute("options.set", &json!({"script_shortcuts": {"Faster": "Ctrl+Shift+C", "Slower": "Ctrl+Shift+Y"}})).unwrap();
        assert_eq!(out["script_shortcuts"], json!({"Slower": "Ctrl+Shift+Y"}));
        assert!(matches!(bind(s, json!({"script": "Faster", "shortcut": "Ctrl+"})), Err(Error::BadParam(_))));
        assert_eq!(s.prefs(), kept);
        // A binding to a script that is gone, or to no shortcut, is dropped when the file is read.
        bind(s, json!({"script": "Faster", "shortcut": "Alt+Y"})).unwrap();
        std::fs::remove_file(crate::scripts::folder().unwrap().join("Faster.loopscript")).unwrap();
        let path = file().unwrap();
        let mut on_disk: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        on_disk["script_shortcuts"]["Slower "] = json!("Ctrl+J");
        std::fs::write(&path, on_disk.to_string()).unwrap();
        reload();
        assert_eq!(json!(stored().script_shortcuts), json!({"Slower": "Ctrl+Shift+Y"}));
        // Dropped on disk too: a script made again under the name later does not get the key back.
        s.execute("script.save", &json!({"name": "Faster", "text": "transport.tempo {\"bpm\": 150}"})).unwrap();
        reload();
        assert_eq!((stored().script_shortcut("Faster"), stored().script_shortcut("Slower")), ("", "Ctrl+Shift+Y"));
        // Find next empty took F4 and Ctrl+F4 in version 5: a script that had one before keeps it,
        // and the command goes without; from version 5 on the command's own key wins as ever.
        let kept = std::fs::read(&path).unwrap();
        for (version, script, command) in [(4, "Ctrl+F4", ""), (5, "", "Ctrl+F4")] {
            std::fs::write(&path, json!({"version": version, "script_shortcuts": {"Slower": "Ctrl+F4"}}).to_string()).unwrap();
            reload();
            assert_eq!((stored().script_shortcut("Slower"), stored().shortcut_of("pattern.nextEmptyNoName")), (script, command), "{version}");
            assert_eq!(stored().shortcut_of("pattern.nextEmpty"), "F4");
        }
        // So does a command the user gave one of them.
        std::fs::write(&path, json!({"version": 4, "shortcuts": {"view.mixer": "Ctrl+F4"}}).to_string()).unwrap();
        reload();
        assert_eq!((stored().shortcut_of("view.mixer"), stored().shortcut_of("pattern.nextEmptyNoName")), ("Ctrl+F4", ""));
        assert_eq!(stored().shortcut_of("pattern.nextEmpty"), "F4");
        for keys in ["Tab", "Shift+Tab", "Escape"] {
            std::fs::write(&path, json!({"version": 5, "shortcuts": {"playlist.quantizeClips": keys}}).to_string()).unwrap();
            reload();
            assert_eq!(stored().shortcut_of("playlist.quantizeClips"), "", "{keys}");
        }
        for (version, command, keys) in [(5, "playlist.quantizeClips", "Shift+Q"), (6, "mixer.renderTracks", "Shift+Alt+R")] {
            assert_eq!(Prefs::default().shortcut_of(command), keys);
            for (setting, owner) in [("script_shortcuts", "Slower"), ("shortcuts", "view.mixer")] {
                std::fs::write(&path, json!({"version": version, (setting): {(owner): keys}}).to_string()).unwrap();
                reload();
                let prefs = stored();
                assert_eq!(prefs.shortcut_of(command), "");
                assert_eq!(json!(prefs)[setting][owner], keys);
            }
        }
        std::fs::write(&path, kept).unwrap();
        reload();

        // A combination is never shared: set directly, a command keeps its own, and of two
        // scripts the first by name keeps it; so does a later run.
        s.execute("script.save", &json!({"name": "Other", "text": "transport.stop"})).unwrap();
        let out = s.execute("options.set", &json!({"script_shortcuts": {"Faster": "Ctrl+S", "Slower": "Alt+Y", "Other": "Alt+Y"}})).unwrap();
        assert_eq!((&out["script_shortcuts"], shortcut_of("file.save")), (&json!({"Other": "Alt+Y"}), "Ctrl+S".into()));
        reload();
        assert_eq!(json!(stored().script_shortcuts), json!({"Other": "Alt+Y"}));
        // Another name for a key (as earlier versions kept some) is read as that key, in its one
        // spelling: Save's S stays Save's, and what is free is kept.
        let out = s
            .execute(
                "options.set",
                &json!({"shortcuts": {"file.open": "Ctrl+Shift+Digit7"}, "script_shortcuts": {"Faster": "Ctrl+KeyS", "Slower": "Alt+KeyQ", "Other": "Ctrl+s"}}),
            )
            .unwrap();
        assert_eq!((&out["script_shortcuts"], &out["shortcuts"]), (&json!({"Slower": "Alt+Q"}), &json!({"file.open": "Ctrl+Shift+7"})));
        for (name, key) in [("Esc", "Escape"), ("ArrowUp", "Up"), ("a", "A"), ("KeyZ", "Z"), ("Digit3", "3"), ("Numpad3", "Numpad3"), ("F12", "F12")] {
            assert_eq!(key_named(name), Some(key), "{name}");
        }
        for name in ["Keya", "Key", "aa", "Digit10", "Numpad", "Del"] {
            assert_eq!(key_named(name), None, "{name}");
        }
        s.execute("options.set", &json!({"shortcuts": {}, "script_shortcuts": {"Other": "Alt+Y"}})).unwrap();

        // A script is taken for gone only when no file is spelled as its name: one that a listing
        // of the folder leaves out (it lists so many) keeps its key, and can be bound by name.
        let folder = crate::scripts::folder().unwrap();
        for n in 0..1000 {
            std::fs::write(folder.join(format!("Filler {n:04}.loopscript")), "transport.stop\n").unwrap();
        }
        reload();
        assert_eq!((crate::scripts::names(None).len(), stored().script_shortcut("Other")), (1000, "Alt+Y"));
        assert_eq!(crate::scripts::all_names(None).map(|all| all.len()), Some(1003));
        for name in ["Filler 0000", "Filler 0999", "Faster", "Slower"] {
            assert_eq!(bind(s, json!({"script": name, "shortcut": "Alt+Q"})).unwrap()["script_shortcuts"]["Other"], "Alt+Y", "{name}");
            assert_eq!(stored().script_shortcut(name), "Alt+Q", "{name}");
        }
        for n in 0..1000 {
            std::fs::remove_file(folder.join(format!("Filler {n:04}.loopscript"))).unwrap();
        }
        // An entry named like a script that is none (here a folder) is passed over; the scripts
        // beside it are listed, and can be bound.
        std::fs::create_dir_all(folder.join("Broken.loopscript")).unwrap();
        let all = crate::scripts::scan(None);
        assert!(all.as_ref().is_some_and(|all| all.whole && all.names.contains("Other") && !all.names.contains("Broken") && all.unsure.is_empty()));
        assert_eq!(bind(s, json!({"script": "Other", "shortcut": "Alt+Y"})).unwrap()["script_shortcuts"]["Other"], "Alt+Y");
        let gone = |name: &str| crate::scripts::gone(name, all.as_ref());
        assert!(gone("Filler 0000") && gone(" Other") && gone("a/b") && gone("other") && gone("Broken") && !gone("Other"));
        assert!(!crate::scripts::gone("Filler 0000", None), "a folder that could not be read says nothing");
        // An entry that could not be looked at, or a folder not read to its end, says nothing of
        // the names in question, and the others are judged as ever.
        let unsure = crate::scripts::Listing { unsure: ["Odd".to_string()].into(), ..all.clone().unwrap_or_default() };
        assert!(!crate::scripts::gone("Odd", Some(&unsure)) && crate::scripts::gone("Gone", Some(&unsure)) && !crate::scripts::gone("Other", Some(&unsure)));
        let cut_short = crate::scripts::Listing { whole: false, ..all.clone().unwrap_or_default() };
        assert!(!crate::scripts::gone("Gone", Some(&cut_short)) && crate::scripts::gone(" Gone", Some(&cut_short)));
        std::fs::remove_dir(folder.join("Broken.loopscript")).unwrap();
        // A link to nothing named like a script (where this system lets a test make links): the
        // lookup of it fails, which costs the scripts beside it nothing, and its binding goes.
        let ghost = folder.join("Ghost.loopscript");
        #[cfg(unix)]
        let linked = std::os::unix::fs::symlink(folder.join("nowhere"), &ghost).is_ok();
        #[cfg(windows)]
        let linked = std::os::windows::fs::symlink_file(folder.join("nowhere"), &ghost).is_ok();
        #[cfg(not(any(unix, windows)))]
        let linked = false;
        if linked {
            let listing = crate::scripts::scan(None).unwrap();
            assert!(listing.whole && listing.names.contains("Other") && !listing.names.contains("Ghost") && !listing.unsure.contains("Ghost"), "{listing:?}");
            assert_eq!(bind(s, json!({"script": "Other", "shortcut": "Alt+Y"})).unwrap()["script_shortcuts"]["Other"], "Alt+Y");
            assert!(matches!(bind(s, json!({"script": "Ghost", "shortcut": "Alt+G"})), Err(Error::NotFound(_))));
            let mut on_disk: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
            on_disk["script_shortcuts"]["Ghost"] = json!("Alt+G");
            std::fs::write(&path, on_disk.to_string()).unwrap();
            reload();
            assert_eq!((stored().script_shortcut("Ghost"), stored().script_shortcut("Other")), ("", "Alt+Y"));
            std::fs::remove_file(&ghost).unwrap();
        }
        // A script renamed only in case is another name, wherever the system would find it by either.
        std::fs::rename(folder.join("Other.loopscript"), folder.join("OTHER.loopscript")).unwrap();
        reload();
        assert_eq!((stored().script_shortcut("Other"), stored().script_shortcut("OTHER")), ("", ""));
        std::fs::rename(folder.join("OTHER.loopscript"), folder.join("Other.loopscript")).unwrap();
        let out = s.execute("options.set", &json!({"shortcuts": {"file.save": ""}, "script_shortcuts": {"Faster": "Ctrl+S"}})).unwrap();
        assert_eq!(out["script_shortcuts"], json!({"Faster": "Ctrl+S"}), "a command that gave it up leaves it free");
        s.execute("options.set", &json!({"shortcuts": {}})).unwrap();
        assert_eq!((stored().script_shortcut("Faster"), shortcut_of("file.save")), ("", "Ctrl+S".into()), "and taking it back takes it from the script");
        std::fs::write(&path, br#"{"script_shortcuts": {"Slower": "Ctrl+", "Gone": "Alt+K"}}"#).unwrap();
        reload();
        assert!(stored().script_shortcuts.is_empty());
        bind(s, json!({"script": "Slower", "shortcut": "Ctrl+Shift+Y"})).unwrap();

        let out = s.execute("options.resetShortcuts", &json!({})).unwrap();
        assert_eq!((&out["shortcuts"], &out["script_shortcuts"]), (&json!({}), &json!({})));
        assert_eq!((shortcut_of("edit.undo"), shortcut_of("file.open")), ("Ctrl+Z".into(), "Ctrl+O".into()));
        reload();
        assert!(stored().shortcuts.is_empty(), "the reset is on disk too");
    }

    /// Part of the one test below.
    fn velocities(s: &mut Session) {
        s.execute("options.reset", &json!({})).unwrap();
        let set = |s: &mut Session, p: Value| s.execute("options.velocity", &p);
        assert_eq!(velocity_of("Keys"), Velocity::default(), "a port not named plays as struck");
        let out = set(s, json!({"port": "Keys", "curve": "hard"})).unwrap();
        assert_eq!(out["midi_velocity"], json!({"Keys": {"curve": "hard", "amount": 0.5}}));
        set(s, json!({"port": "Keys", "amount": 7})).unwrap();
        reload();
        assert_eq!(velocity_of("Keys"), Velocity { curve: VelocityCurve::Hard, amount: 1.0, ..Velocity::default() }, "held to 0–1, and on disk");
        // Points make the curve custom: in order, one per struck velocity, held to 0–127, and on disk.
        let out = set(s, json!({"port": "Drums", "points": [[96, 88], [32, 40], [200, 255], [32, 48]]})).unwrap();
        assert_eq!(out["midi_velocity"]["Drums"], json!({"curve": "custom", "amount": 0.5, "points": [[32, 48], [96, 88], [127, 127]]}));
        set(s, json!({"port": "Drums", "points": (0..40).map(|x| [x, x]).collect::<Vec<_>>()})).unwrap();
        assert_eq!(velocity_of("Drums").points.len(), MAX_VELOCITY_POINTS);
        set(s, json!({"port": "Drums", "points": [[32, 48], [96, 88]]})).unwrap();
        // Another curve keeps them for when custom is chosen again.
        set(s, json!({"port": "Drums", "curve": "soft"})).unwrap();
        set(s, json!({"port": "Drums", "curve": "custom"})).unwrap();
        reload();
        assert_eq!([32, 96, 0].map(|vel| velocity_of("Drums").apply(vel)), [48, 88, 0], "the same response after a restart");
        s.execute("options.set", &json!({"midi_velocity": {}})).unwrap();
        set(s, json!({"port": "Keys", "curve": "hard", "amount": 1.0})).unwrap();
        // Back to linear it is not kept; a bad curve or amount is an error that changes nothing.
        set(s, json!({"port": "Pads", "curve": "fixed", "amount": 0.25})).unwrap();
        let out = set(s, json!({"port": "Keys", "curve": "linear", "amount": 0.5})).unwrap();
        assert_eq!(out["midi_velocity"], json!({"Pads": {"curve": "fixed", "amount": 0.25}}));
        let kept = s.prefs();
        for bad in [
            json!({"port": "Pads", "curve": "steep"}),
            json!({"port": "Pads", "amount": "loud"}),
            json!({"curve": "soft"}),
            json!({"port": "Pads", "points": [[32, -1]]}),
            json!({"port": "Pads", "points": [32, 48]}),
        ] {
            assert!(matches!(set(s, bad.clone()), Err(Error::BadParam(_))), "{bad} was accepted");
        }
        assert_eq!(s.prefs(), kept);
    }

    /// The shortcuts of scripts that are gone are dropped as the user starts LoopCraft. An agent's
    /// session that starts first neither looks into the scripts folder nor changes the preferences.
    #[test]
    fn only_a_start_of_the_users_looks_for_the_scripts_with_a_shortcut() {
        let (scripts, path) = (crate::scripts::folder().unwrap(), file().unwrap());
        let root = path.with_file_name("root");
        std::fs::create_dir_all(&scripts).unwrap();
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(scripts.join("Kept.loopscript"), "transport.stop").unwrap();
        // (The one that is gone does not keep the combination from the one that is there.)
        std::fs::write(&path, json!({"version": PREFS_VERSION, "script_shortcuts": {"Gone": "Alt+K", "Kept": "Alt+K", "Lost": "Alt+L"}}).to_string()).unwrap();
        let as_written = std::fs::read(&path).unwrap();
        let grants = crate::Roots::new(std::slice::from_ref(&root), &[]).unwrap();
        store(None);
        for held in [true, false] {
            crate::userfolder::LOOKED_INTO.with(Vec::clear);
            let mut s = if held { Session::held(grants.clone()) } else { Session::default() };
            let shown = s.execute("options.get", &json!({})).unwrap();
            let expected = if held { json!({"Gone": "Alt+K", "Lost": "Alt+L"}) } else { json!({"Kept": "Alt+K"}) };
            assert_eq!(shown["script_shortcuts"], expected, "held: {held}");
            assert_eq!(crate::userfolder::LOOKED_INTO.with(|folders| folders.is_empty()), held);
            assert_eq!(std::fs::read(&path).unwrap() == as_written, held);
        }
        // Dropped for good: a script made again under the name gets no shortcut.
        std::fs::write(scripts.join("Lost.loopscript"), "transport.stop").unwrap();
        reload();
        assert_eq!(json!(stored().script_shortcuts), json!({"Kept": "Alt+K"}));
        std::fs::remove_dir_all(path.parent().unwrap()).unwrap();
    }

    #[test]
    fn velocity_curves_bend_how_hard_a_key_plays() {
        let curve = |curve, amount| Velocity { curve, amount, ..Velocity::default() };
        use VelocityCurve::*;
        for vel in [1, 40, 64, 100, 127] {
            assert_eq!(curve(Linear, 0.9).apply(vel), vel, "as struck");
            assert_eq!(curve(Soft, 0.0).apply(vel), vel, "a curve of nothing is linear");
            assert!(curve(Soft, 0.5).apply(vel) >= vel && curve(Hard, 0.5).apply(vel) <= vel);
            assert_eq!(curve(Fixed, 0.5).apply(vel), 64);
        }
        assert_eq!((curve(Soft, 1.0).apply(16), curve(Soft, 0.5).apply(16), curve(Hard, 0.5).apply(64), curve(Hard, 1.0).apply(64)), (76, 55, 23, 8));
        assert_eq!((curve(Soft, 1.0).apply(127), curve(Hard, 1.0).apply(127)), (127, 127), "a full strike stays full");
        assert_eq!((curve(Hard, 1.0).apply(1), curve(Fixed, 0.0).apply(100)), (1, 1), "a key that is struck sounds");
        assert_eq!((curve(Fixed, 1.0).apply(0), curve(Soft, f64::NAN).apply(0)), (0, 0), "a key let go stays let go");
        assert_eq!(curve(Soft, f64::NAN).apply(16), curve(Soft, 0.5).apply(16), "a damaged amount is the middle");
    }

    #[test]
    fn a_custom_velocity_curve_runs_through_its_points() {
        let custom = |points: &[[u8; 2]]| Velocity { curve: VelocityCurve::Custom, points: points.to_vec(), ..Velocity::default() };
        let shaped = custom(&[[32, 48], [96, 88]]);
        assert_eq!([0, 1, 16, 32, 64, 96, 127, 200].map(|vel| shaped.apply(vel)), [0, 2, 24, 48, 68, 88, 127, 127]);
        for vel in [1, 64, 127] {
            assert_eq!(custom(&[]).apply(vel), vel, "no points is linear");
        }
        // Points at the ends take the place of [0, 0] and [127, 127]; a struck key still sounds.
        let flat = custom(&[[0, 0], [64, 0], [127, 100]]);
        assert_eq!([1, 64, 127].map(|vel| flat.apply(vel)), [1, 1, 100]);
    }

    /// Part of the one test below.
    fn toolbars(s: &mut Session) {
        s.execute("options.reset", &json!({})).unwrap();
        let group = |s: &mut Session, p: Value| s.execute("view.toolbars", &p);
        assert!(views::TOOLBARS.iter().all(|group| toolbar_shown(group.0)));
        assert_eq!(group(s, json!({"group": "snap"})).unwrap(), json!({"group": "snap", "shown": false, "hidden": ["snap"]}));
        assert!(!toolbar_shown("snap") && toolbar_shown("tempo") && !s.view.tools.toolbars, "a group is hidden without opening the list");
        group(s, json!({"group": "tempo", "shown": false})).unwrap();
        reload();
        assert_eq!(json!(stored().hidden_toolbars), json!(["snap", "tempo"]), "and a later run finds it on disk");
        assert_eq!(group(s, json!({"group": "snap"})).unwrap()["shown"], true);
        assert!(toolbar_shown("snap") && !toolbar_shown("tempo"));
        // A group that does not exist is an error from the command, and is dropped from a file.
        assert!(matches!(group(s, json!({"group": "nope"})), Err(Error::BadParam(_))));
        assert_eq!(s.execute("options.set", &json!({"hidden_toolbars": ["nope", "seek"]})).unwrap()["hidden_toolbars"], json!(["seek"]));
    }

    /// Part of the one test below.
    fn recents(s: &mut Session) {
        s.execute("options.reset", &json!({})).unwrap();
        let dir = std::env::temp_dir().join(format!("loopcraft-recent-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = |name: &str| dir.join(name).to_string_lossy().into_owned();
        let listed = |s: &mut Session| -> Vec<String> {
            let list = s.execute("file.recent", &json!({})).unwrap();
            list["recent"].as_array().unwrap().iter().map(|entry| entry["path"].as_str().unwrap().to_string()).collect()
        };
        // A session that does not keep the list (a headless run, every other test) leaves it alone.
        s.execute("file.save", &json!({"path": path("quiet")})).unwrap();
        assert!(listed(s).is_empty() && reopen().is_none());

        // Saved and opened projects go first, each once, and a later run finds them on disk.
        s.keep_recent = true;
        for name in ["one", "two", "one"] {
            s.execute("file.save", &json!({"path": path(name)})).unwrap();
        }
        s.execute("file.open", &json!({"path": path("quiet.loopproj")})).unwrap();
        let all = [path("quiet.loopproj"), path("one.loopproj"), path("two.loopproj")];
        assert_eq!(listed(s), all);
        reload();
        assert_eq!(stored().recent_projects, all);
        assert!(reopen().is_none(), "only when asked for");
        s.execute("options.set", &json!({"reopen_last": true})).unwrap();
        assert_eq!(reopen(), Some(path("quiet.loopproj")));
        // The welcome window is for a start on nothing: an opened project comes first, and it can be turned off.
        assert!(welcome(false) && !welcome(true));
        s.execute("options.set", &json!({"show_welcome": false})).unwrap();
        reload();
        assert!(!welcome(false), "and a later run finds that on disk");
        s.execute("options.set", &json!({"show_welcome": true})).unwrap();

        // By index it opens; one that is gone is taken off the list, with an error that says so.
        s.execute("file.recent", &json!({"index": 2})).unwrap();
        assert_eq!((s.path.clone(), listed(s).first().cloned()), (Some(path("two.loopproj")), Some(path("two.loopproj"))));
        std::fs::remove_file(path("quiet.loopproj")).unwrap();
        s.execute("transport.tempo", &json!({"bpm": 77})).unwrap();
        let Err(Error::Io(why)) = s.execute("file.recent", &json!({"index": 1})) else { panic!("a missing project opened") };
        assert!(why.contains("taken off the list") && s.project.tempo == 77.0, "{why}");
        assert_eq!(listed(s), [path("two.loopproj"), path("one.loopproj")]);
        // The list holds so many: the oldest go.
        for n in 0..MAX_RECENT + 2 {
            s.execute("file.save", &json!({"path": path(&format!("v{n}"))})).unwrap();
        }
        assert_eq!((listed(s).len(), listed(s).first().cloned()), (MAX_RECENT, Some(path(&format!("v{}.loopproj", MAX_RECENT + 1)))));
        assert!(s.execute("file.recent", &json!({"index": 99})).is_err());
        // Resetting the preferences leaves the list alone; clearing it is its own command.
        s.execute("options.reset", &json!({})).unwrap();
        assert_eq!(listed(s).len(), MAX_RECENT);
        assert_eq!(s.execute("file.recent", &json!({"clear": true})).unwrap(), json!({"recent": []}));
        s.keep_recent = false;
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn metronome_follows_its_insert_through_mixer_edits_and_history() {
        let mut s = Session::default();
        s.execute("mixer.set", &json!({"insert": 5, "name": "Click", "volume": 0.25, "muted": true})).unwrap();
        s.execute("options.set", &json!({"metronome_track": 5})).unwrap();
        let check = |s: &Session, destination: Option<usize>| {
            assert_eq!(s.with_renderer(|r| r.metronome_track), destination);
            assert_eq!(s.prefs().metronome_track, destination.unwrap_or(0) as i32);
            if let Some(i) = destination {
                let track = &s.project.mixer[i];
                assert!(track.name == "Click" && track.muted && track.volume == 0.25);
                assert!(s.project.channels.iter().all(|channel| channel.insert != i));
            }
        };
        for (cmd, params, destination) in [
            ("mixer.moveInsert", json!({"insert": 5, "to": 3}), Some(3)),
            ("mixer.addInsert", json!({"after": 0}), Some(4)),
            ("edit.undo", json!({}), Some(3)),
            ("edit.undo", json!({}), Some(5)),
            ("edit.redo", json!({}), Some(3)),
            ("edit.redo", json!({}), Some(4)),
            ("mixer.removeInsert", json!({"insert": 4}), None),
            ("edit.undo", json!({}), Some(4)),
            ("edit.redo", json!({}), None),
        ] {
            s.execute(cmd, &params).unwrap();
            check(&s, destination);
        }
        // A deliberate choice of Output supersedes the deleted track, even if it comes back.
        s.execute("options.set", &json!({"metronome_track": 0})).unwrap();
        s.execute("edit.undo", &json!({})).unwrap();
        check(&s, None);

        // Moving identical empty inserts is undoable too.
        s.execute("options.set", &json!({"metronome_track": 8})).unwrap();
        for to in [9, 10] {
            s.execute("mixer.moveInsert", &json!({"to": to, "insert": to - 1, "drag": "move"})).unwrap();
            assert_eq!(s.with_renderer(|r| r.metronome_track), Some(to));
        }
        s.execute("edit.undo", &json!({})).unwrap();
        assert_eq!(s.with_renderer(|r| r.metronome_track), Some(8));
        s.execute("script.run", &json!({"text": "mixer.moveInsert {\"insert\":8,\"to\":9}"})).unwrap();
        assert_eq!(s.with_renderer(|r| r.metronome_track), Some(9));
        s.execute("edit.undo", &json!({})).unwrap();
        assert_eq!(s.with_renderer(|r| r.metronome_track), Some(8));
    }

    #[test]
    fn metronome_stays_on_a_track_that_is_reset() {
        let mut s = Session::default();
        s.execute("options.set", &json!({"metronome_track": 5, "metronome": true})).unwrap();
        s.execute("mixer.set", &json!({"insert": 5, "volume": 0.3})).unwrap();
        s.execute("mixer.reset", &json!({"insert": 5})).unwrap();
        assert_eq!(s.with_renderer(|r| r.metronome_track), Some(5));
        let rendered = |s: &mut Session| {
            s.with_renderer(|r| {
                r.stop();
                r.play();
                let mut block = [0.0; 512];
                r.render(&mut block);
                block.iter().any(|&sample| sample != 0.0)
            })
        };
        assert!(rendered(&mut s));
        s.execute("mixer.set", &json!({"insert": 5, "muted": true})).unwrap();
        assert_eq!(s.with_renderer(|r| r.metronome_track), Some(5));
        assert!(!rendered(&mut s));
    }

    #[test]
    fn metronome_reverts_with_the_saved_mixer_order() {
        let mut s = Session::default();
        let dir = autosave::data_dir().unwrap();
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("click.loopproj");
        s.execute("mixer.set", &json!({"insert": 5, "name": "Click", "muted": true})).unwrap();
        s.execute("file.save", &json!({"path": path})).unwrap();
        s.execute("options.set", &json!({"metronome_track": 5, "metronome": true})).unwrap();
        let move_click = |s: &mut Session| {
            s.execute("mixer.moveInsert", &json!({"insert": 5, "to": 3})).unwrap();
            assert_eq!(s.with_renderer(|r| r.metronome_track), Some(3));
        };
        move_click(&mut s);
        let settings = s.execute("options.set", &json!({"typing_keyboard": false})).unwrap();
        assert_eq!(settings["metronome_track"], 3);
        reload();
        assert_eq!(stored().metronome_track, 5);
        s.execute("file.revert", &json!({})).unwrap();
        assert_eq!(s.project.mixer[5].name, "Click");
        s.with_renderer(|r| {
            assert_eq!(r.metronome_track, Some(5));
            assert!(r.metronome);
            r.play();
            let mut block = [0.0; 512];
            r.render(&mut block);
            assert!(block.iter().all(|&sample| sample == 0.0));
        });

        // A headless save (a CLI batch on a copy) leaves the user's click where it was.
        move_click(&mut s);
        let copy = dir.join("click-copy.loopproj");
        s.execute("file.save", &json!({"path": copy})).unwrap();
        reload();
        assert_eq!(stored().metronome_track, 5);
        assert_eq!(s.with_renderer(|r| r.metronome_track), Some(3));
        // Reverting the copy finds the track where the copy has it, still without the shared slot.
        s.execute("file.revert", &json!({})).unwrap();
        assert_eq!(s.with_renderer(|r| r.metronome_track), Some(3));
        assert_eq!(s.project.mixer[3].name, "Click");
        reload();
        assert_eq!(stored().metronome_track, 5);
        s.execute("file.open", &json!({"path": path})).unwrap();
        assert_eq!(s.with_renderer(|r| r.metronome_track), Some(5));
        std::fs::remove_file(copy).unwrap();

        // Saved where the user works, the click's slot moves with its track.
        s.keep_recent = true;
        move_click(&mut s);
        s.execute("file.save", &json!({})).unwrap();
        s.execute("mixer.removeInsert", &json!({"insert": 3})).unwrap();
        s.execute("file.revert", &json!({})).unwrap();
        assert_eq!(s.with_renderer(|r| r.metronome_track), Some(3));
        assert!(s.project.mixer[3].muted);
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn metronome_chosen_after_an_unsaved_move_reverts_with_its_track() {
        let mut s = Session::default();
        let dir = autosave::data_dir().unwrap();
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("click-chosen.loopproj");
        s.execute("mixer.set", &json!({"insert": 5, "name": "Click", "muted": true})).unwrap();
        s.execute("file.save", &json!({"path": path})).unwrap();
        s.execute("mixer.moveInsert", &json!({"insert": 5, "to": 3})).unwrap();
        // Chosen where the track is now: it is played there, and remembered where the file has it.
        let chosen = s.execute("options.set", &json!({"metronome_track": 3, "metronome": true})).unwrap();
        assert_eq!(chosen["metronome_track"], 3);
        assert_eq!(s.with_renderer(|r| r.metronome_track), Some(3));
        assert_eq!(s.execute("options.set", &json!({"typing_keyboard": false})).unwrap()["metronome_track"], 3);
        reload();
        assert_eq!(stored().metronome_track, 5);
        s.execute("file.revert", &json!({})).unwrap();
        assert_eq!(s.project.mixer[5].name, "Click");
        s.with_renderer(|r| {
            assert_eq!(r.metronome_track, Some(5));
            assert!(r.metronome);
            r.play();
            let mut block = [0.0; 512];
            r.render(&mut block);
            assert!(block.iter().all(|&sample| sample == 0.0), "the click stays on its muted track");
        });

        // A track the file does not have yet plays the click, but is remembered as the direct
        // output until the project is saved with it: reverting drops it and the click goes there.
        let add_click = |s: &mut Session| {
            s.execute("mixer.addInsert", &json!({"after": 0})).unwrap();
            assert_eq!(s.execute("options.set", &json!({"metronome_track": 1})).unwrap()["metronome_track"], 1);
            assert_eq!(s.with_renderer(|r| r.metronome_track), Some(1));
            assert_eq!(s.execute("options.set", &json!({"typing_keyboard": true})).unwrap()["metronome_track"], 1);
            reload();
            assert_eq!(stored().metronome_track, 0);
        };
        add_click(&mut s);
        s.execute("file.revert", &json!({})).unwrap();
        assert_eq!(s.with_renderer(|r| r.metronome_track), None);
        assert_eq!(s.execute("options.get", &json!({})).unwrap()["metronome_track"], 0);
        // Saved with it where the user works, the track's slot is remembered.
        s.keep_recent = true;
        add_click(&mut s);
        s.execute("file.save", &json!({})).unwrap();
        reload();
        assert_eq!(stored().metronome_track, 1);
        s.execute("file.revert", &json!({})).unwrap();
        assert_eq!(s.with_renderer(|r| r.metronome_track), Some(1));
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn pattern_export_omits_the_routed_metronome() {
        let mut s = Session::default();
        s.execute("note.add", &json!({"channel": 0, "start": 96, "key": 60, "len": 48})).unwrap();
        let path = autosave::data_dir().unwrap().join("metronome.wav");
        let export = |s: &mut Session, on| {
            s.execute("options.set", &json!({"metronome": on, "metronome_track": 2})).unwrap();
            s.execute("file.export", &json!({"path": path, "mode": "pattern", "bits": 32, "sample_rate": 8000})).unwrap();
            loopcraft_audiofile::decode(std::fs::read(&path).unwrap(), Some("wav")).unwrap()
        };
        let music = export(&mut s, false);
        let with_click = export(&mut s, true);
        assert!(music.peak() > 0.01);
        assert!(with_click == music, "enabling the routed click changed the exported audio");
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn preferences_round_trip_clamp_and_survive_bad_input() {
        let path = file().unwrap();
        assert!(path.starts_with(std::env::temp_dir()), "tests never touch the real user folder");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let _ = std::fs::remove_file(&path);
        reload();
        let mut s = Session::default();
        assert_eq!(s.execute("options.get", &json!({})).unwrap(), json!(Prefs::default()));

        // Round trip: set, read back, and a later run finds it on disk.
        let mut wanted = json!({
            "theme": "light", "layout": "windows", "metronome": true, "typing_keyboard": false, "record_audio": true, "output_device": "Speakers", "input_device": "Mic",
            "precount": true, "start_on_input": true, "blend_notes": false, "loop_record": false, "step_edit": true, "auto_scroll": false, "record_automation": true,
            "buffer_size": 256, "sample_rate": 44100, "ui_scale": 1.25, "autosave_secs": 60, "default_tempo": 96.0,
            "midi_inputs": ["Keys", "Pads"], "midi_velocity": {"Keys": {"curve": "soft", "amount": 0.25}}, "shortcuts": {"file.save": "Ctrl+K"}, "script_shortcuts": {}, "hidden_toolbars": ["snap"],
            "backups_keep": 3, "backup_folder": "", "favorite_plugins": ["pluck"], "hidden_plugins": ["delay"],
            "background": "grid", "background_tone": "mint", "groups": true,
            "recent_projects": ["a.loopproj", "b.loopproj"], "reopen_last": true, "show_welcome": false,
            "high_contrast": true, "reduce_motion": true, "version": PREFS_VERSION,
        });
        // (More than one `json!` takes at once.)
        let recording = json!({"precount_bars": 2, "punch": true, "record_steps": true, "smooth_scroll": true, "remember_start": true, "play_on_record": true, "disarm_on_stop": true, "input_channel": 2, "input_stereo": false, "mono_files": false, "record_offset_ms": 3.5, "record_bits": 32, "monitor_track": 4, "metronome_track": -1});
        let midi = json!({
            "midi_output_port": "Synth", "midi_rack_preview": 10, "midi_remote": true, "midi_output": true, "midi_sync": false,
            "midi_clock_in": true, "midi_timecode": true, "timecode_fps": 30, "auto_accept": false,
            "global_links": [{"channel": 1, "cc": 20, "target": {"type": "insert-volume", "insert": 0}}],
        });
        let installed = json!({"plugin_folders": [], "favorite_installed": ["clap:c:/p/keys.clap:keys"], "hidden_installed": []});
        for more in [
            recording,
            midi,
            installed,
            json!({"always_piano_roll": true, "piano_roll_at_click": true, "position_in_time": true, "metronome_sound": "cowbell"}),
        ] {
            wanted.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
        }
        assert_eq!(s.execute("options.set", &wanted).unwrap(), wanted);
        assert_eq!(s.execute("options.get", &json!({})).unwrap(), wanted);
        assert!(
            s.metronome
                && !s.typing_keyboard
                && s.record_audio
                && s.view.theme == Theme::Light
                && s.with_renderer(|r| r.metronome && r.click_sound == ClickSound::Cowbell)
        );
        assert_eq!(s.record.precount_bars, 2);
        assert!(s.record.precount && s.record.step_edit && !s.record.blend_notes && !s.record.auto_scroll && s.record.smooth_scroll && s.record.remember_start);
        assert!(!s.can_undo() && !s.dirty, "preferences are not project edits");
        reload();
        let mut next = Session::default();
        next.apply_prefs(&stored());
        assert_eq!(json!(next.prefs()), wanted);
        assert_eq!(next.with_renderer(|r| r.metronome_track), Some(0));
        assert!(!path.with_extension("json.tmp").exists());
        // New projects start at the chosen tempo.
        next.execute("file.new", &json!({})).unwrap();
        assert_eq!(next.project.tempo, 96.0);
        next.execute("options.set", &json!({"default_tempo": Prefs::default().default_tempo})).unwrap();

        // The existing option commands and the preferences are one state.
        next.execute("options.metronome", &json!({"on": false})).unwrap();
        assert_eq!(next.execute("options.get", &json!({})).unwrap()["metronome"], false);
        // The metronome's track reaches the renderer; 0 is straight to the output.
        assert_eq!(next.execute("options.set", &json!({"metronome_track": 3})).unwrap()["metronome_track"], 3);
        assert_eq!(next.with_renderer(|r| r.metronome_track), Some(3));
        next.execute("options.set", &json!({"metronome_track": 99999})).unwrap();
        assert_eq!(next.with_renderer(|r| r.metronome_track), Some(loopcraft_project::MAX_INSERTS));
        next.execute("options.set", &json!({"metronome_track": 0})).unwrap();
        assert_eq!(next.with_renderer(|r| r.metronome_track), None);
        // Choosing its sound leaves it on or off; the renderer clicks with it.
        assert_eq!(next.execute("options.metronome", &json!({"sound": "wood"})).unwrap(), json!({"on": false, "sound": "wood"}));
        assert_eq!(next.execute("options.metronome", &json!({"on": true, "sound": "tick"})).unwrap(), json!({"on": true, "sound": "tick"}));
        assert!(next.with_renderer(|r| r.metronome && r.click_sound == ClickSound::Tick) && stored().metronome_sound == ClickSound::Tick);
        assert!(next.execute("options.metronome", &json!({"sound": "gong"})).is_err() && next.metronome);

        // Clamping; 0 stays "device default".
        let before = revision();
        let out =
            next.execute("options.set", &json!({"buffer_size": 3, "sample_rate": 999_999, "ui_scale": 40, "autosave_secs": 0, "default_tempo": 5000})).unwrap();
        assert_eq!(
            (&out["buffer_size"], &out["sample_rate"], &out["ui_scale"], &out["autosave_secs"], &out["default_tempo"]),
            (&json!(16), &json!(192_000), &json!(2.5), &json!(5), &json!(522.0))
        );
        assert!(revision() > before);
        let out = next
            .execute(
                "options.set",
                &json!({"record_offset_ms": -9999, "input_channel": 999, "monitor_track": 99999, "midi_rack_preview": 200, "precount_bars": 9}),
            )
            .unwrap();
        assert_eq!(
            (&out["record_offset_ms"], &out["input_channel"], &out["monitor_track"], &out["midi_rack_preview"], &out["precount_bars"]),
            (&json!(-MAX_OFFSET_MS), &json!(63), &json!(126), &json!(16), &json!(4))
        );
        assert_eq!(next.execute("options.set", &json!({"precount_bars": 0})).unwrap()["precount_bars"], 1);
        let out = next.execute("options.set", &json!({"buffer_size": 0, "sample_rate": 0, "output_device": "x".repeat(1000)})).unwrap();
        assert_eq!((&out["buffer_size"], &out["sample_rate"], out["output_device"].as_str().unwrap().len()), (&json!(0), &json!(0), MAX_NAME));

        // An unknown key or a wrong value is an error that names it, and changes nothing.
        let kept = next.prefs();
        for (bad, says) in [
            (json!({"volume": 1, "theme": "dark"}), "volume"),
            (json!({"theme": "neon"}), "neon"),
            (json!({"buffer_size": -4}), "-4"),
            (json!({"metronome": "yes"}), "yes"),
            (json!({"record_bits": 20}), "20"),
            (json!({"record_bits": "24"}), "\"24\""),
            (json!([1]), "object"),
        ] {
            let Err(Error::BadParam(why)) = next.execute("options.set", &bad) else { panic!("{bad} was accepted") };
            assert!(why.contains(says), "{why}");
            assert_eq!(next.prefs(), kept);
        }
        assert!(next.execute("options.theme", &json!({"theme": "neon"})).is_err() && next.view.settings.is_none());

        // The settings commands open the window on their tab.
        for tab in Tab::ALL {
            assert_eq!(next.execute(&format!("options.{}", tab.id()), &json!({})).unwrap()["settings"], tab.id());
            assert_eq!((next.view.settings, &next.inspect()["view"]["settings"]), (Some(tab), &json!(tab.id())));
        }
        assert_eq!(next.execute("options.theme", &json!({"theme": "dark"})).unwrap()["theme"], "dark");
        assert_eq!(stored().theme, Theme::Dark);

        // Files from other versions load; a damaged one is ignored, not fatal.
        std::fs::write(&path, br#"{"version": 2, "theme": "light", "buffer_size": 1, "record_bits": 20, "from_the_future": [1, 2]}"#).unwrap();
        reload();
        assert_eq!(stored(), Prefs { theme: Theme::Light, buffer_size: 16, ..Prefs::default() });
        // Shortcuts for commands that do not exist, and ones that are not shortcuts, are dropped.
        std::fs::write(&path, br#"{"shortcuts": {"no.such": "Ctrl+K", "file.save": "Ctrl+", "file.open": "Shift+Ctrl+J", "edit.undo": ""}}"#).unwrap();
        reload();
        assert_eq!(json!(stored().shortcuts), json!({"file.open": "Ctrl+Shift+J", "edit.undo": ""}));
        // A file from before version 2 had another default theme: it starts on Charcoal once; a
        // theme of earlier versions that is gone loads as Charcoal; one from before version 3
        // starts on the tiled desk once. After that the choice holds.
        use crate::views::Layout::{Tiled, Windows};
        for (file, theme, layout) in [
            (&br#"{"theme": "dark"}"#[..], Theme::Charcoal, Tiled),
            (br#"{"version": 2, "theme": "slate"}"#, Theme::Charcoal, Tiled),
            (br#"{"version": 2, "theme": "dark", "layout": "windows"}"#, Theme::Dark, Tiled),
            (br#"{"version": 3, "theme": "dark", "layout": "windows"}"#, Theme::Dark, Windows),
        ] {
            std::fs::write(&path, file).unwrap();
            reload();
            assert_eq!((stored().theme, stored().layout, stored().version), (theme, layout, PREFS_VERSION));
        }
        // Before version 4 every file named interface scale, high contrast and reduce motion (an
        // ordinary exit wrote them all): as they came (100%, off, off), each follows the system
        // now, set otherwise it holds. From version 4 on what a file names holds, 100% and off
        // included; what it does not name, or names as null, follows the system.
        let sight = |prefs: Prefs| (prefs.ui_scale, prefs.high_contrast, prefs.reduce_motion);
        for (file, wanted) in [
            (&br#"{"version": 3, "ui_scale": 1.0, "high_contrast": false, "reduce_motion": false}"#[..], (None, None, None)),
            (br#"{"version": 2, "ui_scale": 1.5, "high_contrast": true, "reduce_motion": true}"#, (Some(1.5), Some(true), Some(true))),
            (br#"{"version": 3, "ui_scale": 1.0, "high_contrast": true, "reduce_motion": false}"#, (None, Some(true), None)),
            (br#"{"version": 4, "ui_scale": 1.0, "high_contrast": false, "reduce_motion": false}"#, (Some(1.0), Some(false), Some(false))),
            (br#"{"version": 4, "theme": "dark"}"#, (None, None, None)),
            (br#"{"version": 4, "ui_scale": null, "high_contrast": null}"#, (None, None, None)),
        ] {
            std::fs::write(&path, file).unwrap();
            reload();
            assert_eq!(sight(stored()), wanted, "{}", String::from_utf8_lossy(file));
        }
        // A whole file as version 3 wrote it on exit: the three follow the system, the rest is kept.
        let mut old = json!(Prefs { metronome: true, autosave_secs: 60, theme: Theme::Light, layout: Windows, ..Prefs::default() });
        for (key, value) in [("version", json!(3)), ("ui_scale", json!(1.0)), ("high_contrast", json!(false)), ("reduce_motion", json!(false))] {
            old[key] = value;
        }
        std::fs::write(&path, serde_json::to_vec(&old).unwrap()).unwrap();
        reload();
        let read = stored();
        assert_eq!(sight(read.clone()), (None, None, None));
        assert_eq!(read, Prefs { metronome: true, autosave_secs: 60, theme: Theme::Light, layout: Windows, ..Prefs::default() });
        assert_eq!(read.version, PREFS_VERSION);
        // null hands a setting back to the system.
        let mut follows = Session::default();
        follows.execute("options.set", &json!({"ui_scale": 2.0, "high_contrast": true, "reduce_motion": false})).unwrap();
        assert_eq!(sight(stored()), (Some(2.0), Some(true), Some(false)));
        let out = follows.execute("options.set", &json!({"ui_scale": null, "high_contrast": null, "reduce_motion": null})).unwrap();
        assert_eq!((sight(stored()), &out["high_contrast"]), ((None, None, None), &Value::Null));
        // The layout switched is kept.
        let mut desk = Session::default();
        desk.execute("view.layout", &json!({"tiled": false})).unwrap();
        assert_eq!((desk.view.layout, stored().layout), (Windows, Windows));
        desk.execute("view.layout", &json!({})).unwrap();
        assert_eq!((desk.view.layout, stored().layout), (Tiled, Tiled));
        for damaged in [&b"{ damaged"[..], br#"{"theme": 7}"#, b""] {
            std::fs::write(&path, damaged).unwrap();
            reload();
            assert_eq!(stored(), Prefs::default());
        }

        shortcuts(&mut next);
        velocities(&mut next);
        toolbars(&mut next);
        recents(&mut next);
        workspace::tests::preferences(&mut next);
        assert_eq!(next.execute("options.reset", &json!({})).unwrap(), json!(Prefs::default()));
        assert_eq!((next.view.theme, serde_json::from_slice::<Prefs>(&std::fs::read(&path).unwrap()).unwrap()), (Theme::Charcoal, Prefs::default()));
        std::fs::remove_file(&path).unwrap();

        // A directory at the file destination makes the save fail on every platform.
        std::fs::create_dir(&path).unwrap();
        let out = next.execute("options.metronome", &json!({"sound": "wood"})).unwrap();
        assert!(out["warning"].as_str().unwrap().contains("not saved"));
        assert_eq!(out["sound"], "wood");
        assert_eq!(next.with_renderer(|r| r.click_sound), ClickSound::Wood);
        std::fs::remove_dir(&path).unwrap();
        reload();
    }
}
