//! The settings window (Options ▸ Audio / MIDI / General / Theme settings and Keyboard shortcuts)
//! and the part of the app that follows the preferences: UI scale, high contrast and reduce motion
//! (each as set, else as the system's own setting says), autosave interval and, through the hosts,
//! the audio devices and MIDI input ports.
//!
//! The window owns no settings. Every control sends `options.set`, so a person, an agent and the
//! saved file all go through the same validation; what the engine then holds is applied here once
//! per change (see [`sync`]), whether it came from this window or from a command.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::sync::Arc;

use egui::{Align2, Pos2, Rect, Sense, Ui, pos2, vec2};
use loopcraft_audio::ClickSound;
use loopcraft_engine::prefs::{self, Tab};
use loopcraft_engine::{COMMANDS, Theme};
use loopcraft_midi::sync::SyncMessage;
use loopcraft_project::PITCH_BEND;
use serde_json::{Value, json};

use crate::midi::{MidiEvent, MidiInputHost, MidiOutputHost};
use crate::theme as t;
use crate::widgets::{self, Icon, LINE, list, text_button};
use crate::{AudioSettingsHost, Bound, LoopcraftApp, SystemSettingsHost, SystemSight, control};

const SIZE: egui::Vec2 = vec2(480.0, 450.0);
const PAD: f32 = 12.0;
const ROW: f32 = 30.0;
const LABEL_W: f32 = 124.0;
/// How long the test tone sounds, in seconds.
const TONE: f64 = 0.4;

pub(crate) struct State {
    host: Option<Box<dyn AudioSettingsHost>>,
    /// The preferences revision that has been applied; `None` applies them on the next frame.
    seen: Option<u64>,
    /// The audio settings last handed to the host, and what it opened (or why it could not).
    applied: Option<Value>,
    opened: Option<Result<String, String>>,
    /// Whether the host is currently opening an audio output in the background.
    opening: bool,
    /// What the host delivers now comes from it alone, not from a change of settings the user
    /// waits for (it opened the output again by itself): a failure as the last is not said again.
    unasked: bool,
    /// The output is known not to play: the status line said so, and says when it is back.
    down: bool,
    /// Times the host said it opened the output: each may be at another rate than the last.
    pub outputs: u64,
    /// The failure the status line last said.
    said: Option<String>,
    midi: Option<Box<dyn MidiInputHost>>,
    /// The MIDI input ports last handed to the host to open.
    midi_applied: Option<BTreeSet<String>>,
    /// The MIDI input ports connected when they were last listed, and when they are listed next
    /// (see [`hotplug`]).
    midi_seen: Option<BTreeSet<String>>,
    midi_scan: f64,
    /// Newly connected inputs waiting for an Enable or Dismiss response, oldest scan first.
    midi_pending: VecDeque<String>,
    midi_error: Option<(String, String)>,
    /// The last [`HEARD`] messages from the MIDI inputs, oldest first, as the MIDI tab's monitor lists them.
    heard: VecDeque<(Arc<str>, MidiEvent)>,
    /// How many messages the monitor has ever listed: the newest is number `heard_count - 1`.
    heard_count: u64,
    midi_out: Option<Box<dyn MidiOutputHost>>,
    /// The MIDI output port last handed to the host to open.
    midi_out_applied: Option<String>,
    /// Where the system's accessibility settings come from, and what they last said.
    system_host: Option<Box<dyn SystemSettingsHost>>,
    system: SystemSight,
    /// The preferences revision, system settings and (where it carries the text size) window
    /// scale that interface scale, high contrast and reduce motion were last applied from; `None`
    /// applies them before the next frame is drawn.
    sight_seen: Option<(u64, SystemSight, Option<f32>)>,
    /// The window's own scale apart from the text size, where it carries that.
    window_scale: WindowScale,
    /// When (input time, seconds) the workspace began waiting for the system's first answer.
    system_wait: Option<f64>,
    /// The workspace has been drawn: the system's settings no longer hold it back.
    workspace_drawn: bool,
    /// Audio output, audio input, MIDI input and MIDI output names, listed when a device tab opens and on Rescan.
    devices: Option<[Vec<String>; 4]>,
    /// The command or script whose shortcut cell is waiting for a key combination.
    pub(crate) capture: Option<Bound>,
    /// What the Keyboard tab's list is narrowed to.
    search: String,
    /// The user's scripts as the Keyboard tab lists them, and when they were read (see [`scripts`]).
    scripts: Option<(f64, Vec<String>)>,
    /// Seconds between recovery copies.
    pub autosave_secs: f64,
    /// The test tone that is sounding: when to end it, and its channel's ID.
    tone: Option<(f64, u32)>,
    /// The display being dragged (the default tempo, the recording offset) and its number so far;
    /// written to its setting on release.
    number_drag: Option<(egui::Id, f64)>,
    /// The MIDI input port whose custom velocity curve is open to shape on the MIDI tab.
    velocity_port: Option<String>,
    /// The point of that curve held by the pointer: its index, where it was and where the press
    /// was. It moves as the pointer does and is written when let go.
    curve_drag: Option<(usize, [u8; 2], Pos2)>,
    /// The selected point of that curve, by its struck velocity (the first when none is).
    curve_point: Option<u8>,
    /// How hard a key was last struck on each MIDI input port: its curve shows where it lands.
    pub(crate) struck: BTreeMap<std::sync::Arc<str>, u8>,
}

impl State {
    /// Follows the preferences from the next change on; what is saved is not applied (the
    /// snapshot harness and tests look the same on every machine).
    pub fn new() -> Self {
        State {
            host: None,
            seen: Some(prefs::revision()),
            applied: None,
            opened: None,
            opening: false,
            unasked: false,
            down: false,
            outputs: 0,
            said: None,
            midi: None,
            midi_applied: None,
            midi_seen: None,
            midi_scan: 0.0,
            midi_pending: VecDeque::new(),
            midi_error: None,
            heard: VecDeque::new(),
            heard_count: 0,
            midi_out: None,
            midi_out_applied: None,
            system_host: None,
            system: SystemSight::default(),
            sight_seen: Some((prefs::revision(), SystemSight::default(), None)),
            window_scale: WindowScale::default(),
            system_wait: None,
            workspace_drawn: false,
            devices: None,
            capture: None,
            search: String::new(),
            scripts: None,
            autosave_secs: f64::from(prefs::Prefs::default().autosave_secs),
            tone: None,
            number_drag: None,
            velocity_port: None,
            curve_drag: None,
            curve_point: None,
            struck: BTreeMap::new(),
        }
    }

    /// For hosts with a real user: the saved preferences apply from the first frame, audio included.
    pub fn attach(&mut self, host: Box<dyn AudioSettingsHost>) {
        self.host = Some(host);
        (self.seen, self.sight_seen) = (None, None);
    }

    /// The MIDI input ports the saved preferences switch on open from the first frame.
    pub fn attach_midi(&mut self, host: Box<dyn MidiInputHost>) {
        self.midi = Some(host);
        self.seen = None;
    }

    /// The MIDI output port the saved preferences name opens from the first frame.
    pub fn attach_midi_output(&mut self, host: Box<dyn MidiOutputHost>) {
        self.midi_out = Some(host);
        self.seen = None;
    }

    /// Interface scale, high contrast and reduce motion follow the system's settings from the
    /// first frame, where the user did not set them.
    pub fn attach_system(&mut self, host: Box<dyn SystemSettingsHost>) {
        self.system_host = Some(host);
        (self.seen, self.sight_seen) = (None, None);
    }

    pub fn persistent(&self) -> bool {
        self.host.is_some()
    }

    /// How late what is played is heard, as far as the open output says.
    pub fn output_latency(&self) -> Option<crate::Latency> {
        self.host.as_ref().and_then(|host| host.latency())
    }

    /// What arrived on the MIDI inputs since the last frame. The monitor keeps it too, before
    /// anything acts on it.
    pub fn midi_events(&mut self) -> Vec<(Arc<str>, MidiEvent)> {
        let events = self.midi.as_mut().map(|host| host.poll()).unwrap_or_default();
        for (port, event) in &events {
            self.note_message(port, *event);
        }
        events
    }

    fn note_message(&mut self, port: &Arc<str>, event: MidiEvent) {
        // The clock comes 24 times a beat: listed, it would push out everything else.
        if !matches!(event, MidiEvent::Sync { message: SyncMessage::Clock, .. }) {
            if self.heard.len() == HEARD {
                self.heard.pop_front();
            }
            self.heard.push_back((port.clone(), event));
            self.heard_count += 1;
        }
    }

    /// A pending reconnect drains the old inputs later in this frame, with disabled ports
    /// restricted to cleanup. Leave their queued events for that drain.
    pub fn midi_reconnect_pending(&self, session: &loopcraft_engine::Session) -> bool {
        self.midi.is_some() && self.seen != Some(prefs::revision()) && self.midi_applied.as_ref() != Some(&session.prefs().midi_inputs)
    }

    /// Sends one message to the MIDI output port, where there is one.
    pub fn midi_send(&mut self, message: &[u8]) {
        if let Some(host) = self.midi_out.as_mut() {
            host.send(message);
        }
    }

    /// Tells the MIDI output where the transport is and what its sync sends.
    pub fn midi_cue(&mut self, cue: loopcraft_midi::sync::Cue) {
        if let Some(host) = self.midi_out.as_mut() {
            host.cue(cue);
        }
    }

    /// Lists the audio and MIDI devices again and reopens them.
    fn rescan(&mut self) {
        (self.devices, self.applied, self.opening, self.midi_applied, self.midi_out_applied, self.seen) = (None, None, false, None, None, None);
    }
}

/// While a shortcut cell waits, the computer keyboard is its alone: the next combination is
/// bound, Esc backs out, Backspace or Delete leaves the command (or script) without a shortcut.
/// Returns whether a cell was waiting, so that nothing else acts on what was pressed.
pub fn capture(app: &mut LoopcraftApp, ctx: &egui::Context) -> bool {
    use egui::{Event, Key};
    if app.session.view.settings != Some(Tab::Keyboard) {
        // (And the tab reads the scripts afresh when it opens again.)
        (app.settings.capture, app.settings.scripts) = (None, None);
    }
    if app.settings.capture.is_none() {
        return false;
    }
    // A modifier going down on its own is the start of a combination, not one: wait for its key.
    let alone = [Key::ShiftLeft, Key::ShiftRight, Key::ControlLeft, Key::ControlRight, Key::AltLeft, Key::AltRight, Key::SuperLeft, Key::SuperRight];
    let (pressed, clipboard) = ctx.input_mut(|i| {
        let pressed = i.events.iter().find_map(|e| match e {
            // macOS's Control key has no spelling here (Ctrl is its Command key): wait for another.
            Event::Key { key, pressed: true, repeat: false, modifiers, .. } if !alone.contains(key) && (modifiers.command || !modifiers.ctrl) => {
                Some((*key, *modifiers))
            }
            _ => None,
        });
        // The desktop's window system hands its copy, cut and paste combinations (Ctrl+C,
        // Ctrl+Insert, …) over as what they do, the keys pressed lost: there is nothing to bind.
        let clipboard = i.events.iter().any(|e| matches!(e, Event::Copy | Event::Cut | Event::Paste(_)));
        i.events.retain(|e| !matches!(e, Event::Key { .. } | Event::Text(_) | Event::Copy | Event::Cut | Event::Paste(_)));
        (pressed, clipboard)
    });
    if pressed.is_none() && clipboard {
        // The cell keeps waiting for other keys, and nothing is bound or taken from anything.
        app.notice = "The system keeps its copy, cut and paste keys: press other keys (Esc cancels)".into();
        return true;
    }
    let Some((key, modifiers)) = pressed else { return true };
    let Some(target) = app.settings.capture.take() else { return true };
    let keys = match key {
        Key::Escape if !modifiers.any() => return true,
        Key::Backspace | Key::Delete if !modifiers.any() => String::new(),
        _ => control::format_shortcut(modifiers, key),
    };
    // (A combination refused, Tab on a piano roll grid command, says why in the hint bar.)
    let Some(out) = app.exec("options.shortcut", shortcut_params(&target, Some(&keys))) else { return true };
    let label = |id: &Value| COMMANDS.iter().find(|c| Some(c.id) == id.as_str()).map(|c| c.label);
    let commands = out["unbound"].as_array().into_iter().flatten().filter_map(label).map(str::to_string);
    let scripts = out["unbound_scripts"].as_array().into_iter().flatten().filter_map(Value::as_str).map(|name| format!("the script {name}"));
    let labels: Vec<String> = commands.chain(scripts).collect();
    let mut said = Vec::new();
    if !labels.is_empty() {
        said.push(format!("{keys} was the shortcut of {}: it has none now", labels.join(", ")));
    }
    // A piano roll grid shortcut can also take a second combination of another grid command (a move's with Ctrl, Backspace, +).
    for shadow in out["shadowed"].as_array().into_iter().flatten() {
        if let (Some(combination), Some(name)) = (shadow["shortcut"].as_str(), label(&shadow["command"])) {
            said.push(format!("on the piano roll grid {combination} no longer runs {name}"));
        }
    }
    if !said.is_empty() {
        app.notice = said.join("; ");
    }
    true
}

/// What `options.shortcut` is given to bind `keys` to `target`; left out, it gets its own back
/// (a script: none).
fn shortcut_params(target: &Bound, keys: Option<&str>) -> Value {
    let mut p = match target {
        Bound::Command(id) => json!({"command": id}),
        Bound::Script(name) => json!({"script": name}),
    };
    if let Some(keys) = keys {
        p["shortcut"] = json!(keys);
    }
    p
}

/// Interface scale, high contrast and reduce motion as they are applied.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Sight {
    scale: f64,
    high_contrast: bool,
    reduce_motion: bool,
}

impl Sight {
    /// Each as the user set it in Settings; one left to the system as the system says, else as it
    /// comes (100%, off, off).
    fn of(prefs: &prefs::Prefs, system: SystemSight) -> Sight {
        let text_scale = system.text_scale.filter(|scale| scale.is_finite()).map(|scale| scale.clamp(0.5, 2.5));
        Sight {
            scale: prefs.ui_scale.or(text_scale).unwrap_or(1.0),
            high_contrast: prefs.high_contrast.or(system.high_contrast).unwrap_or(false),
            reduce_motion: prefs.reduce_motion.or(system.reduce_motion).unwrap_or(false),
        }
    }
}

/// Applies interface scale, high contrast and reduce motion as the preferences and the system's
/// settings have them now, when either changed. Called before anything of a frame is drawn, and
/// from [`LoopcraftApp::with_context`] before the first pass, so that what is known then (the
/// saved preferences, a browser's preferences) is how the first frame looks.
///
/// `initial` is for that call alone, before the host has measured the window for any pass: the
/// zoom is set outright, so the first input is measured at it. (Set the usual way, the first pass
/// would rescale the bounds of a pass before it, and there is none.) Otherwise a new zoom takes
/// from the next pass, and the answer is whether one was set: what is drawn in this pass is laid
/// out at the old one.
///
/// This is the one place the system's settings are asked for: the whole frame (the Settings
/// window included) is drawn from what they said as it began.
pub(crate) fn follow(app: &mut LoopcraftApp, ctx: &egui::Context, initial: bool) -> bool {
    if let Some(system) = app.settings.system_host.as_mut().and_then(|host| host.poll()) {
        app.settings.system = system;
    }
    apply_sight(app, ctx, initial)
}

/// The longest the workspace waits for the system's first answer before it is drawn without it,
/// in seconds: a reader that stalls must not hide it.
const FIRST_ANSWER_SECS: f64 = 1.0;

/// The workspace is not to be drawn in this pass, and a frame to draw it in is asked for. Until it
/// is first drawn: while the system's first answer is on its way (see [`awaiting_system`]), and
/// when that answer has just `rescaled` the interface, which takes from the next pass (this one was
/// measured for the old zoom). After, the scale is applied by discarding the pass ([`apply_sight`]).
pub(crate) fn hold_workspace(app: &mut LoopcraftApp, ctx: &egui::Context, rescaled: bool) -> bool {
    if app.settings.workspace_drawn {
        return false;
    }
    if awaiting_system(app, ctx) {
        return true;
    }
    if rescaled {
        ctx.request_repaint();
        return true;
    }
    app.settings.workspace_drawn = true;
    false
}

/// The system's first answer is on its way (see [`SystemSettingsHost::waiting`]), and has been for
/// less than [`FIRST_ANSWER_SECS`]. A frame is asked for when the wait is up; the answer wakes one
/// itself.
fn awaiting_system(app: &mut LoopcraftApp, ctx: &egui::Context) -> bool {
    if !app.settings.system_host.as_ref().is_some_and(|host| host.waiting()) {
        return false;
    }
    let now = ctx.input(|input| input.time);
    let left = *app.settings.system_wait.get_or_insert(now) + FIRST_ANSWER_SECS - now;
    if left <= 0.0 {
        return false;
    }
    ctx.request_repaint_after(std::time::Duration::from_secs_f64(left));
    true
}

/// [`follow`] without asking the system again: what the preferences changed to since.
fn apply_sight(app: &mut LoopcraftApp, ctx: &egui::Context, initial: bool) -> bool {
    let system = app.settings.system;
    // Where the window's scale carries the text size, it is part of what the zoom answers to.
    let native = ctx.native_pixels_per_point().filter(|_| system.text_scale_in_window);
    let now = (prefs::revision(), system, native);
    // (A window scale that may be a new base is looked at again until it settles.)
    if app.settings.sight_seen == Some(now) && app.settings.window_scale.candidate.is_none() {
        return false;
    }
    app.settings.sight_seen = Some(now);
    let prefs = app.session.prefs();
    let sight = Sight::of(&prefs, system);
    let reading = system.text_scale.filter(|scale| scale.is_finite() && *scale > 0.0).filter(|_| system.text_scale_in_window);
    let zoom = match reading {
        // The window is already scaled by the text size it carries: the zoom is the rest, so the
        // text size counts once and a scale set in Settings is the size seen, whichever of the
        // window and the settings hears of a change first.
        Some(reading) => {
            let time = ctx.input(|input| input.time);
            let carried = text_in_window(native, reading, time, &mut app.settings.window_scale);
            if let Some((_, since)) = app.settings.window_scale.candidate {
                // Settled without waiting for input.
                ctx.request_repaint_after(std::time::Duration::from_secs_f64((since + SETTLE_SECS - time).max(0.0)));
            }
            let target = if prefs.ui_scale.is_some() { sight.scale } else { carried.clamp(0.5, 2.5) };
            (target / carried) as f32
        }
        None => sight.scale as f32,
    };
    let rescaled = zoom != ctx.zoom_factor();
    if initial {
        ctx.options_mut(|options| options.zoom_factor = zoom);
    } else if rescaled {
        ctx.set_zoom_factor(zoom);
        // What this pass would draw is at the old zoom (and, when the window's scale just changed
        // under it, at a size nobody chose): it is drawn again at the new one before it is shown.
        ctx.request_discard("interface scale");
    }
    if (sight.high_contrast, sight.reduce_motion) != (t::high_contrast(), !t::eases()) {
        t::set_sight(sight.high_contrast, sight.reduce_motion);
        t::install(ctx);
        ctx.request_repaint();
    }
    rescaled && !initial
}

/// How long the window's scale may disagree with the settings before the disagreement is taken
/// for a new scale apart from text, in seconds: well past the time a settings reader takes to hear
/// of a change of the text size (the desktop app's reads every 3 s).
const SETTLE_SECS: f64 = 10.0;

/// The window's own scale apart from the text size, where it carries that (see
/// [`text_in_window`]).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct WindowScale {
    /// What it was when the window's scale and the settings last agreed.
    base: Option<f64>,
    /// Another whole base the window's scale has looked like, and since when (input time,
    /// seconds) it has looked like that one.
    candidate: Option<(f64, f64)>,
}

/// The text size the window's own scale carries this frame, where the window system puts it
/// there: `reading` is what the system's settings say, `native` the window's scale and `now` the
/// input time. The two hear of a change apart (the window from the window system at once, the
/// settings from a reader that polls), so the window's scale is what is drawn at: what it has over
/// its scale apart from text. That base is a whole number on these desktops, learnt when the two
/// agree. While they disagree it is kept, even where the window's scale is a whole other multiple
/// of the reading (the text size doubled, the reader not told yet), until the disagreement has
/// lasted [`SETTLE_SECS`]: then it is the display's scale that changed.
fn text_in_window(native: Option<f32>, reading: f64, now: f64, scale: &mut WindowScale) -> f64 {
    let Some(native) = native.map(f64::from).filter(|native| native.is_finite() && *native > 0.0) else {
        scale.candidate = None;
        return reading;
    };
    let whole = native / reading;
    let integral = whole.round() >= 1.0 && (whole - whole.round()).abs() < 0.02;
    match scale.base {
        Some(base) if (whole - base).abs() < 0.02 => {
            scale.candidate = None;
            reading
        }
        Some(base) if !integral => {
            scale.candidate = None;
            native / base
        }
        Some(base) => {
            let candidate = whole.round();
            // Timed from when this base first showed: another one starts the wait again.
            let since = match scale.candidate {
                Some((seen, since)) if seen == candidate => since,
                _ => now,
            };
            scale.candidate = Some((candidate, since));
            if now - since >= SETTLE_SECS {
                *scale = WindowScale { base: Some(candidate), candidate: None };
                reading
            } else {
                native / base
            }
        }
        None if integral => {
            scale.base = Some(whole.round());
            reading
        }
        None => reading,
    }
}

/// Applies the preferences when they have changed (interface scale, high contrast and reduce
/// motion through [`follow`]), and ends a test tone that has run its time.
fn sync(app: &mut LoopcraftApp, ctx: &egui::Context) {
    if let Some((_, id)) = app.settings.tone.filter(|(until, _)| app.now >= *until) {
        app.settings.tone = None;
        // Its channel may have moved in the rack since (one that is gone took its note with it).
        if let Some(channel) = app.session.project.channels.iter().position(|ch| ch.id == id) {
            app.exec("channel.noteOff", json!({"channel": channel, "key": loopcraft_project::ROOT_KEY}));
        }
    }
    while let Some(opened) = app.settings.host.as_mut().and_then(|host| host.poll()) {
        delivered(app, opened);
        // What follows the output (input monitoring) comes before this in a frame.
        ctx.request_repaint();
    }
    apply_sight(app, ctx, false);
    let ports_changed = hotplug(app, ctx);
    let revision = prefs::revision();
    if !ports_changed && app.settings.seen == Some(revision) {
        return;
    }
    app.settings.seen = Some(revision);
    let prefs = app.session.prefs();
    app.settings.autosave_secs = f64::from(prefs.autosave_secs);
    if (ports_changed || app.settings.midi_applied.as_ref() != Some(&prefs.midi_inputs))
        && let Some(midi) = app.settings.midi.as_mut()
    {
        app.settings.midi_pending.retain(|name| !prefs.midi_inputs.contains(name));
        // Drain old callbacks before opening missing ports. A manual rescan rebuilds every
        // connection, while a preference or hot-plug change keeps the surviving inputs live.
        let previous = app.settings.midi_applied.as_ref();
        let kept: BTreeSet<_> = previous
            .into_iter()
            .flatten()
            .filter(|name| prefs.midi_inputs.contains(*name) && app.settings.midi_seen.as_ref().is_some_and(|ports| ports.contains(*name)))
            .cloned()
            .collect();
        let mut pending = midi.poll();
        if previous.is_none_or(|ports| !ports.is_subset(&kept)) {
            let _ = midi.open(&kept);
            pending.extend(midi.poll());
        }
        let error = midi.open(&prefs.midi_inputs).err();
        app.settings.midi_applied = Some(prefs.midi_inputs.clone());
        for (port, event) in &pending {
            if prefs.midi_inputs.contains(port.as_ref()) {
                app.settings.note_message(port, *event);
            }
        }
        app.route_midi(pending, Some(&prefs.midi_inputs));
        crate::rack::release_except(app, &kept);
        if let Some(e) = error {
            app.status = format!("MIDI input: {e}");
        }
    }
    if app.settings.midi_out_applied.as_ref() != Some(&prefs.midi_output_port)
        && let Some(midi) = app.settings.midi_out.as_mut()
    {
        if let Err(e) = midi.open(&prefs.midi_output_port) {
            app.status = format!("MIDI output: {e}");
        }
        app.settings.midi_out_applied = Some(prefs.midi_output_port.clone());
    }
    let audio = json!([prefs.output_device, prefs.input_device, prefs.buffer_size, prefs.sample_rate]);
    if app.settings.applied.as_ref() == Some(&audio) {
        return;
    }
    let Some(host) = app.settings.host.as_mut() else { return };
    app.settings.applied = Some(audio);
    app.settings.unasked = false;
    match host.start_apply(&prefs) {
        Some(opened) => delivered(app, opened),
        None => {
            app.settings.opening = true;
            app.settings.opened = None;
        }
    }
}

/// What the host opened (or why it could not), said on the status line: a failure once, and the
/// output back once it is. A change of settings that fails is always said, as the user waits for
/// it; a failure the host meets again by itself as it opens the output again (every few seconds
/// while a sound server is down) leaves the status line to whatever has been said since.
fn delivered(app: &mut LoopcraftApp, opened: Result<String, String>) {
    match &opened {
        Err(e) => {
            // The app runs on, silent, and says why.
            if !app.settings.unasked || app.settings.said.as_ref() != Some(e) {
                app.status = format!("No audio: {e}");
            }
            (app.settings.said, app.settings.down) = (Some(e.clone()), true);
        }
        Ok(name) => {
            if app.settings.down {
                app.status = format!("Audio output back: {}", name.lines().next().unwrap_or_default());
            }
            (app.settings.said, app.settings.down) = (None, false);
            app.settings.outputs += 1;
        }
    }
    app.settings.opening = false;
    app.settings.unasked = true;
    app.settings.opened = Some(opened);
}

/// Seconds between listings of the MIDI input ports.
const PORT_SCAN_SECS: f64 = 2.0;

/// Lists the MIDI input ports every few seconds, the settings open or not. A port connected since
/// the last listing is opened when it is switched on, and otherwise offered in a notice (see
/// [`connected`]); what is connected when the app starts is no news.
fn hotplug(app: &mut LoopcraftApp, ctx: &egui::Context) -> bool {
    let Some(midi) = app.settings.midi.as_ref() else { return false };
    ctx.request_repaint_after(std::time::Duration::from_secs_f64(PORT_SCAN_SECS));
    if app.now < app.settings.midi_scan {
        return false;
    }
    let ports: BTreeSet<String> = midi.ports().into_iter().collect();
    let state = &mut app.settings;
    state.midi_scan = app.now + PORT_SCAN_SECS;
    let Some(seen) = state.midi_seen.replace(ports.clone()).filter(|seen| *seen != ports) else { return false };
    // An open Settings window lists the ports anew.
    state.devices = None;
    state.midi_pending.retain(|name| ports.contains(name));
    let enabled = app.session.prefs().midi_inputs;
    if state.midi_error.as_ref().is_some_and(|(name, _)| !ports.contains(name)) {
        state.midi_error = None;
    }
    state.midi_pending.extend(ports.difference(&seen).filter(|name| !enabled.contains(*name)).cloned());
    seen.symmetric_difference(&ports).any(|name| enabled.contains(name))
}

/// The notice at the top right of the workspace that names a MIDI keyboard connected while the
/// app runs (`settings.midi.connected`): Enable switches it on beside the ports that are on
/// already (`settings.midi.connected.enable`), Dismiss leaves it off.
fn connected(app: &mut LoopcraftApp, ctx: &egui::Context, workspace: Rect) {
    let Some(name) = app.settings.midi_pending.front().cloned() else { return };
    let full = app.settings.midi_applied.as_ref().is_some_and(|ports| ports.len() >= prefs::MAX_PORTS);
    let width = (workspace.width() - 2.0 * PAD).clamp(1.0, 380.0);
    let title = format!("MIDI keyboard connected: {name}");
    let error = app.settings.midi_error.as_ref().filter(|(port, _)| port == &name);
    let message = if full {
        format!("All {} inputs are enabled. Switch one off in MIDI settings.", prefs::MAX_PORTS)
    } else if let Some((_, why)) = error {
        // A host reports every input that failed to open, "name: why" joined by "; ": say this one's.
        let own = format!("{name}: ");
        why.split("; ").find(|part| part.starts_with(&own)).unwrap_or(why).to_owned()
    } else {
        "Enable it to play and record with it".into()
    };
    let action = if error.is_some() { "Retry" } else { "Enable" };
    let origin = pos2(workspace.right() - width - PAD, workspace.top() + PAD);
    egui::Area::new(egui::Id::unique("settings.midi.connected.area")).order(egui::Order::Foreground).fixed_pos(origin).show(ctx, |ui| {
        let p = ui.painter().clone();
        let wrap = (width - 16.0).max(1.0);
        let heading = p.layout(title.clone(), t::font(12.0), t::TEXT(), wrap);
        let mut job = egui::text::LayoutJob::simple(message, t::font(11.0), t::TEXT(), wrap);
        let mut body = p.layout_job(job.clone());
        // Elided to the rows the workspace has room for, so the buttons below stay on screen.
        let room = workspace.height() - 2.0 * PAD - (16.0 + heading.size().y + 4.0 + 6.0 + 24.0);
        if body.size().y > room {
            let row = body.size().y / body.rows.len().max(1) as f32;
            job.wrap.max_rows = ((room / row).floor() as usize).max(1);
            body = p.layout_job(job);
        }
        let size = vec2(width, 16.0 + heading.size().y + 4.0 + body.size().y + 6.0 + 24.0);
        let (panel, _) = ui.allocate_exact_size(size, Sense::hover());
        // The panel takes the clicks that land on it.
        ui.interact(panel, egui::Id::unique("settings.midi.connected.panel"), Sense::CLICK);
        p.rect_filled(panel.translate(vec2(0.0, 3.0)).expand(2.0), 6.0, egui::Color32::from_black_alpha(46));
        p.rect_filled(panel, 4.0, t::WINDOW());
        p.rect_stroke(panel, 4.0, t::line(t::BORDER()), egui::StrokeKind::Inside);
        let inner = panel.shrink(8.0);
        let (top, bottom) = inner.split_top_bottom_at_y(inner.top() + heading.size().y);
        let resp = widgets::hit(app, ui, "settings.midi.connected", top, Sense::hover(), &title);
        // Named whole: a port's name may hold the punctuation a hint's name ends at.
        widgets::access(app, ui, resp.id, |node| {
            node.clear_label();
            node.clear_description();
            node.set_value(title.as_str());
            node.set_live(egui::accesskit::Live::Polite);
        });
        p.galley(top.min, heading, t::TEXT());
        let message_rect = Rect::from_min_size(bottom.min + vec2(0.0, 4.0), vec2(wrap, body.size().y));
        ui.put(message_rect, egui::Label::new(body).selectable(false));
        let keys = Rect::from_min_max(pos2((inner.right() - 140.0).max(inner.left()), inner.bottom() - 24.0), inner.max);
        let (enable, dismiss) = keys.split_left_right_at_x(keys.center().x);
        let hint = "Listen to this MIDI input port, as well as the ones switched on already";
        if text_button(app, ui, "settings.midi.connected.enable", enable.shrink2(vec2(3.0, 0.0)), action, false, hint) {
            let mut wanted = app.session.prefs().midi_inputs;
            if wanted.len() >= prefs::MAX_PORTS {
                app.status = format!("All {} MIDI inputs are enabled. Switch one off in MIDI settings to enable {name}.", prefs::MAX_PORTS);
            } else if let Some(midi) = app.settings.midi.as_mut() {
                wanted.insert(name.clone());
                match midi.enable(&name, &wanted) {
                    Ok(()) => {
                        app.exec("options.set", json!({"midi_inputs": wanted}));
                        app.settings.midi_applied = Some(wanted);
                        app.settings.midi_pending.pop_front();
                        app.settings.midi_error = None;
                    }
                    Err(error) => app.settings.midi_error = Some((name, error)),
                }
            }
        }
        if text_button(app, ui, "settings.midi.connected.dismiss", dismiss.shrink2(vec2(3.0, 0.0)), "Dismiss", false, "Leave this port off") {
            app.settings.midi_error = None;
            app.settings.midi_pending.pop_front();
        }
    });
}

pub fn show(app: &mut LoopcraftApp, ctx: &egui::Context, workspace: Rect, frame: egui::Frame) {
    sync(app, ctx);
    connected(app, ctx, workspace);
    let Some(tab) = app.session.view.settings else {
        // Listed again the next time the window opens: devices come and go.
        app.settings.devices = None;
        return;
    };
    if !widgets::window(app, ctx, egui::Id::unique("settings"), "Settings", workspace.center() - SIZE / 2.0, workspace, frame, |app, ui| body(app, ui, tab)) {
        app.session.view.settings = None;
    }
}

/// The rows of a tab: a caption on the left, the control's rect on the right.
struct Rows {
    left: f32,
    right: f32,
    y: f32,
}

impl Rows {
    fn next(&mut self, ui: &Ui, caption: &str) -> Rect {
        let row = Rect::from_min_max(pos2(self.left, self.y), pos2(self.right, self.y + ROW - 6.0));
        self.y += ROW;
        widgets::label(ui.painter(), row, caption, 12.0, t::TEXT());
        Rect::from_min_max(pos2(row.left() + LABEL_W, row.top()), row.max)
    }
}

/// A drop-down over the setting `key`: shows the choice that matches the current value and sends
/// the picked one. Each entry registers as `<id>.<n>`.
fn choice(app: &mut LoopcraftApp, ui: &Ui, id: &str, rect: Rect, key: &str, current: &Value, options: &[(String, Value)], hint: &str) {
    if let Some(option) = pick(app, ui, id, rect, &current[key], options, hint) {
        app.exec("options.set", json!({key: option}));
    }
}

/// A drop-down that shows which of `options` is `value`; the one picked from it.
fn pick(app: &mut LoopcraftApp, ui: &Ui, id: &str, rect: Rect, value: &Value, options: &[(String, Value)], hint: &str) -> Option<Value> {
    let resp = widgets::hit(app, ui, id, rect, Sense::click(), hint);
    let p = ui.painter();
    widgets::button_face(p, rect, &resp, t::BUTTON(), false);
    // A device that is saved but not plugged in keeps its name on show.
    let shown = options.iter().find(|o| &o.1 == value).map_or_else(|| format!("{} (not connected)", value.as_str().unwrap_or("?")), |o| o.0.clone());
    widgets::label(p, Rect::from_min_max(rect.min + vec2(8.0, 0.0), rect.max - vec2(20.0, 0.0)), &shown, 12.0, t::TEXT());
    // Told as what it is, with the choice it shows.
    widgets::access(app, ui, resp.id, |node| {
        node.set_role(egui::accesskit::Role::ComboBox);
        node.set_value(shown.as_str());
    });
    let tip = rect.right_center() - vec2(12.0, -2.5);
    p.add(egui::Shape::convex_polygon(vec![tip - vec2(4.0, 5.0), tip + vec2(4.0, -5.0), tip], t::TEXT_DIM(), egui::Stroke::NONE));
    let mut picked = None;
    egui::Popup::menu(&resp).show(|ui| {
        widgets::menu_scroll(ui, id, |ui| {
            for (n, (name, option)) in options.iter().enumerate() {
                let row = widgets::MenuRow::new(name.as_str()).mark(widgets::Mark::Radio(option == value));
                if widgets::menu_entry(app, ui, id, &n.to_string(), name, row, true) {
                    picked = Some(option.clone());
                }
            }
        });
    });
    picked
}

/// An on/off light over the boolean setting `key`.
pub(crate) fn toggle(app: &mut LoopcraftApp, ui: &Ui, id: &str, rect: Rect, key: &str, current: &Value, hint: &str) {
    let on = current[key] == true;
    let lamp = Rect::from_min_size(rect.min, vec2(rect.height(), rect.height()));
    if widgets::led(app, ui, id, lamp, on, hint).clicked() {
        app.exec("options.set", json!({key: !on}));
    }
}

/// An on/off light over the setting `key` that can also follow the system's own (null): it shows
/// `on`, what applies; pressed, it sets the other. Beside it a second light, `<id>.system`, hands
/// the setting back to the system, or takes it over as it stands.
fn system_toggle(app: &mut LoopcraftApp, ui: &Ui, id: &str, rect: Rect, (key, name): (&str, &str), current: &Value, on: bool, hint: &str) {
    let lamp = Rect::from_min_size(rect.min, vec2(rect.height(), rect.height()));
    if widgets::led(app, ui, id, lamp, on, hint).clicked() {
        app.exec("options.set", json!({key: !on}));
    }
    let follows = current[key].is_null();
    let lamp = lamp.translate(vec2(56.0, 0.0));
    let hint = format!("{name} follows the system: as the operating system's own accessibility setting says, and whenever it changes");
    let resp = widgets::led(app, ui, &format!("{id}.system"), lamp, follows, &hint);
    // Told whose it is: every such light is "Follow system" on screen.
    widgets::access(app, ui, resp.id, |node| node.set_label(format!("Follow system for {}", name.to_lowercase())));
    if resp.clicked() {
        app.exec("options.set", json!({key: if follows { json!(on) } else { Value::Null }}));
    }
    // Its state in words as well as in light.
    let (state, colour) = if follows { ("Follow system: on", t::TEXT()) } else { ("Follow system: off", t::TEXT_DIM()) };
    widgets::label(ui.painter(), Rect::from_min_max(pos2(lamp.right() + 6.0, rect.top()), rect.max), state, 12.0, colour);
}

fn numbers(values: &[u32], default: &str, unit: &str) -> Vec<(String, Value)> {
    values.iter().map(|v| (if *v == 0 { default.to_string() } else { format!("{v} {unit}") }, json!(v))).collect()
}

/// The choices of a device drop-down: `none` (what an empty name means), then the devices.
fn devices(none: &str, names: &[String]) -> Vec<(String, Value)> {
    std::iter::once((none.to_string(), json!(""))).chain(names.iter().map(|n| (n.clone(), json!(n)))).collect()
}

/// The device names (audio outputs, audio inputs, MIDI inputs, MIDI outputs), asked of the hosts
/// when a device tab opens and on Rescan.
fn listed(state: &mut State) -> &[Vec<String>; 4] {
    state.devices.get_or_insert_with(|| {
        let [outputs, inputs] = state.host.as_ref().map(|h| [h.outputs(), h.inputs()]).unwrap_or_default();
        let midi = [state.midi.as_ref().map(|m| m.ports()), state.midi_out.as_ref().map(|m| m.ports())].map(Option::unwrap_or_default);
        let [midi_inputs, midi_outputs] = midi;
        [outputs, inputs, midi_inputs, midi_outputs]
    })
}

/// The Rescan button of the device tabs.
fn rescan(app: &mut LoopcraftApp, ui: &Ui, id: &str, rect: Rect) {
    if text_button(app, ui, id, rect, "Rescan devices", false, "Lists the audio and MIDI devices again and reopens them") {
        app.settings.rescan();
        app.rec.seen = None;
    }
}

/// The mixer tracks to pick for the setting `key`, track 0 named `zero`; a saved one that is not
/// in this project stays on show, saying it plays as `zero` does. A named track shows its slot
/// too, since two (a duplicate and its source) can share a name.
fn tracks(app: &LoopcraftApp, current: &Value, key: &str, zero: &str) -> Vec<(String, Value)> {
    let name = |i: usize, name: &str| {
        if i == 0 {
            zero.to_string()
        } else if name.is_empty() {
            format!("Insert {i}")
        } else {
            format!("{i}: {name}")
        }
    };
    let mut tracks: Vec<(String, Value)> = app.session.project.mixer.iter().enumerate().map(|(i, insert)| (name(i, &insert.name), json!(i))).collect();
    if let Some(gone) = current[key].as_u64().filter(|track| *track as usize >= tracks.len()) {
        tracks.push((format!("Insert {gone} (not here: {})", zero.to_lowercase()), json!(gone)));
    }
    tracks
}

fn audio(app: &mut LoopcraftApp, ui: &Ui, rows: &mut Rows, current: &Value) {
    let listed = listed(&mut app.settings);
    let (outputs, inputs) = (devices("System default", &listed[0]), devices("System default", &listed[1]));
    choice(app, ui, "settings.audio.output", rows.next(ui, "Output device"), "output_device", current, &outputs, "The device LoopCraft plays through");
    choice(app, ui, "settings.audio.input", rows.next(ui, "Input device"), "input_device", current, &inputs, "The device audio is recorded from");
    let sizes = numbers(&[0, 64, 128, 256, 512, 1024, 2048, 4096], "Device default", "frames");
    choice(
        app,
        ui,
        "settings.audio.buffer",
        rows.next(ui, "Buffer size"),
        "buffer_size",
        current,
        &sizes,
        "Smaller is more immediate, larger is safer from crackle",
    );
    let rates = numbers(&[0, 44100, 48000, 88200, 96000], "Device default", "Hz");
    choice(
        app,
        ui,
        "settings.audio.rate",
        rows.next(ui, "Sample rate"),
        "sample_rate",
        current,
        &rates,
        "The rate asked of the device; it may offer only its own",
    );

    // What is actually open, which is not always what was asked for; under it, the input.
    let p = ui.painter().clone();
    let display = Rect::from_min_max(pos2(rows.left, rows.y), pos2(rows.right, rows.y + 69.0));
    rows.y += 77.0;
    widgets::lcd(&p, display, "", 11.0, t::TEXT(), Align2::LEFT_TOP);
    app.register("settings.audio.opened", display);
    let (text, color) = match (&app.settings.host, &app.settings.opened) {
        (None, _) => ("This version of LoopCraft plays through the system's own output.\nAudio devices cannot be chosen here.".to_string(), t::TEXT_DIM()),
        (_, Some(Ok(opened))) => (opened.clone(), t::LED()),
        (_, Some(Err(e))) => (format!("No audio\n{e}"), t::RECORD()),
        (_, None) if app.settings.opening => ("Opening audio output…".to_string(), t::TEXT_DIM()),
        (_, None) => ("The output is not open yet".to_string(), t::TEXT_DIM()),
    };
    let input = match (app.rec.input, app.recorder.is_some()) {
        (Some(input), _) if input.latency.rate == 0 => format!("Input: {} ch", input.channels),
        (Some(input), _) => format!("Input: {} ch, {} Hz, about {:.1} ms latency", input.channels, input.latency.rate, input.latency.secs() * 1000.0),
        (None, true) => "Input: none found".to_string(),
        (None, false) => String::new(),
    };
    for (n, line) in text.lines().take(3).chain([input.as_str()]).enumerate() {
        let at = Rect::from_min_size(display.min + vec2(8.0, 5.0 + 15.0 * n as f32), vec2(display.width() - 16.0, 15.0));
        widgets::label(&p, at, line, 11.0, if n == 0 { color } else { t::TEXT() });
    }
    // A version without an audio input (the web) has nothing to record or monitor.
    if app.recorder.is_some() {
        recording(app, ui, rows, current);
    }

    let row = rows.next(ui, "Metronome destination");
    let (through, actions) = row.split_left_right_at_x(row.left() + 124.0);
    let mut destinations = tracks(app, current, "metronome_track", "Output");
    destinations.insert(0, ("Master".into(), json!(-1)));
    let hint = "Metronome destination: Output bypasses the mixer. Master and inserts apply their fader, mute and effects to the click";
    choice(app, ui, "settings.audio.metronomeTrack", through, "metronome_track", current, &destinations, hint);
    let (tone, rescan) = actions.split_left_right_at_fraction(0.44);
    let sounding = app.settings.tone.is_some();
    if text_button(app, ui, "settings.audio.test", tone.shrink2(vec2(3.0, 0.0)), "Test tone", sounding, "Plays a short note on the selected channel")
        && !sounding
    {
        let channel = app.session.channel;
        if let Some(id) = app.session.project.channels.get(channel).map(|ch| ch.id)
            && app.exec("channel.noteOn", json!({"channel": channel, "key": loopcraft_project::ROOT_KEY})).is_some()
        {
            app.settings.tone = Some((app.now + TONE, id));
            ui.ctx().request_repaint_after(std::time::Duration::from_secs_f64(TONE));
        }
    }
    self::rescan(app, ui, "settings.audio.rescan", rescan.shrink2(vec2(3.0, 0.0)));
}

/// A number in a display that is dragged up or down (an arrow key moves it too) and written to
/// the setting `key` once, when the drag ends: in steps of `unit`, between `min` and `max`.
fn number(
    app: &mut LoopcraftApp,
    ui: &Ui,
    id: &str,
    rect: Rect,
    key: &str,
    current: &Value,
    (unit, min, max): (f64, f64, f64),
    show: impl Fn(f64) -> String,
    hint: &str,
) {
    if let Some(value) = dial(app, ui, id, rect, current[key].as_f64().unwrap_or_default(), (unit, min, max), show, hint) {
        app.exec("options.set", json!({key: value}));
    }
}

/// As [`number`], for a number that is `stored`: the value to write, when there is one.
fn dial(
    app: &mut LoopcraftApp,
    ui: &Ui,
    id: &str,
    rect: Rect,
    stored: f64,
    (unit, min, max): (f64, f64, f64),
    show: impl Fn(f64) -> String,
    hint: &str,
) -> Option<f64> {
    let resp = widgets::hit(app, ui, id, rect, Sense::click_and_drag(), hint);
    // The drag is this display's while the pointer holds it, and starts from its own number: one
    // left over from a display that went before its drag ended counts for nothing.
    let held = resp.dragged() || resp.drag_stopped();
    if resp.drag_started() {
        app.settings.number_drag = None;
    }
    let mine = |drag: &(egui::Id, f64)| held && drag.0 == resp.id;
    let value = app.settings.number_drag.filter(mine).map_or(stored, |(_, value)| value);
    widgets::lcd(ui.painter(), rect, &show(value), 13.0, t::TEXT(), Align2::CENTER_CENTER);
    widgets::access(app, ui, resp.id, |node| crate::focus::slider(node, ((value - min) / (max - min)) as f32, Some(show(value))));
    let nudged = app.focus.nudge(ui, &resp).and_then(crate::focus::Nudge::pixels);
    if let Some(d) = widgets::drag_amount(ui, &resp, 1.0) {
        app.settings.number_drag = Some((resp.id, (value + f64::from(d) * unit * 0.5).clamp(min, max)));
    }
    // One write when the drag ends, not one per pixel; an arrow key is a write of its own. Only
    // the display that holds the drag takes it: the others on show leave it be.
    let moved = if resp.dragged() {
        None
    } else {
        app.settings.number_drag.take_if(|drag| mine(drag)).map(|(_, value)| value).or(nudged.map(|d| value + f64::from(d) * unit * 0.5))
    };
    moved.map(|value| ((value / unit).round() * unit).clamp(min, max))
}

/// The input's level, lying down: green, amber near the top, red at it.
fn level_bar(p: &egui::Painter, rect: Rect, level: f32) {
    widgets::sunken(p, rect, 1.0, t::FADER_SLOT());
    let (inner, frac) = (rect.shrink(1.0), widgets::meter_frac(20.0 * level.max(1e-6).log10()));
    let color = if frac > 0.89 {
        t::RECORD()
    } else if frac > 0.7 {
        t::METER_HIGH()
    } else {
        t::METER_LOW()
    };
    p.rect_filled(Rect::from_min_size(inner.min, vec2(inner.width() * frac, inner.height())), 0.0, color);
}

/// The recording rows of the Audio tab: which input channels a take is made of, the recording
/// offset and the measurement that finds it, and input monitoring with the input's meter.
fn recording(app: &mut LoopcraftApp, ui: &Ui, rows: &mut Rows, current: &Value) {
    let p = ui.painter().clone();
    let switch = |app: &mut LoopcraftApp, id: &str, rect: Rect, key: &str, caption: &str, hint: &str| {
        toggle(app, ui, id, rect, key, current, hint);
        widgets::label(&p, rect.with_min_x(rect.left() + rect.height() + 4.0), caption, 11.5, t::TEXT());
    };
    let row = rows.next(ui, "Input channels");
    let (pick, rest) = row.split_left_right_at_x(row.left() + 124.0);
    let (stereo, first) = (current["input_stereo"] == true, current["input_channel"].as_u64().unwrap_or(0) as usize);
    // Every channel the device has, and the chosen one though it has not: a saved choice stays on show.
    let count = app.rec.input.map_or(2, |input| usize::from(input.channels)).saturating_sub(usize::from(stereo)).max(first + 1);
    let channels: Vec<(String, Value)> =
        (0..count).map(|n| (if stereo { format!("Channels {} + {}", n + 1, n + 2) } else { format!("Channel {}", n + 1) }, json!(n))).collect();
    choice(app, ui, "settings.audio.channel", pick, "input_channel", current, &channels, "The input channel that is recorded and monitored");
    let (pair, mono) = rest.with_min_x(rest.left() + 10.0).split_left_right_at_fraction(0.5);
    switch(app, "settings.audio.stereo", pair, "input_stereo", "Stereo pair", "Record that channel and the next one as a stereo pair");
    switch(
        app,
        "settings.audio.monoFiles",
        mono,
        "mono_files",
        "Mono files",
        "Keep a take of one channel as a mono file; off, as a stereo file with it on both sides",
    );

    let row = rows.next(ui, "Recording offset");
    let (offset, measure) = row.split_left_right_at_x(row.left() + 96.0);
    let hint = "Recording offset: takes are moved this much earlier on top of the latency the devices report. Drag up or down";
    let range = (0.1, -prefs::MAX_OFFSET_MS, prefs::MAX_OFFSET_MS);
    number(app, ui, "settings.audio.offset", offset, "record_offset_ms", current, range, |ms| format!("{ms:+.1} ms"), hint);
    // Listening for the sweep, then looking for it in what was heard (off the thread that draws).
    let (listening, finding) = (app.rec.measuring.is_some(), app.rec.analysis.is_some());
    let busy = listening || finding;
    let hint = "Plays a short sweep through the output and listens for it on the input: join them with a cable, or hold the microphone to the speaker";
    let caption = if busy { "Measuring…" } else { "Measure round trip" };
    if text_button(app, ui, "settings.audio.measure", measure.with_min_x(measure.left() + 10.0), caption, busy, hint) && !busy {
        app.measure_round_trip();
    }

    // What the measurement found, and the offer to make the offset of it.
    let line = Rect::from_min_size(pos2(rows.left, rows.y - 4.0), vec2(rows.right - rows.left, 22.0));
    rows.y += 24.0;
    let reported = crate::recording::reported(app) * 1000.0;
    match (listening, app.rec.measured.clone()) {
        (true, _) => widgets::label(&p, line, "Listening for the sweep…", 11.0, t::ACCENT()),
        _ if finding => widgets::label(&p, line, "Finding the sweep in what was heard…", 11.0, t::ACCENT()),
        (_, Some(Ok(found))) => {
            let (text, offer) = line.split_left_right_at_x(line.right() - 150.0);
            let found = found * 1000.0;
            widgets::label(&p, text, &format!("Round trip {found:.1} ms; {reported:.1} ms of it is reported"), 11.0, t::LED());
            let wanted = ((found - reported) * 10.0).round() / 10.0;
            let hint = "Sets the recording offset so that takes are moved earlier by the round trip that was measured";
            if text_button(app, ui, "settings.audio.useMeasured", offer, &format!("Set offset to {wanted:+.1} ms"), false, hint) {
                app.exec("options.set", json!({"record_offset_ms": wanted}));
                app.rec.measured = None;
            }
        }
        (_, Some(Err(why))) => widgets::label(&p, line, &why, 11.0, t::RECORD()),
        (_, None) => widgets::label(&p, line, &format!("Reported round trip: {reported:.1} ms. Measure it to find what is not reported."), 11.0, t::TEXT_DIM()),
    }

    let row = rows.next(ui, "Monitor input");
    let lamp = Rect::from_min_size(row.min, vec2(row.height(), row.height()));
    let hint = "Monitor input: the live input is heard through the mixer track beside this. Use headphones: a microphone near the speakers feeds back";
    if widgets::led(app, ui, "settings.audio.monitor", lamp, app.session.monitor_input, hint).clicked() {
        app.exec("options.monitorInput", json!({}));
    }
    let (through, meter) = row.with_min_x(lamp.right() + 6.0).split_left_right_at_x(lamp.right() + 6.0 + 124.0);
    let tracks = tracks(app, current, "monitor_track", "Master");
    choice(
        app,
        ui,
        "settings.audio.monitorTrack",
        through,
        "monitor_track",
        current,
        &tracks,
        "The mixer track the monitored input plays through, effects and all",
    );
    let (bar, clip) = meter.with_min_x(meter.left() + 10.0).split_left_right_at_x(meter.right() - 18.0);
    level_bar(&p, bar.shrink2(vec2(0.0, 7.0)), app.rec.level);
    app.register("settings.audio.level", bar);
    let resp = widgets::hit(app, ui, "settings.audio.clip", clip, Sense::click(), "Lit once the input has clipped: turn the input down. Click to put it out");
    widgets::light(&p, clip.center(), 4.5, t::RECORD(), app.rec.clipped);
    if resp.clicked() {
        app.rec.clipped = false;
    }
    // The meter moves while the input is open.
    if app.session.monitor_input || busy || app.capture_wanted {
        ui.ctx().request_repaint_after(std::time::Duration::from_millis(50));
    }
}

/// The MIDI input ports, each with its on/off light. A port that is switched on but not connected
/// stays listed, so that it can be switched off. Below them, the output port that notes and clock
/// are sent to (Options ▸ Enable MIDI output and Enable MIDI master sync) and the rack preview's
/// MIDI channel ([`crate::rack::midi`]).
fn midi(app: &mut LoopcraftApp, ui: &mut Ui, area: Rect, current: &Value) {
    let enabled: BTreeSet<&str> = current["midi_inputs"].as_array().into_iter().flatten().filter_map(Value::as_str).collect();
    let [_, _, connected, outputs] = listed(&mut app.settings).clone();
    let ports: Vec<(&str, bool)> = connected
        .iter()
        .map(|name| (name.as_str(), true))
        .chain(enabled.iter().filter(|name| !connected.iter().any(|c| c == *name)).map(|name| (*name, false)))
        .collect();
    let (head, rest) = area.split_top_bottom_at_y(area.top() + LINE);
    let (body, foot) = rest.split_top_bottom_at_y(rest.bottom() - 30.0);
    // The custom curve that is open to shape, of a port listed, takes the bottom of the list's room.
    let custom = |port: &String| ports.iter().any(|(name, _)| *name == port.as_str()) && prefs::velocity_of(port).curve == prefs::VelocityCurve::Custom;
    let shaping = app.settings.velocity_port.clone().filter(custom);
    let (body, editor) = if shaping.is_some() { body.split_top_bottom_at_y(body.bottom() - CURVE_H) } else { (body, Rect::NOTHING) };
    let port_rows = if shaping.is_some() { 3.0 } else { 4.0 };
    let (body, monitor) = body.split_top_bottom_at_y(body.top() + port_rows * LINE);
    let about = match (&app.settings.midi, ports.is_empty()) {
        (None, _) => "This version of LoopCraft has no MIDI input.",
        (_, true) => "No MIDI input ports found. Connect a keyboard, then rescan.",
        _ => "Input ports: the ones switched on are listened to",
    };
    let (head, velocity) = head.split_left_right_at_x(head.right() - VELOCITY_W);
    widgets::label(ui.painter(), head, about, 12.0, t::TEXT_DIM());
    if !ports.is_empty() {
        widgets::label(ui.painter(), velocity.with_min_x(velocity.left() + 3.0), "Velocity", 12.0, t::TEXT_DIM());
    }
    list(app, ui, "settings.midi.list", body, ports.len(), |app, ui, n, line| {
        let Some(&(name, connected)) = ports.get(n) else { return };
        // Told with the port's name, so that a screen reader tells one port's controls from another's.
        let tell = |app: &LoopcraftApp, id: &str, what: &str| widgets::access(app, ui, egui::Id::unique(id), |node| node.set_label(format!("{what} {name}")));
        let on = enabled.contains(name);
        let lamp = Rect::from_min_size(line.min, vec2(LINE, LINE));
        let id = format!("settings.midi.{n}");
        let clicked = widgets::led(app, ui, &id, lamp, on, "Listen to this MIDI input port").clicked();
        tell(app, &id, "Listen to");
        if clicked {
            let wanted: Vec<&str> = enabled.iter().copied().filter(|other| *other != name).chain((!on).then_some(name)).collect();
            app.exec("options.set", json!({"midi_inputs": wanted}));
        }
        let (text, curve) = Rect::from_min_max(pos2(lamp.right() + 6.0, line.top()), line.max).split_left_right_at_x(line.right() - VELOCITY_W);
        let (caption, color) = if connected { (name.to_string(), t::TEXT()) } else { (format!("{name} (not connected)"), t::TEXT_DIM()) };
        widgets::label(ui.painter(), text, &caption, 12.0, color);
        ui.interact(text, egui::Id::unique((&id, "name")), Sense::hover()).on_hover_text(&caption);
        // How hard its notes play: a curve, and how far it bends (or the one velocity of Fixed, or
        // the points of Custom, shaped below the list).
        let velocity = prefs::velocity_of(name);
        let (curve, amount) = curve.split_left_right_at_x(curve.left() + 92.0);
        let hint = "How hard this keyboard's notes play: Soft makes light touches louder, Hard asks for a firmer strike, Fixed plays every note alike, \
                    Custom follows points you place";
        let id = format!("settings.midi.{n}.curve");
        let picked = pick(app, ui, &id, curve.shrink2(vec2(3.0, 1.0)), &json!(velocity.curve), &curves(), hint);
        tell(app, &id, "Velocity curve of");
        if let Some(curve) = picked {
            if curve == json!(prefs::VelocityCurve::Custom) {
                app.settings.velocity_port = Some(name.to_string());
            }
            app.exec("options.velocity", json!({"port": name, "curve": curve}));
        }
        let amount = amount.shrink2(vec2(3.0, 1.0));
        match velocity.curve {
            prefs::VelocityCurve::Linear => {}
            prefs::VelocityCurve::Custom => {
                let (open, id) = (shaping.as_deref() == Some(name), format!("settings.midi.{n}.edit"));
                let clicked = text_button(app, ui, &id, amount, "Edit", open, "Shapes this keyboard's velocity curve below the list");
                tell(app, &id, "Edit the velocity curve of");
                if clicked {
                    app.settings.velocity_port = (!open).then(|| name.to_string());
                }
            }
            _ => {
                let (id, hint) = (format!("settings.midi.{n}.amount"), "How far the curve bends, or the velocity Fixed plays at. Drag up or down");
                let show = |amount: f64| format!("{:.0}%", amount * 100.0);
                let dialled = dial(app, ui, &id, amount, velocity.amount, (0.01, 0.0, 1.0), show, hint);
                tell(app, &id, "Velocity amount of");
                if let Some(amount) = dialled {
                    app.exec("options.velocity", json!({"port": name, "amount": amount}));
                }
            }
        }
    });
    if let Some(port) = shaping {
        // Its controls are told as the port's curve's.
        let group = widgets::group(app, ui, egui::Id::unique("settings.midi.curve.group"), editor, || format!("Velocity curve of {port}"));
        velocity_curve(app, &group, editor.with_min_y(editor.top() + 6.0), &port);
    }
    heard(app, ui, monitor);
    let (output, rest) = foot.with_min_y(foot.bottom() - 24.0).split_left_right_at_fraction(0.4);
    let (preview, at) = rest.split_left_right_at_fraction(0.5);
    let hint = "The MIDI output port: notes and clock go there when Options > Enable MIDI output and Enable MIDI master sync are on";
    choice(app, ui, "settings.midi.output", output.shrink2(vec2(3.0, 0.0)), "midi_output_port", current, &devices("No MIDI output", &outputs), hint);
    let channels: Vec<(String, Value)> =
        std::iter::once(("Rack preview: off".to_string(), json!(0))).chain((1..=16).map(|c| (format!("Rack preview: ch {c}"), json!(c)))).collect();
    let hint = "The MIDI channel whose keys play the channel rack's channels in turn, from C4 up, each at the pitch its steps play";
    choice(app, ui, "settings.midi.rackPreview", preview.shrink2(vec2(3.0, 0.0)), "midi_rack_preview", current, &channels, hint);
    // Named as it reads, with the channel it is on as its value.
    let on = current["midi_rack_preview"].as_u64().filter(|c| *c > 0).map_or_else(|| "off".to_string(), |c| format!("ch {c}"));
    widgets::access(app, ui, egui::Id::unique("settings.midi.rackPreview"), |node| {
        node.set_label("Rack preview");
        node.set_value(on);
    });
    rescan(app, ui, "settings.midi.rescan", at.shrink2(vec2(3.0, 0.0)));
}

/// The width of a MIDI input's velocity curve and its amount.
const VELOCITY_W: f32 = 156.0;
/// How many messages the MIDI monitor keeps.
const HEARD: usize = 64;

/// The MIDI monitor: the latest messages from the inputs switched on, in the order they arrived,
/// the newest at the bottom, each with its port and MIDI channel. Only listed: whatever they play
/// or record has happened already. With the keyboard on it, the arrow keys, Page Up and Down,
/// Home and End scroll it.
fn heard(app: &mut LoopcraftApp, ui: &mut Ui, area: Rect) {
    let p = ui.painter();
    let (head, well) = area.split_top_bottom_at_y(area.top() + LINE);
    widgets::label(p, head, "Incoming MIDI: what arrives, newest last, whether or not it plays", 12.0, t::TEXT_DIM());
    let well = well.with_max_y(well.bottom() - 6.0);
    widgets::sunken(p, well, 3.0, t::INSET_DARK());
    let hint = "Incoming MIDI history: the arrow keys, Page Up, Page Down, Home and End scroll it";
    let resp = widgets::hit(app, ui, "settings.midi.monitor", well, Sense::focusable_noninteractive(), hint);
    let messages: Vec<_> = app
        .settings
        .heard
        .iter()
        .map(|(port, event)| {
            let (channel, message) = describe(event);
            match channel {
                Some(channel) => format!("{port}   Ch {}   {message}", channel + 1),
                None => format!("{port}   {message}"),
            }
        })
        .collect();
    widgets::access(app, ui, resp.id, |node| {
        node.set_role(egui::accesskit::Role::ScrollView);
        node.set_value(messages.join("\n"));
    });
    let pages = [egui::Key::PageUp, egui::Key::PageDown, egui::Key::Home, egui::Key::End];
    let keys = app.focus.canvas_with(ui, &resp, pages.map(|key| egui::KeyboardShortcut::new(egui::Modifiers::NONE, key)).into());
    let inner = well.shrink2(vec2(8.0, 3.0));
    // Positive scrolls back, towards the oldest; the scroll area keeps it within the history.
    let page = (inner.height() - LINE).max(LINE);
    let scroll: f32 = keys
        .iter()
        .map(|(_, key)| match key {
            egui::Key::ArrowUp => LINE,
            egui::Key::ArrowDown => -LINE,
            egui::Key::PageUp => page,
            egui::Key::PageDown => -page,
            egui::Key::Home => 1e6,
            egui::Key::End => -1e6,
            _ => 0.0,
        })
        .sum();
    let mut log = widgets::group(app, ui, egui::Id::unique("settings.midi.monitor"), inner, || "Incoming MIDI".into());
    widgets::access(app, &log, log.unique_id(), |node| {
        node.set_role(egui::accesskit::Role::Log);
        node.set_live(egui::accesskit::Live::Polite);
        node.set_read_only();
    });
    egui::ScrollArea::vertical().min_scrolled_height(0.0).stick_to_bottom(true).auto_shrink(false).show(&mut log, |ui| {
        if scroll != 0.0 {
            ui.scroll_with_delta(vec2(0.0, scroll));
        }
        let row = |ui: &mut Ui, text: String| {
            ui.add(egui::Label::new(egui::RichText::new(text).font(t::font(11.0)).color(t::TEXT())).wrap().selectable(false));
        };
        if app.settings.heard.is_empty() {
            row(ui, "Play a key or move a control on a port that is switched on".into());
        }
        // Each message keeps its number as its row's identity, so that only a new one is announced.
        let first = app.settings.heard_count.saturating_sub(app.settings.heard.len() as u64);
        for (number, text) in (first..).zip(messages) {
            ui.scope_builder(egui::UiBuilder::new().scope_id(egui::Id::unique(("settings.midi.monitor", number))), |ui| row(ui, text));
        }
    });
}

/// A message as the MIDI monitor lists it: its MIDI channel (none for sync), and what it says in
/// the numbers the device sent.
fn describe(event: &MidiEvent) -> (Option<u8>, String) {
    let key = |key: u8| format!("{} ({key})", crate::piano::key_name(key));
    let byte = |value: f32| (value * 127.0).round() as u8;
    match *event {
        MidiEvent::Note(note) if note.vel == 0 => (Some(note.channel), format!("Note off {}", key(note.key))),
        MidiEvent::Note(note) => (Some(note.channel), format!("Note on {} vel {}", key(note.key), note.vel)),
        MidiEvent::Control(control) if control.cc == PITCH_BEND => (Some(control.channel), format!("Pitch bend {}", (control.value * 16383.0).round() as u16)),
        MidiEvent::Control(control) => (Some(control.channel), format!("CC {} = {}", control.cc, byte(control.value))),
        MidiEvent::Pressure { channel, key: Some(at), value } => (Some(channel), format!("Key pressure {} = {}", key(at), byte(value))),
        MidiEvent::Pressure { channel, key: None, value } => (Some(channel), format!("Channel pressure = {}", byte(value))),
        MidiEvent::Sync { message: SyncMessage::Position(at), .. } => (None, format!("Song position {at}")),
        MidiEvent::Sync { message, .. } => (None, format!("{message:?}")),
    }
}

fn curves() -> [(String, Value); 5] {
    use prefs::VelocityCurve::*;
    [("Linear", Linear), ("Soft", Soft), ("Hard", Hard), ("Fixed", Fixed), ("Custom", Custom)].map(|(name, curve)| (name.to_string(), json!(curve)))
}

/// The height of the custom velocity curve under the MIDI input ports.
const CURVE_H: f32 = 156.0;
/// How close the pointer has to be to a point of the curve to take it.
const GRAB: f32 = 7.0;

/// The struck velocities the point `i` of `points` can move between: one point to a struck velocity.
fn room(points: &[[u8; 2]], i: usize) -> (u8, u8) {
    let low = i.checked_sub(1).and_then(|before| points.get(before)).map_or(0, |p| p[0].saturating_add(1));
    let high = points.get(i + 1).map_or(127, |p| p[0].saturating_sub(1));
    (low, high.max(low))
}

/// The custom velocity curve of the MIDI input port `port`, to shape: how hard a key is struck
/// runs to the right, how hard it plays upwards. A click adds a point, a press on one takes it
/// (and selects it) until it is let go, moving it by as much as the pointer moves, a right-click
/// takes one away; the last key struck on the port shows where it lands. Beside it the same from
/// the keyboard: the selected point, its two velocities (arrow keys move them), Add and Remove.
/// Each point registers as `settings.midi.curve.<n>`.
fn velocity_curve(app: &mut LoopcraftApp, ui: &Ui, area: Rect, port: &str) {
    let velocity = prefs::velocity_of(port);
    let (graph, side) = area.split_left_right_at_x(area.left() + area.height());
    let hint = "Click to add a point, drag one to move it, right-click one to take it away";
    let resp = widgets::hit(app, ui, "settings.midi.curve", graph, Sense::click_and_drag(), hint);
    let plot = graph.shrink(7.0);
    let at = |[x, y]: [u8; 2]| pos2(plot.left() + plot.width() * f32::from(x) / 127.0, plot.bottom() - plot.height() * f32::from(y) / 127.0);
    let vel = |v: f32| (v * 127.0).round().clamp(0.0, 127.0) as u8;
    let under = |pos: Pos2| [vel((pos.x - plot.left()) / plot.width()), vel((plot.bottom() - pos.y) / plot.height())];
    // The point nearest `pos`, within reach.
    let near = |points: &[[u8; 2]], pos: Pos2| {
        let distances = points.iter().map(|point| at(*point).distance(pos)).enumerate();
        distances.filter(|(_, d)| *d <= GRAB).min_by(|a, b| a.1.total_cmp(&b.1)).map(|(i, _)| i)
    };

    let mut points = velocity.points.clone();
    let (pressed, released, down, latest, origin) = ui.input(|i| {
        // A press let go within the same frame has no origin left: its event still has it.
        let press = i.events.iter().find_map(|event| match event {
            egui::Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed: true, .. } => Some(*pos),
            _ => None,
        });
        (i.pointer.primary_pressed(), i.pointer.primary_released(), i.pointer.primary_down(), i.pointer.latest_pos(), i.pointer.press_origin().or(press))
    });
    // A press on a point holds it until the button is let go, however little the pointer moves.
    let mut held = app.settings.curve_drag.filter(|(i, from, _)| points.get(*i) == Some(from));
    if pressed && resp.contains_pointer() {
        held = origin.and_then(|pos| near(&points, pos)).and_then(|i| Some((i, *points.get(i)?, origin?)));
    }
    if let (Some((i, [x, y], origin)), Some(pos)) = (held, latest) {
        let (by, (low, high)) = (pos - origin, room(&points, i));
        let moved = [vel(f32::from(x) / 127.0 + by.x / plot.width()).clamp(low, high), vel(f32::from(y) / 127.0 - by.y / plot.height())];
        if let Some(slot) = points.get_mut(i) {
            *slot = moved;
        }
        app.settings.curve_point = Some(moved[0]);
    }
    let mut changed = false;
    if held.is_some() && !down {
        // Written once, as it is let go (a hold the window lost track of is dropped).
        changed = released && held.is_some_and(|(i, from, _)| points.get(i) != Some(&from));
        held = None;
    } else if let Some(pos) = resp.interact_pointer_pos().filter(|pos| resp.clicked() && near(&points, *pos).is_none()) {
        if points.len() < prefs::MAX_VELOCITY_POINTS {
            let point = under(pos);
            (app.settings.curve_point, changed) = (Some(point[0]), true);
            points.push(point);
        } else {
            app.status = format!("A velocity curve holds {} points at most: take one away first", prefs::MAX_VELOCITY_POINTS);
        }
    } else if let Some(i) = resp.interact_pointer_pos().filter(|_| resp.secondary_clicked()).and_then(|pos| near(&points, pos)) {
        points.remove(i);
        changed = true;
    }
    app.settings.curve_drag = held;
    let shaped = prefs::Velocity { points: points.clone(), ..velocity };

    // Beside it: whose curve it is, the selected point with its two velocities, Add and Remove,
    // the last strike, and a way back to straight.
    let side = side.shrink2(vec2(10.0, 0.0));
    let p = ui.painter();
    let row = |n: f32, x: f32, w: f32| Rect::from_min_size(side.min + vec2(x, n * 26.0), vec2(w, 22.0));
    widgets::label(p, row(0.0, 0.0, side.width()), &format!("Velocity curve of {port}"), 12.0, t::TEXT());
    let selected = points.iter().position(|point| Some(point[0]) == app.settings.curve_point).or((!points.is_empty()).then_some(0));
    if let Some(n) = selected {
        let options: Vec<(String, Value)> = points.iter().enumerate().map(|(n, [x, y])| (format!("Point {}: {x} to {y}", n + 1), json!(n))).collect();
        let hint = "The point the velocities below and Remove are for";
        if let Some(picked) = pick(app, ui, "settings.midi.curve.point", row(1.0, 0.0, 150.0), &json!(n), &options, hint) {
            app.settings.curve_point = picked.as_u64().and_then(|m| points.get(m as usize)).map(|point| point[0]);
        }
    }
    let hint = "Adds a point in the widest gap, on the curve as it runs";
    if text_button(app, ui, "settings.midi.curve.add", row(1.0, 156.0, 50.0), "Add", false, hint) {
        let xs: Vec<u8> = std::iter::once(0).chain(points.iter().map(|point| point[0])).chain([127]).collect();
        let gap = xs.windows(2).filter_map(|pair| Some((*pair.first()?, *pair.get(1)?))).max_by_key(|(a, b)| b.saturating_sub(*a));
        match gap.filter(|(a, b)| b.saturating_sub(*a) > 1) {
            Some((a, b)) if points.len() < prefs::MAX_VELOCITY_POINTS => {
                let x = a + (b - a) / 2;
                points.push([x, shaped.apply(x)]);
                (app.settings.curve_point, changed) = (Some(x), true);
            }
            _ => app.status = format!("A velocity curve holds {} points at most: take one away first", prefs::MAX_VELOCITY_POINTS),
        }
    }
    if let Some(n) = selected.filter(|n| *n < points.len()) {
        // (In reading order: Remove beside Add, before the velocities; it acts after them.)
        let remove = text_button(app, ui, "settings.midi.curve.remove", row(1.0, 212.0, 64.0), "Remove", false, "Takes the selected point away");
        let ([x, y], (low, high)) = (points.get(n).copied().unwrap_or_default(), room(&points, n));
        let show = |v: f64| format!("{v:.0}");
        widgets::label(p, row(2.0, 0.0, 46.0), "Struck", 12.0, t::TEXT_DIM());
        let (id, at) = ("settings.midi.curve.struck", row(2.0, 46.0, 44.0));
        let struck = if low < high {
            let hint = "How hard a key is struck at the selected point. Drag up or down, or use the arrow keys";
            dial(app, ui, id, at, f64::from(x), (1.0, f64::from(low), f64::from(high)), show, hint)
        } else {
            // Its neighbours leave it no room: shown, not set.
            let resp = widgets::hit(app, ui, id, at, Sense::hover(), "How hard a key is struck at the selected point: its neighbours hold it there");
            widgets::lcd(p, at, &show(f64::from(x)), 13.0, t::TEXT_DIM(), Align2::CENTER_CENTER);
            widgets::access(app, ui, resp.id, |node| node.set_value(show(f64::from(x))));
            None
        };
        widgets::label(p, row(2.0, 102.0, 40.0), "Plays", 12.0, t::TEXT_DIM());
        let hint = "How hard it plays at the selected point. Drag up or down, or use the arrow keys";
        let plays = dial(app, ui, "settings.midi.curve.plays", row(2.0, 142.0, 44.0), f64::from(y), (1.0, 0.0, 127.0), show, hint);
        if (struck.is_some() || plays.is_some())
            && let Some(point) = points.get_mut(n)
        {
            *point = [struck.map_or(x, |v| v as u8), plays.map_or(y, |v| v as u8)];
            (app.settings.curve_point, changed) = (Some(point[0]), true);
        }
        if remove {
            points.remove(n);
            (app.settings.curve_point, changed) = (None, true);
        }
    }
    if changed {
        app.exec("options.velocity", json!({"port": port, "points": points}));
    }

    // The last key struck on this port, and where it landed.
    let struck = app.settings.struck.get(port).copied();
    let shaped = prefs::Velocity { points: points.clone(), ..shaped };
    let (text, colour) = match struck {
        Some(v) => (format!("Last key: struck {v} plays {}", shaped.apply(v)), t::TEXT()),
        None => ("Strike a key to see where it lands".to_string(), t::TEXT_DIM()),
    };
    widgets::label(p, row(3.0, 0.0, side.width()), &text, 12.0, colour);
    let reset = Rect::from_min_size(pos2(side.left(), graph.bottom() - 24.0), vec2(side.width().min(120.0), 24.0));
    if text_button(app, ui, "settings.midi.curve.reset", reset, "Straight", false, "Takes every point away: notes play as struck") && !points.is_empty() {
        app.exec("options.velocity", json!({"port": port, "points": []}));
    }
    // What the graph shows, told in words.
    widgets::access(app, ui, resp.id, |node| {
        let through: Vec<String> = points.iter().map(|[x, y]| format!("{x} plays {y}")).collect();
        let through = if through.is_empty() { "as struck".to_string() } else { through.join(", ") };
        node.set_value(format!("{through}. {text}"));
    });

    widgets::lcd(p, graph, "", 10.0, t::TEXT(), Align2::LEFT_TOP);
    let faint = t::line(t::TEXT_DIM().gamma_multiply(0.3));
    for quarter in [32, 64, 96] {
        p.vline(at([quarter, 0]).x, plot.y_range(), faint);
        p.hline(plot.x_range(), at([0, quarter]).y, faint);
    }
    // As struck, to compare with; then the curve from end to end.
    p.line_segment([at([0, 0]), at([127, 127])], faint);
    let first = points.first().filter(|point| point[0] == 0).is_none().then_some([0, 0]);
    let last = points.last().filter(|point| point[0] == 127).is_none().then_some([127, 127]);
    let line = first.into_iter().chain(points.iter().copied()).chain(last).map(at).collect();
    p.add(egui::Shape::line(line, egui::Stroke::new(1.5, t::ACCENT())));
    // The selected point is lit.
    let selected = points.iter().position(|point| Some(point[0]) == app.settings.curve_point).unwrap_or(0);
    for (n, point) in points.iter().enumerate() {
        p.circle_filled(at(*point), 3.5, t::BORDER());
        p.circle_filled(at(*point), 2.5, if n == selected { t::ACCENT() } else { t::TEXT() });
        app.register(&format!("settings.midi.curve.{n}"), Rect::from_center_size(at(*point), vec2(2.0 * GRAB, 2.0 * GRAB)));
    }
    if let Some(v) = struck {
        let landed = at([v.min(127), shaped.apply(v)]);
        p.vline(landed.x, plot.y_range(), t::line(t::LED().gamma_multiply(0.5)));
        p.circle_filled(landed, 3.0, t::LED());
    }
}

/// Where the user's scripts are found, as the Keyboard tab shows it.
const SCRIPTS_PLACE: &str = "Tools > Scripts";
/// While the Keyboard tab is open, the most often it reads the scripts folder again, in seconds.
const SCRIPTS_EVERY: f64 = 1.0;

/// A line of the Keyboard tab: a command or one of the user's scripts, by its place in
/// [`COMMANDS`] or among the scripts listed. What it shows is made only for the lines in sight.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Row {
    Command(usize),
    Script(usize),
}

/// Every command, then the user's scripts (`names`), as the search has them.
fn rows(query: &str, names: &[String]) -> Vec<Row> {
    let has = |text: &str| query.is_empty() || text.as_bytes().windows(query.len()).any(|part| part.eq_ignore_ascii_case(query.as_bytes()));
    let commands = COMMANDS.iter().enumerate().filter(|(_, c)| has(c.label) || has(c.menu) || has(c.id)).map(|(n, _)| Row::Command(n));
    let every = has(SCRIPTS_PLACE);
    let scripts = names.iter().enumerate().filter(|(_, name)| every || has(name)).map(|(n, _)| Row::Script(n));
    commands.chain(scripts).collect()
}

/// What a line in sight shows and does.
struct Line<'a> {
    target: Bound,
    label: &'a str,
    /// Where it is found: its menu, or a command's id when it has none.
    place: std::borrow::Cow<'a, str>,
    /// What it is bound to now, and when nobody changed it.
    keys: String,
    own: &'static str,
    /// Its shortcut cell and its reset button. A script's name may hold dots, so what a control
    /// does comes before the name: `settings.keyboard.scripts.key.<name>`, `….reset.<name>`.
    cell: String,
    reset: String,
}

fn line(row: Row, names: &[String]) -> Option<Line<'_>> {
    Some(match row {
        Row::Command(n) => {
            let c = COMMANDS.get(n)?;
            Line {
                target: Bound::Command(c.id),
                label: c.label,
                // Commands without a menu item are told apart by their id.
                place: if c.menu.is_empty() { c.id.into() } else { c.menu.replace('/', " > ").into() },
                keys: prefs::shortcut_of(c.id),
                own: c.shortcut,
                cell: format!("settings.keyboard.{}", c.id),
                reset: format!("settings.keyboard.{}.reset", c.id),
            }
        }
        Row::Script(n) => {
            let name = names.get(n)?;
            Line {
                target: Bound::Script(name.clone()),
                label: name,
                place: SCRIPTS_PLACE.into(),
                keys: prefs::script_shortcut(name),
                own: "",
                // (No command's id starts with `scripts.`.)
                cell: format!("settings.keyboard.scripts.key.{name}"),
                reset: format!("settings.keyboard.scripts.reset.{name}"),
            }
        }
    })
}

/// The user's scripts as the Keyboard tab lists them, and when they were read: read as the tab
/// opens, and again at most every [`SCRIPTS_EVERY`] seconds while it is open.
fn scripts(app: &mut LoopcraftApp) -> (f64, Vec<String>) {
    match app.settings.scripts.take() {
        Some((at, names)) if (0.0..SCRIPTS_EVERY).contains(&(app.now - at)) => (at, names),
        _ => (app.now, all_scripts()),
    }
}

/// Every one of the user's scripts, however many (the menu lists so many; a key may be bound to
/// any), in the order the menu lists them. A folder that cannot be read through gives the menu's.
fn all_scripts() -> Vec<String> {
    let Some(all) = loopcraft_engine::scripts::all_names() else { return loopcraft_engine::scripts::names() };
    let mut names: Vec<String> = all.into_iter().collect();
    names.sort_by_key(|name| name.to_lowercase());
    names
}

/// Every command and every script of the user's with its shortcut. Clicking a shortcut makes it
/// wait for the next combination pressed (see [`capture`]).
fn keyboard(app: &mut LoopcraftApp, ui: &mut Ui, area: Rect) {
    let (head, rest) = area.split_top_bottom_at_y(area.top() + 24.0);
    let (field, all) = head.split_left_right_at_x(head.right() - 96.0);
    let edit = ui.put(field, egui::TextEdit::singleline(&mut app.settings.search).hint_text("Search commands and scripts").desired_width(field.width()));
    app.register("settings.keyboard.search", edit.rect);
    let hint = "Every command gets its own shortcut back, and your scripts none";
    if text_button(app, ui, "settings.keyboard.resetAll", all.with_min_x(all.left() + 6.0), "Reset all", false, hint) {
        app.exec("options.resetShortcuts", json!({}));
    }
    let (read, names) = scripts(app);
    let found = rows(app.settings.search.trim(), &names);
    list(app, ui, "settings.keyboard.list", rest.with_min_y(rest.top() + 6.0), found.len(), |app, ui, n, row| {
        let Some(c) = found.get(n).and_then(|found| line(*found, &names)) else { return };
        let p = ui.painter();
        let (text, right) = row.shrink2(vec2(0.0, 1.0)).split_left_right_at_x(row.right() - 142.0);
        let (name, path) = text.split_left_right_at_fraction(0.46);
        widgets::label(p, name.with_min_x(name.left() + 4.0).with_max_x(name.right() - 6.0), c.label, 12.0, t::TEXT());
        widgets::label(p, path.with_max_x(path.right() - 6.0), &c.place, 11.0, t::TEXT_DIM());

        let (cell, reset) = right.split_left_right_at_x(right.right() - 34.0);
        let keys = &c.keys;
        let waiting = app.settings.capture.as_ref() == Some(&c.target);
        let hint = "Click, then press the new keys. Esc cancels, Delete clears";
        let resp = widgets::hit(app, ui, &c.cell, cell, Sense::click(), hint);
        let (shown, color) = match (waiting, control::parse_shortcut(keys)) {
            (true, _) => ("Press the keys…", t::ACCENT()),
            (_, Some(_)) => (keys.as_str(), t::TEXT()),
            // Set from outside with a key this keyboard does not know.
            (_, None) => (keys.as_str(), t::RECORD()),
        };
        widgets::lcd(p, cell, shown, 11.5, color, Align2::CENTER_CENTER);
        // Told by what it binds, not by the hint every cell shares.
        widgets::access(app, ui, resp.id, |node| {
            node.set_label(format!("Shortcut of {}", c.label));
            node.set_description(hint);
            node.set_value(if waiting || !keys.is_empty() { shown } else { "None" });
        });
        if resp.clicked() {
            app.settings.capture = (!waiting).then(|| c.target.clone());
        }
        let reset = Rect::from_center_size(reset.center(), vec2(22.0, 20.0));
        let (hint, told) = match c.target {
            Bound::Command(_) => ("Back to this command's own shortcut", "Reset the shortcut of"),
            Bound::Script(_) => ("Leave this script without a shortcut", "Clear the shortcut of"),
        };
        if *keys != c.own {
            let resp = widgets::icon_button(app, ui, &c.reset, reset, Icon::Undo, false, t::TEXT(), hint);
            widgets::access(app, ui, resp.id, |node| node.set_label(format!("{told} {}", c.label)));
            if resp.clicked() {
                app.exec("options.shortcut", shortcut_params(&c.target, None));
            }
        }
    });
    app.settings.scripts = Some((read, names));
}

fn general(app: &mut LoopcraftApp, ui: &Ui, rows: &mut Rows, current: &Value) {
    // The last follows the system's text scale (after the sizes, so that each keeps its id: .7 is 200%).
    let system = Sight::of(&prefs::Prefs::default(), app.settings.system).scale;
    let scales: Vec<(String, Value)> = [0.75, 0.9, 1.0, 1.1, 1.25, 1.5, 1.75, 2.0]
        .iter()
        .map(|s| (format!("{:.0}%", s * 100.0), json!(s)))
        .chain(std::iter::once((format!("Follow system ({:.0}%)", system * 100.0), Value::Null)))
        .collect();
    let hint = "Interface scale: the size of everything on screen; Follow system takes the operating system's text size";
    choice(app, ui, "settings.general.scale", rows.next(ui, "Interface scale"), "ui_scale", current, &scales, hint);
    let every: Vec<(String, Value)> =
        [5u32, 15, 30, 60, 120, 300].iter().map(|s| (if *s < 60 { format!("Every {s} seconds") } else { format!("Every {} min", s / 60) }, json!(s))).collect();
    choice(
        app,
        ui,
        "settings.general.autosave",
        rows.next(ui, "Recovery copy"),
        "autosave_secs",
        current,
        &every,
        "How often unsaved work is copied for recovery",
    );

    let display = rows.next(ui, "Tempo of new projects");
    let display = Rect::from_min_size(display.min, vec2(96.0, display.height()));
    let hint = "Tempo of new projects: drag up or down";
    number(app, ui, "settings.general.tempo", display, "default_tempo", current, (1.0, 10.0, 522.0), |tempo| format!("{tempo:.0} BPM"), hint);

    toggle(
        app,
        ui,
        "settings.general.typingKeyboard",
        rows.next(ui, "Typing keyboard"),
        "typing_keyboard",
        current,
        "The computer keyboard plays the selected channel",
    );
    toggle(app, ui, "settings.general.metronome", rows.next(ui, "Metronome"), "metronome", current, "A click on every beat while playing");
    let sounds: Vec<(String, Value)> = ClickSound::ALL.iter().map(|s| (format!("{s:?}"), json!(s))).collect();
    let hint = "What the metronome and the recording count-in click with";
    choice(app, ui, "settings.general.metronomeSound", rows.next(ui, "Metronome sound"), "metronome_sound", current, &sounds, hint);
    let hint = "When LoopCraft starts: open the project you last opened or saved, instead of a new one";
    toggle(app, ui, "settings.general.reopen", rows.next(ui, "Reopen last project"), "reopen_last", current, hint);
    let hint = "When LoopCraft starts without a project: show the welcome window (Help > Welcome)";
    toggle(app, ui, "settings.general.welcome", rows.next(ui, "Welcome on start"), "show_welcome", current, hint);
    let hint = "A double-click on a pattern opens the piano roll, even when the pattern is only steps (off: those open in the channel rack)";
    toggle(app, ui, "settings.general.alwaysPianoRoll", rows.next(ui, "Always open piano roll"), "always_piano_roll", current, hint);
    let hint = "Piano roll at clicked bar: double-click a pattern clip to open its piano roll at that bar (off: at the pattern's first bar)";
    toggle(app, ui, "settings.general.pianoRollAtClick", rows.next(ui, "Piano roll at clicked bar"), "piano_roll_at_click", current, hint);
    let hint = "High contrast: stronger lettering and outlines around every control, in the theme you use";
    let (high_contrast, reduce_motion) = (t::high_contrast(), !t::eases());
    let setting = ("high_contrast", "High contrast");
    system_toggle(app, ui, "settings.general.highContrast", rows.next(ui, setting.1), setting, current, high_contrast, hint);
    let hint = "Reduce motion: nothing fades or eases in, lists do not scroll smoothly, and the meters do not fall back slowly";
    let setting = ("reduce_motion", "Reduce motion");
    system_toggle(app, ui, "settings.general.reduceMotion", rows.next(ui, setting.1), setting, current, reduce_motion, hint);
}

fn themes(app: &mut LoopcraftApp, ui: &Ui, area: Rect) {
    const THEMES: [(Theme, &str, &str); 3] = [(Theme::Charcoal, "charcoal", "Charcoal"), (Theme::Dark, "dark", "Dark"), (Theme::Light, "light", "Light")];
    let p = ui.painter().clone();
    let active = t::current();
    let width = area.width() / THEMES.len() as f32;
    for (n, (theme, id, name)) in THEMES.into_iter().enumerate() {
        let cell = Rect::from_min_size(pos2(area.left() + width * n as f32, area.top()), vec2(width, 132.0)).shrink(5.0);
        let resp = widgets::hit(app, ui, &format!("settings.theme.{id}"), cell, Sense::click(), &format!("Use the {name} theme"));
        // The swatch is painted in its own theme's tokens: borrow them for a moment.
        t::set(theme);
        let (window, bar, inset, accent, led, text) = (t::WINDOW(), t::TOOLBAR(), t::INSET_DARK(), t::ACCENT(), t::LED(), t::TEXT());
        t::set(active);
        widgets::raised(&p, cell, 4.0, window, resp.is_pointer_button_down_on());
        let face = cell.shrink(5.0);
        p.rect_filled(Rect::from_min_size(face.min, vec2(face.width(), 16.0)), 2.0, bar);
        let well = Rect::from_min_max(face.min + vec2(0.0, 22.0), face.max - vec2(0.0, 26.0));
        p.rect_filled(well, 2.0, inset);
        for step in 0..4 {
            let key = Rect::from_min_size(well.min + vec2(8.0 + 26.0 * step as f32, 10.0), vec2(20.0, well.height() - 20.0));
            p.rect_filled(key, 2.0, if step % 2 == 0 { accent } else { bar });
        }
        p.circle_filled(pos2(face.right() - 10.0, face.top() + 8.0), 3.5, led);
        p.text(pos2(face.center().x, face.bottom() - 11.0), Align2::CENTER_CENTER, name, t::font(13.0), text);
        if theme == active {
            p.rect_stroke(cell.expand(2.0), 5.0, egui::Stroke::new(2.0, t::ACCENT()), egui::StrokeKind::Outside);
        }
        if resp.clicked() {
            app.exec("options.set", json!({"theme": id}));
        }
    }
}

fn body(app: &mut LoopcraftApp, ui: &mut Ui, tab: Tab) {
    let (rect, _) = ui.allocate_exact_size(SIZE, Sense::hover());
    let p = ui.painter().clone();
    p.rect_filled(rect, egui::CornerRadius { nw: 0, ne: 0, sw: 4, se: 4 }, t::RACK());
    let inner = rect.shrink(PAD);

    let pitch = (inner.width() + 4.0) / Tab::ALL.len() as f32;
    for (n, other) in Tab::ALL.into_iter().enumerate() {
        let (id, caption) = (other.id(), ["Audio", "MIDI", "General", "Keyboard", "Theme"].get(n).copied().unwrap_or_default());
        let at = Rect::from_min_size(inner.min + vec2(pitch * n as f32, 0.0), vec2(pitch - 4.0, 24.0));
        if text_button(app, ui, &format!("settings.tab.{id}"), at, caption, other == tab, &format!("{caption} settings")) {
            app.exec(&format!("options.{id}"), json!({}));
        }
    }

    let panel = Rect::from_min_max(inner.min + vec2(0.0, 32.0), inner.max - vec2(0.0, 32.0));
    widgets::sunken(&p, panel, 4.0, t::INSET());
    let area = panel.shrink(10.0);
    let mut rows = Rows { left: area.left(), right: area.right(), y: area.top() };
    let current = json!(app.session.prefs());
    match tab {
        Tab::Audio => audio(app, ui, &mut rows, &current),
        Tab::Midi => midi(app, ui, area, &current),
        Tab::General => general(app, ui, &mut rows, &current),
        Tab::Keyboard => keyboard(app, ui, area),
        Tab::Theme => themes(app, ui, area),
    }

    let foot = Rect::from_min_max(pos2(inner.left(), inner.bottom() - 24.0), inner.max);
    if text_button(
        app,
        ui,
        "settings.reset",
        Rect::from_min_size(foot.min, vec2(130.0, 24.0)),
        "Reset to defaults",
        false,
        "Puts every setting back as it came",
    ) {
        app.exec("options.reset", json!({}));
    }
    if text_button(app, ui, "settings.close", Rect::from_min_max(pos2(foot.right() - 88.0, foot.top()), foot.max), "Close", false, "Close the settings") {
        app.session.view.settings = None;
    }
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::rc::Rc;

    use egui::{Event, Key, Modifiers};
    use egui_kittest::kittest::Queryable;

    use super::*;
    use crate::rig::sandbox;

    #[test]
    fn clicked_bar_switch_announces_its_label_and_state() {
        use crate::rig::Rig;
        use egui::accesskit::Role;
        use egui_kittest::kittest::{NodeT, Queryable};

        let mut rig = Rig::with(loopcraft_engine::Session::default(), 0.1);
        rig.run("options.general", json!({}));
        let toggled = |rig: &Rig| rig.h.get_by_role_and_label(Role::Switch, "Piano roll at clicked bar").accesskit_node().toggled();
        assert_eq!(toggled(&rig), Some(false.into()));
        rig.click("settings.general.pianoRollAtClick");
        assert_eq!(toggled(&rig), Some(true.into()));
    }

    const METRONOME_PICKER: &str = "settings.audio.metronomeTrack";

    fn metronome_settings() -> crate::rig::Rig {
        let mut session = loopcraft_engine::Session::default();
        std::sync::Arc::make_mut(&mut session.project).mixer.resize_with(loopcraft_project::MAX_INSERTS, Default::default);
        session.view.settings = Some(Tab::Audio);
        crate::rig::Rig::with(session, 1.0 / 60.0)
    }

    #[test]
    fn metronome_destinations_that_share_a_name_show_their_slots() {
        let mut session = loopcraft_engine::Session::default();
        session.execute("mixer.set", &json!({"insert": 2, "name": "Click"})).unwrap();
        session.execute("mixer.set", &json!({"insert": 3, "name": "Click"})).unwrap();
        let rig = crate::rig::Rig::with(session, 1.0 / 60.0);
        let labels: Vec<String> = tracks(rig.app(), &json!({}), "metronome_track", "Output").into_iter().map(|(label, _)| label).collect();
        assert_eq!(labels[..4], ["Output", "Insert 1", "2: Click", "3: Click"]);
    }

    #[test]
    fn audio_settings_can_pick_master_and_the_last_metronome_insert() {
        let mut rig = metronome_settings();
        let picker = METRONOME_PICKER;
        let count = loopcraft_project::MAX_INSERTS;
        rig.click(picker);
        rig.click(&format!("{picker}.0"));
        assert_eq!(rig.app().session.prefs().metronome_track, -1);
        rig.click(picker);
        let last = format!("{picker}.{count}");
        let screen = rig.h.ctx.content_rect();
        assert!(!screen.contains(rig.rect(&last).center()));
        let over = rig.rect(&format!("{picker}.2")).center();
        rig.send("ui.scroll", json!({"x": over.x, "y": over.y, "dy": -5000}));
        assert!(screen.contains(rig.rect(&last).center()));
        rig.click(&last);
        assert_eq!(rig.app().session.prefs().metronome_track as usize, count - 1);
    }

    #[test]
    fn keyboard_reveals_the_metronome_destination_before_selecting_it() {
        let mut rig = metronome_settings();
        let count = loopcraft_project::MAX_INSERTS;
        let last = format!("{METRONOME_PICKER}.{count}");
        let master = format!("{METRONOME_PICKER}.0");
        let open = |rig: &mut crate::rig::Rig| {
            rig.h.ctx.memory_mut(|m| m.request_focus(egui::Id::unique(METRONOME_PICKER)));
            rig.key("Enter");
        };
        open(&mut rig);
        assert!(rig.app().out_of_sight(&last));
        rig.key("End");
        assert!(rig.has(&last) && !rig.app().out_of_sight(&last));
        rig.key("Enter");
        assert_eq!(rig.app().session.prefs().metronome_track as usize, count - 1);

        open(&mut rig);
        rig.key("End");
        assert!(rig.app().out_of_sight(&master));
        rig.key("Home");
        assert!(rig.has(&master) && !rig.app().out_of_sight(&master));
        rig.key("Enter");
        assert_eq!(rig.app().session.prefs().metronome_track, -1);
    }

    /// Record armed and the pattern playing from its start, as the app's frame sees it: the take is open.
    fn start_take(app: &mut LoopcraftApp) {
        app.exec("transport.record", json!({"on": true}));
        app.recording = true;
        app.transport = crate::Transport { playing: true, tick: 0.0 };
        app.record_pass();
    }

    /// One frame of the keyboards in which `key` goes down and comes up again (else pressed once
    /// more it would be a repeat, which a shortcut cell does not take).
    fn press(app: &mut LoopcraftApp, ctx: &egui::Context, key: Key, modifiers: Modifiers) {
        let stroke = |pressed| Event::Key { key, physical_key: None, pressed, repeat: false, modifiers };
        frame(app, ctx, vec![Event::ModifiersChanged(modifiers), stroke(true), stroke(false)]);
    }

    /// One frame of the keyboards with `events`.
    fn frame(app: &mut LoopcraftApp, ctx: &egui::Context, events: Vec<Event>) {
        ctx.begin_pass(egui::RawInput { events, ..Default::default() });
        app.keyboards(ctx);
        // No renderer to hand the font atlas to.
        ctx.end_pass().textures_delta.clear();
    }

    /// Lets go of `key`: pressed again, it is a new press, not a repeat.
    fn release(ctx: &egui::Context, key: Key) {
        let events = vec![Event::Key { key, physical_key: None, pressed: false, repeat: false, modifiers: Modifiers::NONE }];
        ctx.begin_pass(egui::RawInput { events, ..Default::default() });
        ctx.end_pass().textures_delta.clear();
    }

    #[test]
    fn a_shortcut_cell_takes_the_next_combination_without_running_anything() {
        let dir = sandbox("keys");
        let ctx = egui::Context::default();
        let mut app = LoopcraftApp::new(loopcraft_engine::Session::default());
        let ctrl = Modifiers::CTRL | Modifiers::COMMAND;
        // The keys the preferences take are this keyboard's, each by the one name a cell writes, so
        // two spellings that differ are two different keys.
        let names: Vec<&str> = Key::ALL.iter().map(|key| key.name()).collect();
        assert_eq!(prefs::KEYS, names.as_slice());
        for name in prefs::KEYS {
            assert_eq!(Key::from_name(name).map(Key::name), Some(*name));
        }
        // The other names this keyboard knows a key by are read as that key, as it reads them.
        for (alias, key) in prefs::KEY_ALIASES {
            assert_eq!(Key::from_name(alias).map(Key::name), Some(*key), "{alias}");
        }
        let forms = |name: &str| {
            [name.to_lowercase(), name.to_uppercase(), format!("Key{name}"), format!("Digit{name}"), format!("Numpad{name}"), format!("Arrow{name}")]
        };
        for form in prefs::KEYS.iter().flat_map(|name| forms(name)) {
            assert_eq!(prefs::key_named(&form), Key::from_name(&form).map(Key::name), "{form}");
        }
        // What a cell would write is what the commands already say: conflicts are found by spelling.
        for c in COMMANDS.iter().filter(|c| !c.shortcut.is_empty()) {
            let parsed = control::parse_shortcut(c.shortcut).unwrap_or_else(|| panic!("{}: {} is no shortcut", c.id, c.shortcut));
            assert_eq!(control::format_shortcut(parsed.modifiers, parsed.logical_key), c.shortcut, "{}", c.id);
        }

        // Ctrl+T is the typing keyboard's: pressed into the metronome's cell it moves there, and
        // neither command runs.
        app.exec("options.keyboard", json!({}));
        app.settings.capture = Some(Bound::Command("options.metronome"));
        press(&mut app, &ctx, Key::T, ctrl);
        assert_eq!((prefs::shortcut_of("options.metronome"), prefs::shortcut_of("options.typingKeyboard")), ("Ctrl+T".into(), String::new()));
        assert!(app.settings.capture.is_none() && app.session.typing_keyboard && !app.session.metronome);
        assert!(app.notice.contains("Ctrl+T was the shortcut of Typing keyboard"), "{}", app.notice);
        // From then on the dispatcher follows it, and the old combination does nothing.
        press(&mut app, &ctx, Key::T, ctrl);
        assert!(app.session.typing_keyboard && app.session.metronome);
        press(&mut app, &ctx, Key::M, ctrl);
        assert!(app.session.metronome);

        // A bare key is a shortcut too, and does not play the typing keyboard on its way in.
        let panic = || Some(Bound::Command("transport.panic"));
        app.settings.capture = panic();
        press(&mut app, &ctx, Key::Z, Modifiers::NONE);
        assert_eq!(prefs::shortcut_of("transport.panic"), "Z");
        assert!(app.held.is_empty() && app.session.with_renderer(|r| r.voice_count()) == 0);

        // Esc backs out; Backspace and Delete leave the command without a shortcut.
        app.settings.capture = panic();
        press(&mut app, &ctx, Key::Escape, Modifiers::NONE);
        assert_eq!((app.settings.capture.clone(), prefs::shortcut_of("transport.panic")), (None, "Z".into()));
        for key in [Key::Backspace, Key::Delete] {
            app.exec("options.shortcut", json!({"command": "transport.panic"}));
            app.settings.capture = panic();
            press(&mut app, &ctx, key, Modifiers::NONE);
            assert_eq!((app.settings.capture.clone(), prefs::shortcut_of("transport.panic")), (None, String::new()));
        }

        // A piano roll grid command: one of another's second combinations moves to it, and the notice says so;
        // Tab is refused there and the shortcut stays; Backspace clears it, as for every command.
        app.settings.capture = Some(Bound::Command("pianoRoll.addNote"));
        press(&mut app, &ctx, Key::ArrowRight, ctrl | Modifiers::ALT);
        assert_eq!(prefs::shortcut_of("pianoRoll.addNote"), "Ctrl+Alt+Right");
        assert!(app.notice.contains("Ctrl+Alt+Right no longer runs Move notes right"), "{}", app.notice);
        // (Backspace and Delete are still held from above.)
        release(&ctx, Key::Backspace);
        release(&ctx, Key::Delete);
        app.settings.capture = Some(Bound::Command("pianoRoll.addNote"));
        press(&mut app, &ctx, Key::Backspace, Modifiers::NONE);
        assert_eq!(prefs::shortcut_of("pianoRoll.addNote"), "");
        app.exec("options.shortcut", json!({"command": "pianoRoll.addNote"}));
        app.settings.capture = Some(Bound::Command("pianoRoll.deleteNotes"));
        press(&mut app, &ctx, Key::Tab, Modifiers::NONE);
        assert!(prefs::shortcut_of("pianoRoll.deleteNotes") == "Delete" && app.status.contains("Tab"), "{}", app.status);
        app.settings.capture = Some(Bound::Command("pianoRoll.deleteNotes"));
        press(&mut app, &ctx, Key::Delete, Modifiers::NONE);
        assert_eq!(prefs::shortcut_of("pianoRoll.deleteNotes"), "", "{:?}", app.settings.capture);
        app.exec("options.shortcut", json!({"command": "pianoRoll.deleteNotes"}));

        // A script's cell takes a combination the same way, from the command that had it, and
        // gives it up to a command the same way.
        let saved = app.exec("script.save", json!({"name": "Faster", "text": "transport.tempo {\"bpm\": 150}"}));
        assert!(saved.is_some(), "{}", app.status);
        app.settings.capture = Some(Bound::Script("Faster".into()));
        press(&mut app, &ctx, Key::T, ctrl);
        assert!(app.status.is_empty(), "{}", app.status);
        assert_eq!((prefs::script_shortcuts().get("Faster").cloned(), prefs::shortcut_of("options.metronome")), (Some("Ctrl+T".into()), String::new()));
        assert!(app.notice.contains("Ctrl+T was the shortcut of Metronome"), "{}", app.notice);
        assert!(app.session.metronome && app.session.project.tempo != 150.0, "nothing ran on the way in");
        app.settings.capture = Some(Bound::Command("options.metronome"));
        press(&mut app, &ctx, Key::T, ctrl);
        assert!(prefs::script_shortcuts().is_empty() && app.notice.contains("the script Faster"), "{}", app.notice);
        app.exec("options.shortcut", json!({"script": "Faster", "shortcut": "Ctrl+Shift+Y"}));
        // The Keyboard tab lists it; its reset leaves it without one.
        let names = ["Faster".to_string(), "Slower".to_string()];
        assert_eq!(rows("faster", &names), [Row::Script(0)]);
        let found = line(Row::Script(0), &names).unwrap();
        assert_eq!(
            (found.cell.as_str(), found.reset.as_str(), found.keys.as_str(), &*found.place),
            ("settings.keyboard.scripts.key.Faster", "settings.keyboard.scripts.reset.Faster", "Ctrl+Shift+Y", "Tools > Scripts")
        );
        assert_eq!(rows("Tools > Scripts", &names).iter().filter(|row| matches!(row, Row::Script(_))).count(), 2);
        app.exec("options.shortcut", shortcut_params(&Bound::Script("Faster".into()), None));
        assert!(prefs::script_shortcuts().is_empty());

        // As a desktop keyboard sends a combination: each modifier goes down as a key of its own,
        // frames before the key. The cell waits for the key.
        let held = |key, modifiers| vec![Event::ModifiersChanged(modifiers), Event::Key { key, physical_key: None, pressed: true, repeat: false, modifiers }];
        app.settings.capture = Some(Bound::Script("Faster".into()));
        frame(&mut app, &ctx, held(Key::ControlLeft, ctrl));
        frame(&mut app, &ctx, held(Key::ShiftLeft, ctrl | Modifiers::SHIFT));
        assert!(app.settings.capture.is_some() && prefs::script_shortcuts().is_empty(), "still waiting");
        frame(&mut app, &ctx, held(Key::Y, ctrl | Modifiers::SHIFT));
        assert_eq!((app.settings.capture.clone(), prefs::script_shortcut("Faster")), (None, "Ctrl+Shift+Y".into()));
        // Ctrl+C (or Ctrl+Insert, …) comes from that keyboard as the system's copy, its keys lost:
        // in a script's cell or a command's, the cell says so and keeps waiting, and nothing is
        // bound or taken from Edit ▸ Copy.
        for (row, keys) in [(Bound::Script("Faster".into()), "Ctrl+Shift+Y"), (Bound::Command("options.metronome"), "Ctrl+T")] {
            for clip in [Event::Copy, Event::Cut, Event::Paste("text".into())] {
                app.settings.capture = Some(row.clone());
                frame(&mut app, &ctx, vec![Event::ModifiersChanged(ctrl), clip]);
                assert!(app.settings.capture == Some(row.clone()) && app.notice.contains("copy, cut and paste"), "{}", app.notice);
                let now = match &row {
                    Bound::Script(name) => prefs::script_shortcut(name),
                    Bound::Command(id) => prefs::shortcut_of(id),
                };
                assert_eq!(now, keys);
                let clipboard = ["edit.copy", "edit.cut", "edit.paste"].map(prefs::shortcut_of);
                assert_eq!(clipboard, ["Ctrl+C", "Ctrl+X", "Ctrl+V"].map(String::from));
            }
            press(&mut app, &ctx, Key::Escape, Modifiers::NONE);
            assert!(app.settings.capture.is_none());
        }
        app.exec("options.shortcut", shortcut_params(&Bound::Script("Faster".into()), None));

        // Closing the window ends the wait: the keys are the app's again.
        app.settings.capture = Some(Bound::Command("file.new"));
        app.session.view.settings = None;
        press(&mut app, &ctx, Key::T, ctrl);
        assert!(app.settings.capture.is_none() && !app.session.metronome && prefs::shortcut_of("file.new") == "Ctrl+N");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_combination_runs_only_the_command_it_is_bound_to() {
        let dir = sandbox("exact-keys");
        let ctx = egui::Context::default();
        let mut app = LoopcraftApp::new(loopcraft_engine::Session::default());
        let ctrl = Modifiers::CTRL | Modifiers::COMMAND;
        app.exec("transport.tempo", json!({"bpm": 150}));
        // A Shift or Alt that Ctrl+Z does not name makes another combination: it does not undo.
        press(&mut app, &ctx, Key::Z, ctrl | Modifiers::ALT);
        assert_eq!(app.session.project.tempo, 150.0);
        // With Redo moved, its old combination is bound to nothing and does nothing.
        app.exec("options.shortcut", json!({"command": "edit.redo", "shortcut": "Ctrl+Y"}));
        release(&ctx, Key::Z);
        press(&mut app, &ctx, Key::Z, ctrl | Modifiers::SHIFT);
        assert_eq!(app.session.project.tempo, 150.0);
        // The combinations it is bound to still run it.
        release(&ctx, Key::Z);
        press(&mut app, &ctx, Key::Z, ctrl);
        assert_ne!(app.session.project.tempo, 150.0);
        press(&mut app, &ctx, Key::Y, ctrl);
        assert_eq!(app.session.project.tempo, 150.0);
        app.exec("options.shortcut", json!({"command": "edit.undo", "shortcut": "Ctrl+Equals"}));
        app.exec("options.shortcut", json!({"command": "edit.redo", "shortcut": "Ctrl+Plus"}));
        press(&mut app, &ctx, Key::Equals, ctrl);
        assert_ne!(app.session.project.tempo, 150.0);
        press(&mut app, &ctx, Key::Plus, ctrl);
        assert_eq!(app.session.project.tempo, 150.0);

        app.exec("options.shortcut", json!({"command": "edit.undo", "shortcut": "F5"}));
        // On macOS, physical Control can be down while Command is up.
        press(&mut app, &ctx, Key::F5, Modifiers::CTRL);
        assert_eq!(app.session.project.tempo, 150.0);
        press(&mut app, &ctx, Key::F5, Modifiers::NONE);
        assert_ne!(app.session.project.tempo, 150.0);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Keys, Pads, any extra test ports and those plugged in since. A port delivers only while it is open.
    #[derive(Clone, Default)]
    struct Ports {
        extra: Vec<&'static str>,
        open: Rc<RefCell<BTreeSet<String>>>,
        sent: Rc<RefCell<Vec<(&'static str, [u8; 3])>>>,
        plugged: Rc<RefCell<Vec<String>>>,
        busy_released: Rc<std::cell::Cell<bool>>,
    }

    impl MidiInputHost for Ports {
        fn ports(&self) -> Vec<String> {
            ["Keys", "Pads"].into_iter().chain(self.extra.iter().copied()).map(String::from).chain(self.plugged.borrow().iter().cloned()).collect()
        }

        fn open(&mut self, ports: &BTreeSet<String>) -> Result<(), String> {
            // "Busy" opens once released; a "Stuck …" port never does. Every failure is said, as a system host does.
            let busy = |name: &String| name.starts_with("Stuck") || (name == "Busy" && !self.busy_released.get());
            *self.open.borrow_mut() = self.ports().into_iter().filter(|name| ports.contains(name) && !busy(name)).collect();
            let failed: Vec<_> = ports.iter().filter(|name| busy(name)).map(|name| format!("{name}: in use")).collect();
            if failed.is_empty() { Ok(()) } else { Err(failed.join("; ")) }
        }

        /// As the system host does: the named port opening is success, whatever else failed.
        fn enable(&mut self, name: &str, wanted: &BTreeSet<String>) -> Result<(), String> {
            let result = self.open(wanted);
            if self.open.borrow().contains(name) { Ok(()) } else { result.and(Err(format!("{name}: disconnected"))) }
        }

        fn poll(&mut self) -> Vec<(std::sync::Arc<str>, MidiEvent)> {
            let open = self.open.borrow();
            self.sent
                .borrow_mut()
                .drain(..)
                .filter(|(port, _)| open.contains(*port))
                // A sync message takes its first byte alone.
                .filter_map(|(port, message)| Some((port.into(), MidiEvent::parse(&message).or_else(|| MidiEvent::parse_at(&message[..1], 0))?)))
                .collect()
        }
    }

    #[test]
    fn midi_notes_play_and_record_like_the_typing_keyboard_on_the_ports_switched_on() {
        let dir = sandbox("midi");
        let ctx = egui::Context::default();
        let ports = Ports::default();
        let mut app = LoopcraftApp::new(loopcraft_engine::Session::default()).with_midi_input(Box::new(ports.clone()));
        let play = |app: &mut LoopcraftApp, port, message| {
            ports.sent.borrow_mut().push((port, message));
            app.midi_input();
        };
        let voices = |app: &LoopcraftApp| app.session.with_renderer(|r| r.voice_count());

        // Nothing is switched on yet. A saved port that is not connected is not an error.
        sync(&mut app, &ctx);
        play(&mut app, "Keys", [0x90, 60, 100]);
        assert_eq!((voices(&app), ports.open.borrow().len()), (0, 0));
        app.exec("options.set", json!({"midi_inputs": ["Keys", "Unplugged"]}));
        sync(&mut app, &ctx);
        assert!(app.status.is_empty() && ports.open.borrow().contains("Keys"));

        // The port that is on plays the selected channel; the other is not heard.
        play(&mut app, "Pads", [0x90, 64, 100]);
        assert_eq!(voices(&app), 0);
        play(&mut app, "Keys", [0x90, 60, 100]);
        play(&mut app, "Keys", [0xB0, 1, 64]);
        assert_eq!((voices(&app), app.held.len()), (1, 1));
        play(&mut app, "Keys", [0x80, 60, 0]);
        assert!(app.held.is_empty() && app.session.project.patterns[0].notes.is_empty(), "not recording: nothing written");

        // Record armed and the pattern playing: the note lands in it, as hard as it was struck.
        start_take(&mut app);
        play(&mut app, "Keys", [0x91, 62, 64]);
        app.transport.tick = 48.0;
        play(&mut app, "Keys", [0x91, 62, 0]);
        let notes: Vec<_> = app.session.project.patterns[0].notes.values().flatten().cloned().collect();
        assert_eq!(notes.len(), 1);
        assert_eq!((notes[0].key, notes[0].start, notes[0].len, notes[0].vel), (62, 0, 48, 64.0 / 127.0));

        // A port that will not open is a message; switched off, a port falls silent; Rescan opens again.
        app.exec("options.set", json!({"midi_inputs": ["Busy"]}));
        sync(&mut app, &ctx);
        assert!(app.status.contains("MIDI input: Busy"), "{}", app.status);
        app.exec("options.set", json!({"midi_inputs": []}));
        sync(&mut app, &ctx);
        play(&mut app, "Keys", [0x90, 65, 100]);
        assert!(app.held.is_empty() && ports.open.borrow().is_empty());
        app.exec("options.set", json!({"midi_inputs": ["Pads"]}));
        sync(&mut app, &ctx);
        ports.open.borrow_mut().clear();
        app.settings.rescan();
        sync(&mut app, &ctx);
        assert!(ports.open.borrow().contains("Pads") && listed(&mut app.settings)[2] == ["Keys", "Pads"]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn midi_rig(ports: &Ports) -> crate::rig::Rig {
        let host = ports.clone();
        // Four frames a second: a scan of the ports every eight.
        crate::rig::Rig::hosted(loopcraft_engine::Session::default(), 0.25, move |app| app.with_midi_input(Box::new(host)))
    }

    #[test]
    fn a_keyboard_connected_while_the_app_runs_is_named_in_a_notice_that_switches_it_on() {
        let dir = sandbox("midi-hotplug");
        let ports = Ports::default();
        let mut rig = midi_rig(&ports);
        rig.run("options.set", json!({"midi_inputs": ["Keys", "Unplugged"]}));
        let notices = |rig: &crate::rig::Rig| rig.app().last_widgets.iter().filter(|(id, _)| id == "settings.midi.connected").count();

        // What is connected as the app starts is no news: Pads stays off, unannounced.
        rig.frames(12);
        assert_eq!(notices(&rig), 0);

        // Plugged in with Settings closed: one notice names it, and keeps naming only it.
        assert!(rig.app().session.view.settings.is_none());
        ports.plugged.borrow_mut().push("Synth (USB)".into());
        rig.frames(12);
        assert_eq!(notices(&rig), 1);
        rig.h.get_by_label("MIDI keyboard connected: Synth (USB)");
        assert!(!ports.open.borrow().contains("Synth (USB)"), "not on until asked");

        // Enable switches it on beside the ports that were on, and its next note lands in the armed pattern.
        rig.click("settings.midi.connected.enable");
        assert_eq!(notices(&rig), 0);
        assert_eq!(rig.app().session.prefs().midi_inputs, ["Keys", "Synth (USB)", "Unplugged"].map(String::from).into());
        assert_eq!(*ports.open.borrow(), ["Keys", "Synth (USB)"].map(String::from).into());
        let app = rig.h.state_mut();
        start_take(app);
        ports.sent.borrow_mut().push(("Synth (USB)", [0x90, 64, 127]));
        app.midi_input();
        app.transport.tick = 24.0;
        ports.sent.borrow_mut().push(("Synth (USB)", [0x80, 64, 0]));
        app.midi_input();
        let notes: Vec<_> = app.session.project.patterns[0].notes.values().flatten().map(|n| (n.key, n.start, n.len)).collect();
        assert_eq!(notes, [(64, 0, 24)]);
        app.recording = false;

        // Unplugged and plugged again it is on already: no notice, it is simply opened again.
        ports.plugged.borrow_mut().clear();
        rig.frames(12);
        assert_eq!(*ports.open.borrow(), ["Keys".to_owned()].into());
        ports.plugged.borrow_mut().push("Synth (USB)".into());
        rig.frames(12);
        assert_eq!(notices(&rig), 0);
        assert!(ports.open.borrow().contains("Synth (USB)"));

        // Another one, dismissed, stays off.
        ports.plugged.borrow_mut().push("Drums".into());
        rig.frames(12);
        assert_eq!(notices(&rig), 1);
        rig.click("settings.midi.connected.dismiss");
        assert_eq!(notices(&rig), 0);
        assert!(!rig.app().session.prefs().midi_inputs.contains("Drums"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_busy_keyboard_can_retry_or_dismiss_while_settings_is_closed() {
        let ports = Ports::default();
        let mut rig = midi_rig(&ports);
        rig.run("options.set", json!({"midi_inputs": ["Keys"]}));
        for retry in [false, true] {
            ports.plugged.borrow_mut().push("Busy".into());
            rig.frames(12);
            rig.click("settings.midi.connected.enable");
            rig.h.get_by_label("Retry");
            assert!(rig.h.output().shapes.iter().any(|shape| matches!(&shape.shape, egui::Shape::Text(t) if t.galley.text() == "Busy: in use")));
            assert!(rig.app().session.view.settings.is_none());
            assert_eq!(*ports.open.borrow(), ["Keys".to_owned()].into());
            assert_eq!(rig.app().session.prefs().midi_inputs, *ports.open.borrow());
            if retry {
                ports.busy_released.set(true);
                rig.click("settings.midi.connected.enable");
                start_take(rig.h.state_mut());
                ports.sent.borrow_mut().push(("Busy", [0x90, 64, 127]));
                rig.h.state_mut().midi_input();
                rig.h.state_mut().transport.tick += 24.0;
                ports.sent.borrow_mut().push(("Busy", [0x80, 64, 0]));
                rig.h.state_mut().midi_input();
                assert!(rig.app().session.project.patterns[0].notes.values().flatten().any(|note| note.key == 64 && note.len == 24));
                assert_eq!(*ports.open.borrow(), ["Busy", "Keys"].map(String::from).into());
            } else {
                rig.click("settings.midi.connected.dismiss");
                ports.plugged.borrow_mut().clear();
                rig.frames(12);
            }
            assert!(!rig.has("settings.midi.connected"));
        }
    }

    #[test]
    fn a_busy_keyboard_beside_failing_inputs_keeps_its_actions_on_a_small_scaled_screen() {
        let stuck = ["Stuck Controller One", "Stuck Controller Two", "Stuck Controller Three", "Stuck Controller Four", "Stuck Controller Five"];
        let ports = Ports { extra: stuck.to_vec(), ..Ports::default() };
        let mut rig = midi_rig(&ports);
        rig.run("options.set", json!({"ui_scale": 2.5}));
        rig.h.set_size(vec2(1024.0, 600.0) / 2.5);
        rig.h.state_mut().session.view.browser = true;
        let mut saved: BTreeSet<String> = stuck.map(String::from).into();
        saved.insert("Keys".into());
        rig.run("options.set", json!({"midi_inputs": saved}));
        rig.frames(12);
        ports.plugged.borrow_mut().push("Busy".into());
        rig.frames(12);
        rig.click("settings.midi.connected.enable");
        let actions_fit = |rig: &crate::rig::Rig| {
            let screen = rig.h.ctx.content_rect();
            let (enable, dismiss) = (rig.rect("settings.midi.connected.enable"), rig.rect("settings.midi.connected.dismiss"));
            screen.contains_rect(enable) && screen.contains_rect(dismiss)
        };
        // Only the named keyboard's failure is said, not every saved input's.
        rig.h.get_by_label("Retry");
        let texts = |rig: &crate::rig::Rig| -> Vec<String> {
            rig.h
                .output()
                .shapes
                .iter()
                .filter_map(|shape| if let egui::Shape::Text(t) = &shape.shape { Some(t.galley.text().to_owned()) } else { None })
                .collect()
        };
        assert!(texts(&rig).iter().any(|text| text == "Busy: in use") && !texts(&rig).iter().any(|text| text.contains("Stuck")));
        assert!(actions_fit(&rig));
        assert_eq!(*ports.open.borrow(), ["Keys".to_owned()].into());

        // However long the failure, it is cut to the room there is and the actions stay on screen.
        rig.h.state_mut().settings.midi_error = Some(("Busy".into(), "The port could not be opened. ".repeat(40)));
        rig.frames(1);
        assert!(actions_fit(&rig));
        assert!(
            rig.h
                .output()
                .shapes
                .iter()
                .any(|shape| matches!(&shape.shape, egui::Shape::Text(t) if t.galley.elided && t.galley.text().starts_with("The port")))
        );

        // Retried once free: the next note is recorded and Keys stays on beside it.
        ports.busy_released.set(true);
        rig.click("settings.midi.connected.enable");
        assert!(!rig.has("settings.midi.connected"));
        saved.insert("Busy".into());
        assert_eq!(rig.app().session.prefs().midi_inputs, saved);
        assert_eq!(*ports.open.borrow(), ["Busy", "Keys"].map(String::from).into());
        let app = rig.h.state_mut();
        start_take(app);
        ports.sent.borrow_mut().push(("Busy", [0x90, 64, 127]));
        app.midi_input();
        app.transport.tick += 24.0;
        ports.sent.borrow_mut().push(("Busy", [0x80, 64, 0]));
        app.midi_input();
        assert!(app.session.project.patterns[0].notes.values().flatten().any(|note| note.key == 64 && note.len == 24));
    }

    #[test]
    fn midi_notices_keep_each_keyboard_until_answered_or_disconnected() {
        let ports = Ports::default();
        let mut rig = midi_rig(&ports);
        ports.plugged.borrow_mut().extend(["Bass", "Organ", "Spare"].map(String::from));
        rig.frames(12);
        ports.plugged.borrow_mut().retain(|name| name != "Spare");
        ports.plugged.borrow_mut().push("Accordion".into());
        rig.frames(12);
        assert!(rig.app().session.view.settings.is_none());
        for name in ["Bass", "Organ", "Accordion"] {
            rig.h.get_by_label(&format!("MIDI keyboard connected: {name}"));
            rig.click("settings.midi.connected.enable");
        }
        assert!(!rig.has("settings.midi.connected"));
        assert_eq!(*ports.open.borrow(), ["Bass", "Organ", "Accordion"].map(String::from).into());
    }

    #[test]
    fn midi_notice_announces_each_displayed_name_once_without_moving_focus() {
        use egui_kittest::kittest::NodeT;

        let ports = Ports::default();
        let mut rig = midi_rig(&ports);
        let focus = egui::Id::unique("transport.play");
        rig.h.ctx.memory_mut(|m| m.request_focus(focus));
        ports.plugged.borrow_mut().extend(["Bass (USB)", "Organ: Keys"].map(String::from));
        let mut changes = Vec::new();
        let mut previous = None;
        for frame in 0..24 {
            if frame == 12 {
                ports.plugged.borrow_mut().remove(0);
            }
            rig.frames(1);
            assert_eq!(rig.h.ctx.memory(|m| m.focused()), Some(focus));
            let current = rig.h.query_by(|node| node.live() == egui::accesskit::Live::Polite).map(|node| (node.accesskit_node().id(), node.value()));
            if current != previous
                && let Some((_, name)) = &current
            {
                changes.push(name.clone());
            }
            previous = current;
        }
        let names: Vec<_> = changes.iter().map(|name| name.as_deref()).collect();
        assert_eq!(names, [Some("MIDI keyboard connected: Bass (USB)"), Some("MIDI keyboard connected: Organ: Keys")]);
    }

    #[test]
    fn midi_notice_preserves_every_saved_input_at_capacity() {
        let ports = Ports::default();
        let mut rig = midi_rig(&ports);
        rig.run("options.set", json!({"ui_scale": 2.5}));
        assert_eq!(rig.h.ctx.zoom_factor(), 2.5);
        rig.h.set_size(vec2(1024.0, 600.0) / 2.5);
        rig.h.state_mut().session.view.browser = true;
        let mut saved: BTreeSet<_> = (1..prefs::MAX_PORTS).map(|i| format!("Keyboard {i}")).collect();
        saved.insert("Keys".into());
        rig.run("options.set", json!({"midi_inputs": saved}));
        ports.plugged.borrow_mut().extend(["Launchkey Mini MK3", "Zither"].map(String::from));
        rig.frames(12);
        for name in ["Launchkey Mini MK3", "Zither"] {
            rig.click("settings.midi.connected.enable");
            assert_eq!(rig.app().session.prefs().midi_inputs, saved);
            assert_eq!(*ports.open.borrow(), ["Keys".to_owned()].into());
            assert!(rig.app().status.contains("Switch one off") && rig.app().status.contains(name));
            assert!(rig.app().session.view.settings.is_none());
            let title = rig.rect("settings.midi.connected");
            let enable = rig.rect("settings.midi.connected.enable");
            let dismiss = rig.rect("settings.midi.connected.dismiss");
            let screen = rig.h.ctx.content_rect();
            assert!(screen.contains_rect(enable) && screen.contains_rect(dismiss) && enable.right() <= dismiss.left());
            let message_row = Rect::from_min_max(title.left_bottom(), pos2(title.right(), enable.top()));
            for (label, row) in
                [(format!("MIDI keyboard connected: {name}"), title), ("All 64 inputs are enabled. Switch one off in MIDI settings.".into(), message_row)]
            {
                let (ink, clip) = rig
                    .h
                    .output()
                    .shapes
                    .iter()
                    .find_map(|shape| match &shape.shape {
                        egui::Shape::Text(text) if text.galley.text() == label => {
                            assert!(!text.galley.elided);
                            Some((text.visual_bounding_rect(), shape.clip_rect))
                        }
                        _ => None,
                    })
                    .expect("notice text painted");
                assert!(row.intersect(clip).intersect(screen).contains_rect(ink), "{label}: ink {ink:?}, row {row:?}, clip {clip:?}");
            }
            rig.h.get_by_label(&format!("MIDI keyboard connected: {name}"));
            if name == "Launchkey Mini MK3" {
                rig.click("settings.midi.connected.dismiss");
            }
        }
        saved.remove("Keyboard 1");
        rig.run("options.set", json!({ "midi_inputs": saved }));
        rig.click("settings.midi.connected.enable");
        saved.insert("Zither".into());
        assert_eq!(rig.app().session.prefs().midi_inputs, saved);
        assert!(!rig.has("settings.midi.connected"));
    }

    /// Two ports, "Keys" and "Pads", as a system has them: one can fail to open, and what a port
    /// sent waits to be taken whether or not it is still open (as the native host's inbox does).
    #[derive(Clone, Default)]
    struct Plugged {
        failing: Rc<RefCell<BTreeSet<String>>>,
        sent: Rc<RefCell<Vec<(&'static str, [u8; 3])>>>,
        on_open: Rc<RefCell<Option<(&'static str, [u8; 3])>>>,
    }

    impl MidiInputHost for Plugged {
        fn ports(&self) -> Vec<String> {
            vec!["Keys".into(), "Pads".into()]
        }

        fn open(&mut self, ports: &BTreeSet<String>) -> Result<(), String> {
            let failed: Vec<String> = ports.intersection(&self.failing.borrow()).map(|port| format!("{port}: in use")).collect();
            if let Some(event) = self.on_open.borrow_mut().take_if(|(port, _)| ports.contains(*port) && !self.failing.borrow().contains(*port)) {
                self.sent.borrow_mut().push(event);
            }
            if failed.is_empty() { Ok(()) } else { Err(failed.join("; ")) }
        }

        fn poll(&mut self) -> Vec<(std::sync::Arc<str>, MidiEvent)> {
            self.sent.borrow_mut().drain(..).filter_map(|(port, message)| Some((port.into(), MidiEvent::parse(&message)?))).collect()
        }
    }

    #[test]
    fn ports_opened_again_end_what_they_can_no_longer_let_go() {
        let dir = sandbox("midi-preview");
        let ctx = egui::Context::default();
        let mut session = loopcraft_engine::Session::default();
        session.add_sample("tone", loopcraft_dsp::AudioBuffer { sample_rate: 48_000, channels: vec![vec![0.5; 480_000]] });
        session.execute("channel.add", &json!({"kind": "sampler", "sample": "tone"})).unwrap();
        // The rack preview's key of that sampler, the last row.
        let key = prefs::RACK_PREVIEW_KEY + (session.project.channels.len() - 1) as u8;
        let ports = Plugged::default();
        let mut app = LoopcraftApp::new(session).with_midi_input(Box::new(ports.clone()));
        // The keyboards play the sampler too.
        app.session.channel = app.session.project.channels.len() - 1;
        let queue = |port, message| ports.sent.borrow_mut().push((port, message));
        let play = |app: &mut LoopcraftApp, port, message| {
            queue(port, message);
            app.midi_input();
        };
        // How many voices still sound a second on.
        let settled = |app: &LoopcraftApp| {
            let mut block = vec![0.0f32; 2 * 4800];
            app.session.with_renderer(|r| {
                (0..10).for_each(|_| r.render(&mut block));
                r.voice_count()
            })
        };
        app.exec("options.set", json!({"midi_inputs": ["Keys"], "midi_rack_preview": 10}));
        sync(&mut app, &ctx);
        play(&mut app, "Keys", [0x99, key, 100]);
        app.exec("options.set", json!({"midi_inputs": ["Keys", "Pads"]}));
        sync(&mut app, &ctx);
        assert_eq!(settled(&app), 1, "enabling Pads preserves the Keys preview");
        play(&mut app, "Pads", [0x99, key, 100]);
        play(&mut app, "Keys", [0x90, key, 100]);
        assert_eq!(settled(&app), 3);

        // Keys was unplugged and another device took its name, its key struck again from before
        // still on its way: Rescan connects every port anew, so no key-up of a preview key held
        // through that may come. Every preview note ends, and the late key does not start one.
        queue("Keys", [0x99, key, 100]);
        *ports.on_open.borrow_mut() = Some(("Pads", [0x99, key, 100]));
        app.settings.rescan();
        sync(&mut app, &ctx);
        app.midi_input();
        // The new Pads strike survives cleanup; the old Keys preview release leaves the
        // ordinary Keys note at the same pitch sounding until its own key-up.
        assert_eq!(settled(&app), 2);
        play(&mut app, "Pads", [0x89, key, 0]);
        assert_eq!(settled(&app), 1);
        play(&mut app, "Keys", [0x89, key, 0]);
        assert_eq!(settled(&app), 1);
        play(&mut app, "Keys", [0x80, key, 0]);
        assert_eq!(settled(&app), 0);
        // The same where a port that is there fails to open again.
        play(&mut app, "Keys", [0x99, key, 100]);
        assert_eq!(settled(&app), 1);
        ports.failing.borrow_mut().insert("Keys".into());
        app.settings.rescan();
        sync(&mut app, &ctx);
        assert!(app.status.contains("MIDI input: Keys: in use"), "{}", app.status);
        assert_eq!(settled(&app), 0);
        ports.failing.borrow_mut().clear();
        app.settings.rescan();
        sync(&mut app, &ctx);

        // A keyboard's notes on a port switched off: the keys it let go before are let go, and a
        // key it struck is not played. The other port's note sounds on until its own key-up.
        play(&mut app, "Keys", [0x90, 60, 100]);
        play(&mut app, "Keys", [0xB0, 64, 127]);
        play(&mut app, "Keys", [0x90, 62, 100]);
        play(&mut app, "Keys", [0x80, 62, 0]);
        play(&mut app, "Keys", [0x91, 61, 100]);
        play(&mut app, "Pads", [0x90, 64, 100]);
        assert_eq!(settled(&app), 4);
        app.exec("options.midiRemote", json!({"on": true}));
        app.exec("controller.learn", json!({"target": {"type": "tempo"}}));
        app.exec("options.set", json!({"midi_inputs": ["Pads"]}));
        queue("Keys", [0x80, 64, 0]);
        queue("Keys", [0x80, 61, 0]);
        queue("Keys", [0x80, 60, 0]);
        queue("Keys", [0xB0, 64, 0]);
        queue("Keys", [0x90, 62, 100]);
        t::install_fonts(&ctx);
        ctx.run_ui(egui::RawInput::default(), |ui| app.frame(ui)).textures_delta.clear();
        assert!(app.pedal.is_empty() && app.sustained.is_empty());
        assert_eq!((settled(&app), app.held.iter().map(|held| held.0).collect::<Vec<_>>()), (2, vec![61, 64]));
        play(&mut app, "Pads", [0x80, 64, 0]);
        assert_eq!((settled(&app), app.held.len()), (1, 1));
        assert_eq!(app.session.controllers.learning.len(), 1);
        play(&mut app, "Pads", [0xB0, 11, 127]);
        assert!(app.session.project.controllers.iter().any(|link| link.cc == 11));

        // A newly enabled port can deliver a preview release whose strike we never received.
        play(&mut app, "Pads", [0x90, 48, 100]);
        app.exec("options.set", json!({"midi_inputs": ["Keys", "Pads"]}));
        sync(&mut app, &ctx);
        play(&mut app, "Keys", [0x81, 61, 0]);
        play(&mut app, "Keys", [0x89, 48, 0]);
        assert_eq!(settled(&app), 1);
        app.exec("options.set", json!({"midi_rack_preview": 1}));
        play(&mut app, "Keys", [0x80, 48, 0]);
        assert_eq!(settled(&app), 1);
        play(&mut app, "Pads", [0x80, 48, 0]);
        assert_eq!(settled(&app), 0);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_midi_monitor_lists_what_arrives_in_order_and_leaves_the_score_alone() {
        let dir = sandbox("midi-monitor");
        let ctx = egui::Context::default();
        let ports = Ports::default();
        let mut app = LoopcraftApp::new(loopcraft_engine::Session::default()).with_midi_input(Box::new(ports.clone()));
        app.exec("options.set", json!({"midi_inputs": ["Keys"]}));
        sync(&mut app, &ctx);
        let before = json!(*app.session.project);
        let listed = |app: &LoopcraftApp| -> Vec<(String, Option<u8>, String)> {
            app.settings.heard.iter().map(|(port, event)| (port.to_string(), describe(event).0, describe(event).1)).collect()
        };

        // Record disarmed: a note on, controller 74 (linked to nothing), a message on the port that
        // is off, and a note off, all in one frame.
        assert!(!app.recording);
        for (port, message) in [("Keys", [0x92, 60, 100]), ("Keys", [0xB2, 74, 64]), ("Pads", [0x90, 64, 100]), ("Keys", [0x82, 60, 42])] {
            ports.sent.borrow_mut().push((port, message));
        }
        app.settings.rescan();
        sync(&mut app, &ctx);
        assert!(MidiEvent::parse_at(&[0xC2, 10], 0).is_none(), "program changes are unsupported");
        let keys = || "Keys".to_string();
        assert_eq!(
            listed(&app),
            [(keys(), Some(2), "Note on C5 (60) vel 100".into()), (keys(), Some(2), "CC 74 = 64".into()), (keys(), Some(2), "Note off C5 (60)".into())]
        );
        assert_eq!(json!(*app.session.project), before, "the score is untouched");

        // The rest of what is taken reads in the device's own numbers; the clock is not listed.
        let others = [
            (MidiEvent::parse(&[0xE0, 0, 64]).unwrap(), Some(0), "Pitch bend 8192"),
            (MidiEvent::Pressure { channel: 1, key: Some(61), value: 1.0 }, Some(1), "Key pressure C#5 (61) = 127"),
            (MidiEvent::Pressure { channel: 15, key: None, value: 0.0 }, Some(15), "Channel pressure = 0"),
            (MidiEvent::Sync { message: SyncMessage::Start, micros: 0 }, None, "Start"),
            (MidiEvent::Sync { message: SyncMessage::Position(16), micros: 0 }, None, "Song position 16"),
        ];
        for (event, channel, said) in others {
            assert_eq!(describe(&event), (channel, said.to_string()));
        }
        for message in [[0xF8, 0, 0]; 3] {
            ports.sent.borrow_mut().push(("Keys", message));
        }
        assert_eq!(app.settings.midi_events().len(), 3, "clocks are delivered");
        assert_eq!(app.settings.heard.len(), 3, "but not listed");

        // It keeps the latest few, oldest first.
        for key in 0..HEARD as u8 + 10 {
            ports.sent.borrow_mut().push(("Keys", [0x90, key, 1]));
        }
        app.settings.midi_events();
        let heard = listed(&app);
        assert_eq!((heard.len(), heard[0].2.as_str(), heard[HEARD - 1].2.as_str()), (HEARD, "Note on A#0 (10) vel 1", "Note on C#6 (73) vel 1"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn midi_monitor_exposes_full_sources_in_order_and_scrolls_back() {
        use crate::rig::Rig;
        use egui::accesskit::{Live, Role};
        use egui_kittest::kittest::{NodeT, Queryable};

        let dir = sandbox("midi-monitor-log");
        let keys = "Studio controller with a shared port name - Keyboard";
        let pads = "Studio controller with a shared port name - Pads";
        let ports = Ports { extra: vec![keys, pads], ..Default::default() };
        let hosted = ports.clone();
        let mut rig = Rig::hosted(loopcraft_engine::Session::default(), 1.0 / 60.0, move |app| app.with_midi_input(Box::new(hosted)));
        rig.run("options.set", json!({"midi_inputs": [keys, pads]}));
        rig.run("options.midi", json!({}));
        ports.sent.borrow_mut().extend([(keys, [0x92, 60, 100]), (pads, [0xb2, 74, 64]), (keys, [0x82, 60, 42])]);
        rig.frames(3);
        let log = rig.h.get_by_role_and_label(Role::Log, "Incoming MIDI");
        assert!(log.accesskit_node().is_read_only());
        assert_eq!(log.accesskit_node().live(), Live::Polite);
        let rows: Vec<_> = log.query_all_by_role(Role::Label).filter_map(|node| node.value()).collect();
        let first = format!("{keys}   Ch 3   Note on C5 (60) vel 100");
        assert_eq!(rows, [first.clone(), format!("{pads}   Ch 3   CC 74 = 64"), format!("{keys}   Ch 3   Note off C5 (60)")]);

        let widgets = rig.send("ui.widgets", json!({"prefix": "settings.midi.monitor"}));
        assert_eq!(widgets[0]["value"], rows.join("\n"));

        for value in 0..24 {
            ports.sent.borrow_mut().push((pads, [0xb2, 74, value]));
        }
        rig.frames(4);
        let visible = |rig: &Rig, text: &str| {
            rig.h
                .query_by(|node| node.role() == Role::Label && node.value().as_deref() == Some(text))
                .is_some_and(|node| rig.rect("settings.midi.monitor").contains(node.rect().center()))
        };
        assert!(visible(&rig, &format!("{pads}   Ch 3   CC 74 = 23")));
        assert!(!visible(&rig, &first));
        rig.send("ui.scroll", json!({"id": "settings.midi.monitor", "dy": 1500}));
        assert!(visible(&rig, &first));

        // The keyboard reaches it with Tab, scrolls it, and goes on past it. (Opened while a
        // control has the keyboard, the window takes it.)
        let newest = format!("{pads}   Ch 3   CC 74 = 23");
        rig.h.state_mut().session.view.settings = None;
        rig.key("Tab");
        rig.h.state_mut().invoke("options.midi");
        rig.frames(3);
        let mut went = Vec::new();
        while crate::tests_journeys::on(&rig) != "settings.midi.monitor" {
            went.push(crate::tests_journeys::on(&rig));
            rig.key("Tab");
            assert!(went.len() < 40, "Tab never reaches the MIDI monitor: {went:?}");
        }
        rig.key("End");
        assert!(visible(&rig, &newest) && !visible(&rig, &first));
        rig.key("Home");
        assert!(visible(&rig, &first) && !visible(&rig, &newest));
        rig.key("PageDown");
        rig.key("ArrowDown");
        assert!(!visible(&rig, &first));
        rig.key("ArrowUp");
        rig.key("PageUp");
        assert!(visible(&rig, &first));
        rig.key("Tab");
        assert_ne!(crate::tests_journeys::on(&rig), "settings.midi.monitor");

        // Full of the same message, one more is a new row, and only the oldest row goes.
        let rows = |rig: &Rig| -> BTreeSet<_> {
            rig.h.get_by_role_and_label(Role::Log, "Incoming MIDI").query_all_by_role(Role::Label).map(|node| node.accesskit_node().id()).collect()
        };
        ports.sent.borrow_mut().extend([(pads, [0xb2, 74, 7]); HEARD]);
        rig.frames(3);
        let before = rows(&rig);
        ports.sent.borrow_mut().push((pads, [0xb2, 74, 7]));
        rig.frames(3);
        let after = rows(&rig);
        assert_eq!((before.len(), before.difference(&after).count(), after.difference(&before).count()), (HEARD, 1, 1));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn input_scale_keeps_each_midi_ports_and_channels_pitch_until_release() {
        let dir = sandbox("midi-scale");
        for (port, channel) in [("Pads", 0), ("Keys", 1)] {
            for reverse in [false, true] {
                let ports = Ports::default();
                let mut app = LoopcraftApp::new(loopcraft_engine::Session::default()).with_midi_input(Box::new(ports.clone()));
                app.exec("options.set", json!({"midi_inputs": ["Keys", "Pads"]}));
                sync(&mut app, &egui::Context::default());
                let play = |app: &mut LoopcraftApp, port, message| {
                    ports.sent.borrow_mut().push((port, message));
                    app.midi_input();
                };
                let pressure = |app: &mut LoopcraftApp, status, expected| {
                    play(app, "Keys", if status == 0xD0 { [status, 127, 0] } else { [status, 66, 127] });
                    let entry = app.session.log().back().unwrap();
                    assert_eq!(entry.command, "channel.pressure");
                    let p: Value = serde_json::from_str(&entry.params).unwrap();
                    assert_eq!((p["channel"].clone(), p["key"].clone()), expected);
                };
                app.exec("piano.scale", json!({"scale": "major", "midi": true}));
                start_take(&mut app);
                play(&mut app, "Keys", [0x90, 66, 100]);
                pressure(&mut app, 0xA0, (json!(0), json!(65)));
                app.exec("piano.scale", json!({"root": 2}));
                play(&mut app, port, [0x90 + channel, 66, 100]);
                app.exec("channel.select", json!({"channel": 1}));
                pressure(&mut app, 0xA0, (json!(0), json!(65)));
                pressure(&mut app, 0xD0, (json!(1), Value::Null));
                let mut releases = [("Keys", 0, 65), (port, channel, 66)];
                if reverse {
                    releases.reverse();
                }
                for (i, (port, channel, pitch)) in releases.into_iter().enumerate() {
                    app.transport.tick = (i + 1) as f64 * 48.0;
                    play(&mut app, port, [0x80 + channel, 66, 0]);
                    let written = &app.session.project.patterns[0].notes[&app.session.project.channels[0].id];
                    assert_eq!(written.len(), i + 1);
                    assert!(written.iter().any(|n| n.key == pitch && n.len == (i as u32 + 1) * 48));
                }
                assert!(app.held.is_empty());
            }
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn snapped_keys_on_two_channels_and_on_screen_keys_keep_their_own_notes() {
        use loopcraft_engine::pianoroll::InputSource;
        let dir = sandbox("midi-scale-channels");
        for reverse in [false, true] {
            let ports = Ports::default();
            let mut app = LoopcraftApp::new(loopcraft_engine::Session::default()).with_midi_input(Box::new(ports.clone()));
            app.exec("options.set", json!({"midi_inputs": ["Keys"]}));
            sync(&mut app, &egui::Context::default());
            let play = |app: &mut LoopcraftApp, message| {
                ports.sent.borrow_mut().push(("Keys", message));
                app.midi_input();
            };
            let voices = |app: &LoopcraftApp| app.session.with_renderer(|r| r.voice_count());
            let channels = |app: &LoopcraftApp| app.held.iter().filter_map(|h| h.1.index(&app.session.project).map(|ch| (ch, h.0))).collect::<Vec<_>>();
            app.exec("piano.scale", json!({"scale": "major", "midi": true}));
            start_take(&mut app);
            // F on the first channel, then F♯ (snapped to F) on the second: both sound.
            play(&mut app, [0x90, 65, 100]);
            app.exec("channel.select", json!({"channel": 1}));
            play(&mut app, [0x90, 66, 100]);
            assert_eq!((channels(&app), voices(&app)), (vec![(0, 65), (1, 65)], 2));
            // The touch controller's F on the second channel shares its voice, and its release leaves it.
            app.input_key(InputSource::Touch, 65, true, Some(1.0));
            app.input_key(InputSource::Touch, 65, false, None);
            assert_eq!((channels(&app), voices(&app)), (vec![(0, 65), (1, 65)], 2));
            // Either can be let go first; each channel records its own F.
            let mut releases = [(0, 65), (1, 66)];
            if reverse {
                releases.reverse();
            }
            for (i, (channel, key)) in releases.into_iter().enumerate() {
                app.transport.tick = (i + 1) as f64 * 48.0;
                play(&mut app, [0x80, key, 0]);
                assert_eq!(channels(&app).len(), 1 - i);
                let id = app.session.project.channels[channel].id;
                let written: Vec<_> = app.session.project.patterns[0].notes[&id].iter().map(|n| (n.key, n.len)).collect();
                assert_eq!(written, [(65, (i as u32 + 1) * 48)]);
            }
            assert!(app.held.is_empty() && app.keyed.is_empty());
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_keyboard_plays_like_an_instrument_its_pedal_wheel_and_pressure_and_its_curve() {
        let dir = sandbox("midi-play");
        let ctx = egui::Context::default();
        let ports = Ports::default();
        let mut app = LoopcraftApp::new(loopcraft_engine::Session::default()).with_midi_input(Box::new(ports.clone()));
        let play = |app: &mut LoopcraftApp, port, message| {
            ports.sent.borrow_mut().push((port, message));
            app.midi_input();
        };
        let voices = |app: &LoopcraftApp| app.session.with_renderer(|r| r.voice_count());
        let notes = |app: &LoopcraftApp| app.session.project.patterns[0].notes.values().flatten().map(|n| (n.key, n.start, n.len, n.vel)).collect::<Vec<_>>();
        app.exec("options.set", json!({"midi_inputs": ["Keys", "Pads"]}));
        app.exec("options.velocity", json!({"port": "Pads", "curve": "fixed", "amount": 1.0}));
        sync(&mut app, &ctx);
        start_take(&mut app);

        // The pedal (on any port) holds a key let go until it lifts, and the note is recorded that long.
        play(&mut app, "Pads", [0x90, 60, 10]);
        play(&mut app, "Keys", [0xB0, 64, 127]);
        app.transport.tick = 24.0;
        play(&mut app, "Pads", [0x80, 60, 0]);
        assert_eq!((voices(&app), app.held.len(), notes(&app).len()), (1, 1, 0), "still sounding");
        // A key struck again under the pedal ends the note it held and starts over; the typing keyboard is held too.
        app.transport.tick = 48.0;
        play(&mut app, "Keys", [0x90, 60, 127]);
        app.play(62, true, None);
        app.play(62, false, None);
        play(&mut app, "Keys", [0x80, 60, 0]);
        assert_eq!(notes(&app), [(60, 0, 48, 1.0)], "fixed at full, as Pads has it, though struck softly");
        assert_eq!(app.held.len(), 2);
        app.transport.tick = 96.0;
        play(&mut app, "Keys", [0xB0, 64, 0]);
        assert!(app.held.is_empty() && app.sustained.is_empty());
        let mut written = notes(&app);
        written.sort_by_key(|n| n.0);
        assert_eq!(written, [(60, 0, 48, 1.0), (60, 48, 48, 1.0), (62, 48, 48, 0.78)], "Keys plays as struck; the typing keyboard leaves it to the engine");
        app.recording = false;

        // The wheel bends the selected channel and lets it go when another is selected; pressure goes to it too.
        let last = |app: &LoopcraftApp| app.session.log().back().map(|line| (line.command.clone(), line.params.clone())).unwrap_or_default();
        play(&mut app, "Keys", [0xE0, 0x7F, 0x7F]);
        assert_eq!((app.bent, last(&app).0.as_str()), (Some((0, 0)), "channel.bend"));
        play(&mut app, "Keys", [0xA0, 60, 127]);
        assert_eq!(last(&app), ("channel.pressure".to_string(), json!({"channel": 0, "key": 60, "amount": 1.0, "drag": "pressure"}).to_string()));
        app.session.channel = 1;
        app.midi_input();
        assert_eq!((app.bent, last(&app)), (None, ("channel.bend".to_string(), json!({"channel": 0, "amount": 0}).to_string())));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_custom_velocity_curve_shapes_the_notes_recorded_and_outlives_a_restart() {
        let dir = sandbox("midi-curve");
        let ctx = egui::Context::default();
        let ports = Ports::default();
        let mut app = LoopcraftApp::new(loopcraft_engine::Session::default()).with_midi_input(Box::new(ports.clone()));
        let play = |app: &mut LoopcraftApp, message| {
            ports.sent.borrow_mut().push(("Keys", message));
            app.midi_input();
        };
        let notes = |app: &LoopcraftApp| app.session.project.patterns[0].notes.values().flatten().map(|n| (n.key, n.start, n.len, n.vel)).collect::<Vec<_>>();
        app.exec("options.set", json!({"midi_inputs": ["Keys"]}));
        app.exec("options.velocity", json!({"port": "Keys", "points": [[32, 48], [96, 88]]}));
        sync(&mut app, &ctx);
        start_take(&mut app);

        // Struck at 32 and 96, the keys play and are written at 48 and 88; a note on at velocity 0
        // lets the key go, as a note off does.
        let strike = |app: &mut LoopcraftApp, key: u8, vel: u8, at: f64| {
            app.transport.tick = at;
            play(app, [0x90, key, vel]);
            assert_eq!(app.settings.struck.get("Keys"), Some(&vel), "the curve shows where it landed");
            app.transport.tick = at + 24.0;
            play(app, [0x90, key, 0]);
            assert!(app.held.is_empty(), "let go cleanly");
        };
        strike(&mut app, 60, 32, 0.0);
        strike(&mut app, 64, 96, 48.0);
        assert_eq!(notes(&app), [(60, 0, 24, 48.0 / 127.0), (64, 48, 24, 88.0 / 127.0)]);

        // A new start reads the curve from the preferences file, and plays the same.
        loopcraft_engine::prefs::reload();
        assert_eq!(prefs::velocity_of("Keys").points, [[32, 48], [96, 88]]);
        strike(&mut app, 67, 32, 96.0);
        assert_eq!(notes(&app).last(), Some(&(67, 96, 24, 48.0 / 127.0)));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_rack_preview_picker_is_told_by_its_name_and_channel() {
        use egui::accesskit::Role;
        use egui_kittest::kittest::Queryable;
        let dir = sandbox("midi-rack-preview");
        let mut rig = crate::rig::Rig::with(loopcraft_engine::Session::default(), 1.0 / 60.0);
        rig.run("options.midi", json!({}));
        let told = |rig: &crate::rig::Rig| rig.h.get_by_role_and_label(Role::ComboBox, "Rack preview").value();
        assert_eq!(told(&rig).as_deref(), Some("off"));
        rig.run("options.set", json!({"midi_rack_preview": 10}));
        rig.frames(2);
        assert_eq!(told(&rig).as_deref(), Some("ch 10"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_custom_velocity_curve_is_shaped_with_points_on_the_midi_tab() {
        use crate::rig::Rig;
        use egui::accesskit::Role;
        use egui_kittest::kittest::{NodeT, Queryable};
        let dir = sandbox("midi-curve-editor");
        let ports = Ports::default();
        let hosted = ports.clone();
        let mut rig = Rig::hosted(loopcraft_engine::Session::default(), 1.0 / 60.0, move |app| app.with_midi_input(Box::new(hosted)));
        rig.run("options.set", json!({"midi_inputs": ["Keys", "Pads"]}));
        rig.run("options.midi", json!({}));
        assert!(!rig.has("settings.midi.curve"), "closed until a curve is custom");
        rig.click("settings.midi.0.curve");
        rig.click("settings.midi.0.curve.4");
        assert_eq!(prefs::velocity_of("Keys").curve, prefs::VelocityCurve::Custom);

        // Where the struck and played velocities are on the graph.
        let plot = rig.rect("settings.midi.curve").shrink(7.0);
        let at = |x: f32, y: f32| pos2(plot.left() + plot.width() * x / 127.0, plot.bottom() - plot.height() * y / 127.0);
        rig.click_at(at(32.0, 48.0), json!({}));
        rig.click_at(at(96.0, 88.0), json!({}));
        rig.click_at(at(64.0, 64.0), json!({}));
        assert_eq!(prefs::velocity_of("Keys").points, [[32, 48], [64, 64], [96, 88]]);
        // A point is dragged no further than its neighbours, and a right-click takes it away.
        rig.drag(rig.rect("settings.midi.curve.1").center(), at(120.0, 20.0));
        assert_eq!(prefs::velocity_of("Keys").points, [[32, 48], [95, 20], [96, 88]]);
        rig.click_at(rig.rect("settings.midi.curve.1").center(), json!({"button": "secondary"}));
        let shaped = prefs::velocity_of("Keys");
        assert_eq!((shaped.points.as_slice(), shaped.apply(32), shaped.apply(96)), ([[32, 48], [96, 88]].as_slice(), 48, 88));
        let points = || prefs::velocity_of("Keys").points;

        // Of two points within reach of the pointer, the nearer is taken.
        rig.run("options.velocity", json!({"port": "Keys", "points": [[32, 48], [38, 48], [96, 88]]}));
        rig.click_at(rig.rect("settings.midi.curve.1").center(), json!({"button": "secondary"}));
        assert_eq!(points(), [[32, 48], [96, 88]]);
        // A press on a point holds it however little it moves: one velocity up is one up.
        rig.run("options.velocity", json!({"port": "Keys", "points": [[32, 47], [96, 88]]}));
        let from = rig.rect("settings.midi.curve.0").center();
        rig.drag(from, from - vec2(0.0, plot.height() / 127.0));
        assert_eq!((points(), prefs::velocity_of("Keys").apply(32)), (vec![[32, 48], [96, 88]], 48));
        // The same when the press, the move and the release all come in one frame.
        rig.run("options.velocity", json!({"port": "Keys", "points": [[32, 47], [96, 88]]}));
        let (to, primary) = (from - vec2(0.0, plot.height() / 127.0), egui::PointerButton::Primary);
        rig.h.input_mut().events.push(Event::PointerMoved(from));
        rig.frames(2);
        rig.h.input_mut().events.extend([
            Event::PointerButton { pos: from, button: primary, pressed: true, modifiers: Modifiers::NONE },
            Event::PointerMoved(to),
            Event::PointerButton { pos: to, button: primary, pressed: false, modifiers: Modifiers::NONE },
        ]);
        rig.frames(3);
        assert_eq!(points(), [[32, 48], [96, 88]]);

        // The keyboard alone: the selected point's velocities move by the arrows, Add puts a point
        // on the curve in the widest gap, Remove takes the selected one away.
        let tab_to = |rig: &mut Rig, held: &str, id: &str| {
            let mut went = Vec::new();
            for _ in 0..20 {
                went.push(crate::tests_journeys::on(rig));
                if went.last().is_some_and(|on| on == id) {
                    return;
                }
                crate::tests_journeys::chord(rig, held, "Tab");
            }
            panic!("Tab never reaches {id}: {went:?}");
        };
        // (Opened while a control has the keyboard, the window takes it; the curve stays open in it.)
        rig.h.state_mut().session.view.settings = None;
        rig.key("Tab");
        rig.h.state_mut().invoke("options.midi");
        rig.frames(3);
        tab_to(&mut rig, "", "settings.midi.curve.add");
        rig.key("Enter");
        assert_eq!(points(), [[32, 48], [64, 68], [96, 88]]);
        tab_to(&mut rig, "", "settings.midi.curve.plays");
        rig.key("ArrowUp");
        rig.key("ArrowUp");
        assert_eq!(points(), [[32, 48], [64, 70], [96, 88]]);
        rig.key("ArrowDown");
        rig.key("ArrowDown");
        // What assistive technology is told: the point, its velocities, and the curve in words.
        let told = |rig: &mut Rig| {
            let widgets = rig.send("ui.widgets", json!({"prefix": "settings.midi.curve"}));
            let value = |id: &str| widgets.as_array().into_iter().flatten().find(|w| w["id"] == id).map(|w| w["value"].clone()).unwrap_or_default();
            ["settings.midi.curve", "settings.midi.curve.point", "settings.midi.curve.struck", "settings.midi.curve.plays"].map(value)
        };
        assert_eq!(
            told(&mut rig),
            [json!("32 plays 48, 64 plays 68, 96 plays 88. Strike a key to see where it lands"), json!("Point 2: 64 to 68"), json!("64"), json!("68")]
        );
        tab_to(&mut rig, "shift", "settings.midi.curve.remove");
        rig.key("Enter");
        assert_eq!(points(), [[32, 48], [96, 88]]);

        // A drag cut short by a change of tab is not written, and leaves nothing for the next
        // display's drag to start from.
        let center = |rig: &Rig, id: &str| rig.rect(id).center();
        let tempo_was = prefs::stored().default_tempo;
        rig.run("options.general", json!({}));
        let tempo = center(&rig, "settings.general.tempo");
        rig.h
            .input_mut()
            .events
            .extend([Event::PointerMoved(tempo), Event::PointerButton { pos: tempo, button: primary, pressed: true, modifiers: Modifiers::NONE }]);
        rig.frames(2);
        for step in 1..=10 {
            rig.h.input_mut().events.push(Event::PointerMoved(tempo - vec2(0.0, 30.0 * step as f32)));
            rig.frames(1);
        }
        rig.run("options.midi", json!({}));
        rig.h.input_mut().events.push(Event::PointerButton { pos: tempo - vec2(0.0, 300.0), button: primary, pressed: false, modifiers: Modifiers::NONE });
        rig.frames(3);
        assert_eq!(prefs::stored().default_tempo, tempo_was);
        let plays = center(&rig, "settings.midi.curve.plays");
        rig.drag(plays, plays - vec2(0.0, 30.0));
        let y = points()[0][1];
        assert!(y > 48 && y <= 63, "from its own 48, not from the tempo: {:?}", points());
        rig.run("options.velocity", json!({"port": "Keys", "points": [[32, 48], [96, 88]]}));

        // Each velocity's display keeps its own drag, written when it is let go.
        let plays = center(&rig, "settings.midi.curve.plays");
        rig.drag(plays, plays - vec2(0.0, 30.0));
        let [[x, y], next] = points()[..] else { panic!("{:?}", points()) };
        assert!(x == 32 && y > 48 && next == [96, 88], "{:?}", points());
        let struck = center(&rig, "settings.midi.curve.struck");
        rig.drag(struck, struck - vec2(0.0, 30.0));
        assert!(points()[0][0] > 32 && points()[0][1] == y && points()[1] == [96, 88], "{:?}", points());

        // A point its neighbours leave no room has its struck velocity shown, not set: a value, no NaN.
        rig.run("options.velocity", json!({"port": "Keys", "points": [[31, 40], [32, 48], [33, 50]]}));
        rig.click("settings.midi.curve.1");
        let group = rig.h.get_by_role_and_label(Role::Group, "Velocity curve of Keys");
        let locked = group.get_by(|node| node.role() == Role::Label && node.value().as_deref() == Some("32")).accesskit_node();
        assert_eq!(
            (locked.description().as_deref(), locked.numeric_value()),
            (Some("How hard a key is struck at the selected point: its neighbours hold it there"), None)
        );
        rig.run("options.velocity", json!({"port": "Keys", "points": [[32, 48], [96, 88]]}));

        // Each port keeps its own last strike, shown on its own curve.
        ports.sent.borrow_mut().extend([("Keys", [0x90, 60, 32]), ("Pads", [0x90, 62, 100]), ("Keys", [0x90, 60, 0]), ("Pads", [0x90, 62, 0])]);
        rig.frames(2);
        assert_eq!(told(&mut rig)[0], json!("32 plays 48, 96 plays 88. Last key: struck 32 plays 48"));
        rig.run("options.velocity", json!({"port": "Pads", "curve": "custom"}));
        // A screen reader tells the two ports' controls apart, and whose curve is open.
        let editing = |rig: &Rig| ["Keys", "Pads"].map(|port| rig.h.query_by_role_and_label(Role::Group, &format!("Velocity curve of {port}")).is_some());
        for port in ["Keys", "Pads"] {
            rig.h.get_by_role_and_label(Role::Button, &format!("Edit the velocity curve of {port}"));
            rig.h.get_by_role_and_label(Role::ComboBox, &format!("Velocity curve of {port}"));
        }
        assert_eq!(editing(&rig), [true, false]);
        rig.h.get_by_role_and_label(Role::Button, "Edit the velocity curve of Pads").click_accesskit();
        rig.frames(4);
        assert_eq!(editing(&rig), [false, true]);
        assert_eq!(told(&mut rig)[0], json!("as struck. Last key: struck 100 plays 100"));
        rig.click("settings.midi.0.edit");
        assert_eq!(editing(&rig), [true, false]);
        assert_eq!(told(&mut rig)[0], json!("32 plays 48, 96 plays 88. Last key: struck 32 plays 48"));

        // Edit closes it and opens it again; Straight takes the points away.
        rig.click("settings.midi.0.edit");
        assert!(!rig.has("settings.midi.curve"));
        rig.click("settings.midi.0.edit");
        rig.click("settings.midi.curve.reset");
        assert!(prefs::velocity_of("Keys").points.is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_wheel_bends_held_voices_and_the_pedal_holds_them_unless_a_controller_link_takes_them() {
        use loopcraft_project::{PITCH_BEND, TEMPO_RANGE};
        let dir = sandbox("midi-bend");
        let ctx = egui::Context::default();
        let ports = Ports::default();
        let mut app = LoopcraftApp::new(loopcraft_engine::Session::default()).with_midi_input(Box::new(ports.clone()));
        let play = |app: &mut LoopcraftApp, message| {
            ports.sent.borrow_mut().push(("Keys", message));
            app.midi_input();
        };
        // The pitch of what the renderer plays next, from the rising zero crossings of its left side.
        let hz = |app: &LoopcraftApp| {
            app.session.with_renderer(|r| {
                let mut out = vec![0.0; 44032];
                out.chunks_mut(512).for_each(|block| r.render(block));
                let left: Vec<f32> = out.iter().step_by(2).skip(2205).copied().collect();
                left.windows(2).filter(|w| w[0] < 0.0 && w[1] >= 0.0).count() as f32 * r.sample_rate() / left.len() as f32
            })
        };
        let near = |hz: f32, want: f32| (hz / want - 1.0).abs() < 0.03;
        app.exec("options.set", json!({"midi_inputs": ["Keys"]}));
        sync(&mut app, &ctx);
        // A plain sine an octave either way of the wheel, selected.
        app.exec("channel.add", json!({"kind": "fm"}));
        let ch = app.session.channel;
        app.exec("channel.param", json!({"param": "amount", "value": 0.0}));
        app.exec("channel.settings", json!({"bend_range": 12}));

        play(&mut app, [0x90, 69, 127]);
        assert!(near(hz(&app), 440.0), "{}", hz(&app));
        play(&mut app, [0xE0, 0x7F, 0x7F]);
        assert!(near(hz(&app), 880.0), "all the way up bends the held voice the range: {}", hz(&app));
        play(&mut app, [0xE0, 0, 0x20]);
        assert!(near(hz(&app), 311.13), "half way down, six semitones: {}", hz(&app));

        // The pedal holds the key let go; lifted, it lets it go.
        play(&mut app, [0xB0, 64, 127]);
        play(&mut app, [0x80, 69, 0]);
        assert_eq!((app.held.len(), app.sustained.iter().map(|s| s.0).collect::<Vec<_>>()), (1, vec![69]));
        play(&mut app, [0xB0, 64, 0]);
        assert!(app.held.is_empty() && app.sustained.is_empty());

        // Linked while the wheel is bent and the pedal down, the wheel moves the tempo and the pedal the
        // channel's volume. Taking over, the wheel lets the bend go and the pedal what it held, recorded that long.
        start_take(&mut app);
        play(&mut app, [0x90, 69, 127]);
        play(&mut app, [0xB0, 64, 127]);
        app.transport.tick = 24.0;
        play(&mut app, [0x80, 69, 0]);
        app.exec("controller.link", json!({"target": {"type": "tempo"}, "cc": PITCH_BEND}));
        app.exec("controller.link", json!({"target": {"type": "channel-volume", "channel": ch + 1}, "cc": 64}));
        app.exec("options.midiRemote", json!({"on": true}));
        play(&mut app, [0xE0, 0x7F, 0x7F]);
        assert_eq!((app.session.project.tempo, app.bent), (TEMPO_RANGE.1, None));
        assert!(near(hz(&app), 440.0), "the held voice is back in the middle: {}", hz(&app));
        app.transport.tick = 48.0;
        play(&mut app, [0xB0, 64, 0]);
        assert!(app.session.project.channels[ch].volume == 0.0 && app.pedal.is_empty() && app.held.is_empty() && app.sustained.is_empty());
        let notes: Vec<_> = app.session.project.patterns[0].notes.values().flatten().map(|n| (n.key, n.start, n.len)).collect();
        assert_eq!(notes, [(69, 0, 48)], "held until the pedal came up");
        app.recording = false;
        hz(&app);
        play(&mut app, [0xB0, 64, 127]);
        play(&mut app, [0x90, 60, 127]);
        assert!(near(hz(&app), 261.63), "a new note is not bent: {}", hz(&app));
        play(&mut app, [0x80, 60, 0]);
        assert!(app.session.project.channels[ch].volume == 1.0 && app.pedal.is_empty() && app.held.is_empty(), "the key was let go, not held");

        // In one poll, a knob that a waiting link learns does not take the unlinked pedal and wheel after it.
        app.exec("controller.learn", json!({"target": {"type": "channel-pan", "channel": ch + 1}}));
        ports.sent.borrow_mut().extend([("Keys", [0xB0, 10, 0]), ("Keys", [0xB1, 64, 127]), ("Keys", [0xE1, 0x7F, 0x7F])]);
        app.midi_input();
        assert!(app.session.project.controllers.iter().any(|l| (l.channel, l.cc) == (0, 10)));
        assert_eq!((app.pedal.as_slice(), app.bent), (&[1][..], Some((ch, 1))));

        // The linked pedal and wheel on MIDI channel 1 move their parameters, and leave the unlinked
        // ones on channel 2 holding and bending.
        play(&mut app, [0x90, 62, 127]);
        play(&mut app, [0x80, 62, 0]);
        play(&mut app, [0xB0, 64, 0]);
        play(&mut app, [0xE0, 0, 0x40]);
        assert!(app.session.project.channels[ch].volume == 0.0 && app.session.project.tempo < TEMPO_RANGE.1);
        assert_eq!((app.pedal.as_slice(), app.sustained.iter().map(|s| s.0).collect::<Vec<_>>(), app.bent), (&[1][..], vec![62], Some((ch, 1))));

        // The pedal learns the volume it is linked to, and with multilink on, tweaked, the volume
        // waits for a controller again. In one poll the pedal moves it, a knob relearns it, and the
        // pedal after the knob plays.
        app.exec("controller.learn", json!({"target": {"type": "channel-volume", "channel": ch + 1}}));
        play(&mut app, [0xB0, 64, 127]);
        app.exec("options.multilink", json!({"on": true}));
        app.exec("channel.set", json!({"channel": ch, "volume": 0.5}));
        assert_eq!(app.session.controllers.learning.len(), 1);
        ports.sent.borrow_mut().extend([("Keys", [0xB0, 64, 0]), ("Keys", [0xB0, 11, 127]), ("Keys", [0xB0, 64, 127])]);
        app.midi_input();
        app.exec("options.multilink", json!({"on": false}));
        let linked: Vec<_> = app.session.project.controllers.iter().map(|l| (l.channel, l.cc)).collect();
        assert!(linked.contains(&(0, 11)) && !linked.contains(&(0, 64)), "{linked:?}");
        assert_eq!((app.pedal.as_slice(), app.session.project.channels[ch].volume), (&[1, 0][..], 1.0));
        // One pedal coming up leaves what the other still holds.
        play(&mut app, [0xB1, 64, 0]);
        assert_eq!((app.pedal.as_slice(), app.sustained.iter().map(|s| s.0).collect::<Vec<_>>()), (&[0][..], vec![62]));
        play(&mut app, [0xB0, 64, 0]);
        play(&mut app, [0xE1, 0, 0x40]);
        assert!(app.pedal.is_empty() && app.sustained.is_empty() && app.held.is_empty() && app.bent.is_none());

        // A parameter that waited but has left the project links nothing: the pedal it took still holds.
        let gone = serde_json::from_value(json!({"type": "channel-pan", "channel": 99})).unwrap_or(loopcraft_project::Target::Tempo);
        app.session.controllers.learning.push_back(gone);
        play(&mut app, [0xB2, 64, 127]);
        assert!(app.session.controllers.learning.is_empty() && !app.session.project.controllers.iter().any(|l| l.channel == 2));
        assert_eq!(app.pedal, [2]);
        play(&mut app, [0xB2, 64, 0]);
        // Remote control off, they play again.
        app.exec("options.midiRemote", json!({"on": false}));
        play(&mut app, [0xE0, 0x7F, 0x7F]);
        assert_eq!(app.bent, Some((ch, 0)));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A host that notes which output it was asked for; the one called "gone" cannot be opened.
    struct Host(Rc<RefCell<Vec<String>>>);

    impl AudioSettingsHost for Host {
        fn outputs(&self) -> Vec<String> {
            vec!["Speakers".into()]
        }

        fn inputs(&self) -> Vec<String> {
            Vec::new()
        }

        fn apply(&mut self, prefs: &prefs::Prefs) -> Result<String, String> {
            self.0.borrow_mut().push(prefs.output_device.clone());
            if prefs.output_device == "gone" {
                Err("no such device".into())
            } else {
                Ok("Speakers
48000 Hz, 2 ch"
                    .into())
            }
        }
    }

    #[test]
    fn preferences_reach_the_host_once_per_change_and_a_failed_device_is_a_message() {
        let dir = sandbox("prefs");
        let ctx = egui::Context::default();
        let calls = Rc::new(RefCell::new(Vec::new()));
        let mut app = LoopcraftApp::new(loopcraft_engine::Session::default());

        // Without a host nothing saved is applied, but a change still is.
        sync(&mut app, &ctx);
        // (Not the interface scale: every app of the process follows the preferences, and the
        // other tests click where they measured.)
        app.exec("options.set", json!({"autosave_secs": 60, "theme": "dark"}));
        sync(&mut app, &ctx);
        assert_eq!((app.settings.autosave_secs, &app.settings.opened), (60.0, &None));

        // A host gets the saved settings on the first frame, then only what changes the audio.
        app = LoopcraftApp::new(loopcraft_engine::Session::default()).with_audio_settings(Box::new(Host(calls.clone())));
        assert_eq!(app.session.view.theme, Theme::Dark, "the saved theme is back");
        sync(&mut app, &ctx);
        sync(&mut app, &ctx);
        app.exec("options.set", json!({"metronome": true}));
        sync(&mut app, &ctx);
        assert_eq!(
            (calls.borrow().as_slice(), &app.settings.opened),
            (
                &[String::new()][..],
                &Some(Ok("Speakers
48000 Hz, 2 ch"
                    .into()))
            )
        );

        app.exec("options.set", json!({"output_device": "gone"}));
        sync(&mut app, &ctx);
        assert_eq!(calls.borrow().len(), 2);
        assert!(app.status.contains("No audio: no such device") && matches!(app.settings.opened, Some(Err(_))));

        // The test tone ends by itself: on its own channel, which the rack moved meanwhile, while
        // the song plays on.
        app.exec("channel.add", json!({"kind": "triple-osc", "at": 0}));
        app.exec("transport.play", json!({}));
        app.exec("channel.noteOn", json!({"channel": 0, "key": loopcraft_project::ROOT_KEY}));
        app.settings.tone = Some((1.0, app.session.project.channels[0].id));
        app.exec("channel.moveDown", json!({"channel": 0}));
        app.now = 2.0;
        sync(&mut app, &ctx);
        assert!(app.settings.tone.is_none());
        let heard = app.session.with_renderer(|r| {
            for _ in 0..20 {
                r.render(&mut vec![0.0; 9600]);
            }
            (r.playing, r.voice_count())
        });
        assert_eq!(heard, (true, 0));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn scale_contrast_and_motion_follow_the_system_unless_set_in_settings() {
        /// Answers what the test last put in, once.
        struct System(Rc<RefCell<Option<SystemSight>>>);
        impl SystemSettingsHost for System {
            fn poll(&mut self) -> Option<SystemSight> {
                self.0.borrow_mut().take()
            }
        }
        let dir = sandbox("system");
        let ctx = egui::Context::default();
        let says = Rc::new(RefCell::new(None));
        let tell = |sight: SystemSight| *says.borrow_mut() = Some(sight);
        // (The zoom takes from the next pass on.)
        let applied = |ctx: &egui::Context| {
            ctx.begin_pass(egui::RawInput::default());
            ctx.end_pass().textures_delta.clear();
            (ctx.zoom_factor(), t::high_contrast(), !t::eases())
        };
        let all = |scale| SystemSight { high_contrast: Some(true), text_scale: Some(scale), reduce_motion: Some(true), text_scale_in_window: false };

        // Out of the box each follows the system, from the first frame.
        tell(all(1.5));
        let mut app = LoopcraftApp::new(loopcraft_engine::Session::default()).with_system_settings(Box::new(System(says.clone())));
        follow(&mut app, &ctx, false);
        assert_eq!(applied(&ctx), (1.5, true, true));
        // And when the system changes; what it does not report is as it comes.
        tell(SystemSight { high_contrast: Some(false), text_scale: Some(1.25), reduce_motion: None, text_scale_in_window: false });
        follow(&mut app, &ctx, false);
        assert_eq!(applied(&ctx), (1.25, false, false));
        // A text scale out of range is brought into it; one that is no number is none.
        tell(all(9.0));
        follow(&mut app, &ctx, false);
        assert_eq!(applied(&ctx), (2.5, true, true));
        tell(SystemSight { text_scale: Some(f64::NAN), ..SystemSight::default() });
        follow(&mut app, &ctx, false);
        assert_eq!(applied(&ctx), (1.0, false, false));

        // What is set in Settings wins, whatever the system says later.
        app.exec("options.set", json!({"ui_scale": 1.1, "high_contrast": false, "reduce_motion": false}));
        tell(all(2.0));
        follow(&mut app, &ctx, false);
        assert_eq!(applied(&ctx), (1.1, false, false));
        app.exec("options.set", json!({"high_contrast": true}));
        tell(SystemSight::default());
        follow(&mut app, &ctx, false);
        assert_eq!(applied(&ctx), (1.1, true, false));
        // Handed back, each follows the system again.
        tell(all(2.0));
        app.exec("options.set", json!({"ui_scale": null, "high_contrast": null, "reduce_motion": null}));
        follow(&mut app, &ctx, false);
        assert_eq!(applied(&ctx), (2.0, true, true));

        // Without a host, the saved settings and the system are left alone (tests and snapshots
        // look the same on every machine).
        t::set_sight(false, false);
        let mut bare = LoopcraftApp::new(loopcraft_engine::Session::default());
        let ctx = egui::Context::default();
        follow(&mut bare, &ctx, false);
        assert_eq!(applied(&ctx), (1.0, false, false));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn where_the_window_carries_the_text_size_it_counts_once_and_a_set_scale_holds_through_a_change() {
        /// Answers what the test last put in, once.
        struct System(Rc<RefCell<Option<SystemSight>>>);
        impl SystemSettingsHost for System {
            fn poll(&mut self) -> Option<SystemSight> {
                self.0.borrow_mut().take()
            }
        }
        let dir = sandbox("window-scale");
        let ctx = egui::Context::default();
        let says = Rc::new(RefCell::new(None));
        let tell = |scale| *says.borrow_mut() = Some(SystemSight { text_scale: Some(scale), text_scale_in_window: true, ..SystemSight::default() });
        let mut app = LoopcraftApp::new(loopcraft_engine::Session::default()).with_system_settings(Box::new(System(says.clone())));
        let clock = std::cell::Cell::new(0.0);
        // A frame as the host runs it, at the window's own scale `native`: a pass, run again when
        // it is discarded. The pixels per point of the pass that is shown.
        let shown = |app: &mut LoopcraftApp, native: f32| {
            let mut ppp = 0.0;
            // Frames half a second apart.
            clock.set(clock.get() + 0.5);
            for _ in 0..2 {
                let mut input = egui::RawInput { time: Some(clock.get()), ..egui::RawInput::default() };
                input.viewports.entry(egui::ViewportId::ROOT).or_default().native_pixels_per_point = Some(native);
                ctx.begin_pass(input);
                follow(app, &ctx, false);
                ppp = ctx.pixels_per_point();
                let again = ctx.will_discard();
                ctx.end_pass().textures_delta.clear();
                if !again {
                    break;
                }
            }
            ppp
        };
        let near = |shown: f32, want: f32| assert!((shown - want).abs() < 1e-4, "shown at {shown}, want {want}");

        // Set to 100% in Settings, with text at 100% on a window at 1:1.
        app.exec("options.set", json!({"ui_scale": 1.0}));
        tell(1.0);
        near(shown(&mut app, 1.0), 1.0);
        // Text size doubled to 200%: the window hears first, and its scale (2) looks just like a
        // display at twice the scale. Every frame until the reader hears is at the 100% set.
        for _ in 0..8 {
            near(shown(&mut app, 2.0), 1.0);
        }
        tell(2.0);
        near(shown(&mut app, 2.0), 1.0);
        tell(1.0);
        near(shown(&mut app, 2.0), 1.0);
        near(shown(&mut app, 1.0), 1.0);
        // Large Text to 150%: the window hears first (its scale is now 1.5), the settings reader
        // later. Every frame shown in between is at the 100% that was set.
        near(shown(&mut app, 1.5), 1.0);
        near(shown(&mut app, 1.5), 1.0);
        tell(1.5);
        near(shown(&mut app, 1.5), 1.0);
        // Back to 125%, the reader hearing first this time.
        tell(1.25);
        near(shown(&mut app, 1.5), 1.0);
        near(shown(&mut app, 1.25), 1.0);
        // The display's scale changes (to 2), and the text size does not: the size holds while
        // that could still be a text size on its way, then what was set is 100% of the new scale.
        near(shown(&mut app, 2.5), 1.0);
        clock.set(clock.get() + SETTLE_SECS);
        near(shown(&mut app, 2.5), 2.0);
        near(shown(&mut app, 2.5), 2.0);
        // Set to 200%: twice that, the text size counted once.
        app.exec("options.set", json!({"ui_scale": 2.0}));
        near(shown(&mut app, 2.5), 4.0);

        // Following the system, the text size is what the window carries, and follows it at once.
        app.exec("options.set", json!({"ui_scale": null}));
        near(shown(&mut app, 2.5), 2.5);
        near(shown(&mut app, 3.0), 3.0);
        tell(1.5);
        near(shown(&mut app, 3.0), 3.0);
        // As the system's own scale it goes as far as 250%: beyond, the rest is taken off.
        tell(3.0);
        near(shown(&mut app, 6.0), 5.0);

        // Where the window does not carry the text size, its scale is left as it is and the zoom
        // is the whole of the text size.
        *says.borrow_mut() = Some(SystemSight { text_scale: Some(1.25), ..SystemSight::default() });
        near(shown(&mut app, 2.0), 2.5);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn what_the_system_says_is_applied_before_the_workspace_is_drawn() {
        /// Answers what the test put in, once: ready before the frame, as the browser's media
        /// queries are.
        struct Ready(Rc<RefCell<Option<SystemSight>>>);
        impl SystemSettingsHost for Ready {
            fn poll(&mut self) -> Option<SystemSight> {
                self.0.borrow_mut().take()
            }
        }
        let dir = sandbox("system-first-frame");
        t::set_sight(false, false);
        // The toolbar's lettering with high contrast; without it, it is not white.
        let lettering = egui::Color32::WHITE;
        assert_ne!(t::TEXT(), lettering);
        // The colours of the toolbar's lettering in the frame just drawn. (Lettering in white is
        // high contrast's alone; some displays keep their colour in both.)
        let toolbar = |h: &egui_kittest::Harness<'_, LoopcraftApp>| -> Vec<egui::Color32> {
            h.output()
                .shapes
                .iter()
                .filter_map(|clipped| match &clipped.shape {
                    egui::Shape::Text(text) if text.pos.y < t::TOOLBAR_H => Some(text.galley.job.sections.iter().map(|s| s.format.color).collect::<Vec<_>>()),
                    _ => None,
                })
                .flatten()
                .collect()
        };
        let all = SystemSight { high_contrast: Some(true), text_scale: Some(1.5), reduce_motion: Some(true), text_scale_in_window: false };

        // Known before the app starts (as a browser's preferences are): the first frame drawn
        // already has the scale and the contrast.
        let says = Rc::new(RefCell::new(Some(all)));
        let ready = Ready(says.clone());
        let harness = egui_kittest::Harness::builder().with_size(vec2(1400.0, 900.0));
        let mut h =
            harness.build_eframe(|cc| LoopcraftApp::new(loopcraft_engine::Session::default()).with_system_settings(Box::new(ready)).with_context(&cc.egui_ctx));
        while h.output().shapes.is_empty() {
            h.step();
        }
        let first = toolbar(&h);
        assert!(h.ctx.zoom_factor() == 1.5 && t::high_contrast() && !t::eases() && first.contains(&lettering), "first frame: {first:?}");
        drop(h);
        // The very first pass, as a window host runs it: the window (1400×900 pixels at one pixel
        // a point) is measured at the zoom the app has before it, and the workspace is laid out
        // in exactly that, at the scale: nothing beyond the window's right edge.
        t::set_sight(false, false);
        let ctx = egui::Context::default();
        let says = Rc::new(RefCell::new(Some(all)));
        let mut app = LoopcraftApp::new(loopcraft_engine::Session::default()).with_system_settings(Box::new(Ready(says))).with_context(&ctx);
        assert_eq!(ctx.zoom_factor(), 1.5, "set before the window is first measured");
        let window = egui::Rect::from_min_size(egui::Pos2::ZERO, vec2(1400.0, 900.0) / ctx.zoom_factor());
        ctx.begin_pass(egui::RawInput { screen_rect: Some(window), ..Default::default() });
        let content = ctx.content_rect();
        let mut ui = egui::Ui::new(ctx.clone(), egui::Id::unique("first pass"), egui::UiBuilder::new().max_rect(content));
        app.frame(&mut ui);
        let mut output = ctx.end_pass();
        output.textures_delta.clear();
        assert!((content.width() - 1400.0 / 1.5).abs() < 0.5 && (content.height() - 600.0).abs() < 0.5, "the first pass was laid out in {content:?}");
        let widest = output.shapes.iter().map(|shape| shape.clip_rect.max.x).fold(0.0, f32::max);
        assert!(widest > 0.0 && widest <= window.max.x + 0.5, "drawn to x = {widest}, the window ends at {}", window.max.x);
        assert!(t::high_contrast());

        // Arriving during the first pass, after the window was measured for it (the system's
        // settings are read on a thread of their own): that pass draws nothing, and the next,
        // measured at the new scale, is the first to draw the workspace, laid out in it.
        t::set_sight(false, false);
        let ctx = egui::Context::default();
        let says = Rc::new(RefCell::new(None));
        let mut app = LoopcraftApp::new(loopcraft_engine::Session::default()).with_system_settings(Box::new(Ready(says.clone()))).with_context(&ctx);
        let pass = |app: &mut LoopcraftApp, arriving: Option<SystemSight>| {
            let window = egui::Rect::from_min_size(egui::Pos2::ZERO, vec2(1400.0, 900.0) / ctx.zoom_factor());
            ctx.begin_pass(egui::RawInput { screen_rect: Some(window), ..Default::default() });
            *says.borrow_mut() = arriving;
            let (content, ppp) = (ctx.content_rect(), ctx.pixels_per_point());
            let mut ui = egui::Ui::new(ctx.clone(), egui::Id::unique("pass"), egui::UiBuilder::new().max_rect(content));
            app.frame(&mut ui);
            let mut output = ctx.end_pass();
            output.textures_delta.clear();
            let widest = output.shapes.iter().map(|shape| shape.clip_rect.max.x).fold(0.0, f32::max);
            (content, ppp, widest, window)
        };
        let (_, ppp, widest, _) = pass(&mut app, Some(all));
        assert!(ppp == 1.0 && widest == 0.0, "the first pass, laid out at 100%, drew to x = {widest}");
        let (content, ppp, widest, window) = pass(&mut app, None);
        assert!(ppp == 1.5 && (content.width() - 1400.0 / 1.5).abs() < 0.5 && (content.height() - 600.0).abs() < 0.5, "{content:?} at {ppp}");
        assert!(widest > 0.0 && widest <= window.max.x + 0.5 && t::high_contrast(), "drawn to x = {widest}, the window ends at {}", window.max.x);

        // Arriving later: the frame that begins with it draws with it.
        t::set_sight(false, false);
        let says = Rc::new(RefCell::new(None));
        let ready = Ready(says.clone());
        let harness = egui_kittest::Harness::builder().with_size(vec2(1400.0, 900.0));
        let mut h = harness.build_eframe(|_| LoopcraftApp::new(loopcraft_engine::Session::default()).with_system_settings(Box::new(ready)));
        for _ in 0..3 {
            h.step();
        }
        assert!(!t::high_contrast());
        *says.borrow_mut() = Some(SystemSight { text_scale: None, ..all });
        h.step();
        assert!(t::high_contrast() && !t::eases());
        let toolbar_text = toolbar(&h);
        assert!(toolbar_text.contains(&lettering), "toolbar lettering: {toolbar_text:?}");
        t::set_sight(false, false);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_workspace_waits_for_the_systems_first_answer_for_a_moment_at_most() {
        /// Reads on a thread of its own, as the desktop's does: waiting until its first answer.
        struct Late(Rc<RefCell<Option<SystemSight>>>, bool);
        impl SystemSettingsHost for Late {
            fn poll(&mut self) -> Option<SystemSight> {
                let answer = self.0.borrow_mut().take();
                self.1 |= answer.is_some();
                answer
            }
            fn waiting(&self) -> bool {
                !self.1
            }
        }
        let dir = sandbox("system-late");
        // A frame at input time `time` on a window whose own scale is `native`: its pixels per
        // point, and whether the workspace was drawn.
        let pass = |app: &mut LoopcraftApp, ctx: &egui::Context, time: f64, native: f32| {
            let mut input = egui::RawInput { time: Some(time), ..egui::RawInput::default() };
            input.viewports.entry(egui::ViewportId::ROOT).or_default().native_pixels_per_point = Some(native);
            ctx.begin_pass(input);
            let mut ui = egui::Ui::new(ctx.clone(), egui::Id::unique("pass"), egui::UiBuilder::new().max_rect(ctx.content_rect()));
            app.frame(&mut ui);
            let ppp = ctx.pixels_per_point();
            let mut output = ctx.end_pass();
            output.textures_delta.clear();
            (ppp, !output.shapes.is_empty())
        };

        // The answer comes after the first frames would have been drawn: none of them is, and the
        // first drawn has the scale and the contrast.
        t::set_sight(false, false);
        let ctx = egui::Context::default();
        let says = Rc::new(RefCell::new(None));
        let mut app = LoopcraftApp::new(loopcraft_engine::Session::default()).with_system_settings(Box::new(Late(says.clone(), false))).with_context(&ctx);
        for time in [0.0, 0.1, 0.2] {
            assert!(!pass(&mut app, &ctx, time, 1.0).1, "drawn at {time} s, before the answer");
        }
        *says.borrow_mut() = Some(SystemSight { high_contrast: Some(true), text_scale: Some(1.5), reduce_motion: Some(true), text_scale_in_window: false });
        let drawn = [0.3, 0.4].map(|time| pass(&mut app, &ctx, time, 1.0)).into_iter().find(|(_, drawn)| *drawn);
        assert_eq!(drawn, Some((1.5, true)));
        assert!(t::high_contrast() && !t::eases());

        // On an X11 desktop whose window scale carries a text size of 200%, set to 100% here: the
        // first frame drawn is at 100%, not twice that.
        app.exec("options.set", json!({"ui_scale": 1.0, "high_contrast": null, "reduce_motion": null}));
        t::set_sight(false, false);
        let ctx = egui::Context::default();
        let says = Rc::new(RefCell::new(None));
        let mut app = LoopcraftApp::new(loopcraft_engine::Session::default()).with_system_settings(Box::new(Late(says.clone(), false))).with_context(&ctx);
        assert!(!pass(&mut app, &ctx, 0.0, 2.0).1);
        *says.borrow_mut() = Some(SystemSight { text_scale: Some(2.0), text_scale_in_window: true, ..SystemSight::default() });
        let drawn = [0.1, 0.2].map(|time| pass(&mut app, &ctx, time, 2.0)).into_iter().find(|(_, drawn)| *drawn);
        assert_eq!(drawn, Some((1.0, true)));

        // A reader that never answers holds the workspace back for a moment, not for good.
        let ctx = egui::Context::default();
        let mut app =
            LoopcraftApp::new(loopcraft_engine::Session::default()).with_system_settings(Box::new(Late(Rc::new(RefCell::new(None)), false))).with_context(&ctx);
        assert!(!pass(&mut app, &ctx, 5.0, 1.0).1);
        assert!(!pass(&mut app, &ctx, 5.0 + FIRST_ANSWER_SECS / 2.0, 1.0).1);
        assert!(pass(&mut app, &ctx, 5.0 + FIRST_ANSWER_SECS, 1.0).1);
        assert!(pass(&mut app, &ctx, 6.0 + FIRST_ANSWER_SECS, 1.0).1);
        app.exec("options.set", json!({"ui_scale": null}));
        t::set_sight(false, false);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_settle_wait_starts_again_for_each_new_candidate_base() {
        let mut scale = WindowScale::default();
        // Text at 100% on a window at 1:1.
        assert_eq!(text_in_window(Some(1.0), 1.0, 0.0, &mut scale), 1.0);
        // The window's scale looks like a base of 2 for most of the wait, then like 3: the wait
        // for 3 starts when it shows, so neither is taken before its own wait is over.
        assert_eq!(text_in_window(Some(2.0), 1.0, 1.0, &mut scale), 2.0);
        assert_eq!(text_in_window(Some(2.0), 1.0, 1.0 + SETTLE_SECS * 0.9, &mut scale), 2.0);
        assert_eq!(text_in_window(Some(3.0), 1.0, 1.0 + SETTLE_SECS, &mut scale), 3.0);
        assert_eq!(text_in_window(Some(3.0), 1.0, 1.0 + SETTLE_SECS * 1.5, &mut scale), 3.0);
        assert_eq!(scale.base, Some(1.0));
        // Its own wait over, the base is 3, and the window carries the text size read.
        assert_eq!(text_in_window(Some(3.0), 1.0, 1.0 + SETTLE_SECS * 2.0, &mut scale), 1.0);
        assert_eq!(scale, WindowScale { base: Some(3.0), candidate: None });
    }

    #[test]
    fn a_frame_is_drawn_from_one_answer_of_the_system_and_the_zoom_keys_are_left_alone() {
        /// Answers from a queue, one entry a call, and counts the calls.
        struct Queue(Rc<RefCell<(Vec<Option<SystemSight>>, usize)>>);
        impl SystemSettingsHost for Queue {
            fn poll(&mut self) -> Option<SystemSight> {
                let mut queue = self.0.borrow_mut();
                queue.1 += 1;
                if queue.0.is_empty() { None } else { queue.0.remove(0) }
            }
        }
        let dir = sandbox("system-one-answer");
        t::set_sight(false, false);
        let ctx = egui::Context::default();
        let queue = Rc::new(RefCell::new((Vec::new(), 0)));
        let mut app = LoopcraftApp::new(loopcraft_engine::Session::default()).with_system_settings(Box::new(Queue(queue.clone()))).with_context(&ctx);
        // The Settings window is open: it is drawn after the workspace, from the same answer.
        app.session.view.settings = Some(Tab::General);
        let pass = |app: &mut LoopcraftApp, events: Vec<egui::Event>| {
            ctx.begin_pass(egui::RawInput { events, ..Default::default() });
            let mut ui = egui::Ui::new(ctx.clone(), egui::Id::unique("pass"), egui::UiBuilder::new().max_rect(ctx.content_rect()));
            app.frame(&mut ui);
            ctx.end_pass().textures_delta.clear();
        };
        pass(&mut app, Vec::new());
        // Nothing as the frame begins; high contrast if asked again later in it.
        let contrast = SystemSight { high_contrast: Some(true), ..SystemSight::default() };
        *queue.borrow_mut() = (vec![None, Some(contrast)], 0);
        pass(&mut app, Vec::new());
        assert_eq!(queue.borrow().1, 1, "asked once a frame");
        assert!(!t::high_contrast(), "nothing changed as the frame began");
        *queue.borrow_mut() = (vec![Some(contrast)], 0);
        pass(&mut app, Vec::new());
        assert!(t::high_contrast());

        // Ctrl and plus, or Ctrl and 0, do not change the scale behind the setting's back.
        let zoom = ctx.zoom_factor();
        let ctrl = egui::Modifiers::CTRL | egui::Modifiers::COMMAND;
        for key in [egui::Key::Plus, egui::Key::Equals, egui::Key::Num0, egui::Key::Minus] {
            let stroke = |pressed| egui::Event::Key { key, physical_key: None, pressed, repeat: false, modifiers: ctrl };
            pass(&mut app, vec![egui::Event::ModifiersChanged(ctrl), stroke(true), stroke(false)]);
            pass(&mut app, Vec::new());
        }
        assert_eq!(ctx.zoom_factor(), zoom);
        t::set_sight(false, false);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn background_audio_open_reports_outcome_without_blocking_sync() {
        struct AsyncHost {
            pending: Rc<RefCell<Option<Result<String, String>>>>,
            starts: Rc<RefCell<usize>>,
        }

        impl AudioSettingsHost for AsyncHost {
            fn outputs(&self) -> Vec<String> {
                vec!["Speakers".into()]
            }

            fn inputs(&self) -> Vec<String> {
                Vec::new()
            }

            fn apply(&mut self, _: &prefs::Prefs) -> Result<String, String> {
                Err("sync must use non-blocking start_apply".into())
            }

            fn start_apply(&mut self, _: &prefs::Prefs) -> Option<Result<String, String>> {
                *self.starts.borrow_mut() += 1;
                None
            }

            fn poll(&mut self) -> Option<Result<String, String>> {
                self.pending.borrow_mut().take()
            }
        }

        let dir = sandbox("async_audio");
        let ctx = egui::Context::default();
        let pending = Rc::new(RefCell::new(None));
        let starts = Rc::new(RefCell::new(0));
        let mut app = LoopcraftApp::new(loopcraft_engine::Session::default())
            .with_context(&ctx)
            .with_audio_settings(Box::new(AsyncHost { pending: pending.clone(), starts: starts.clone() }));

        // First sync starts opening without blocking and leaves `opening` set.
        sync(&mut app, &ctx);
        assert_eq!((*starts.borrow(), app.settings.opening, &app.settings.opened), (1, true, &None));

        // While opening in the background, the Audio tab shows the pending state without blocking.
        app.session.view.settings = Some(Tab::Audio);
        ctx.begin_pass(egui::RawInput::default());
        show(&mut app, &ctx, Rect::from_min_size(pos2(0.0, 0.0), vec2(1280.0, 720.0)), egui::Frame::NONE);
        ctx.end_pass().textures_delta.clear();

        // Subsequent syncs while still pending do not restart or overwrite state.
        sync(&mut app, &ctx);
        assert_eq!((*starts.borrow(), app.settings.opening, &app.settings.opened), (1, true, &None));

        // Once the background open finishes, poll delivers the outcome even without a prefs change.
        *pending.borrow_mut() = Some(Ok("Speakers\n48000 Hz, 2 ch".into()));
        sync(&mut app, &ctx);
        assert!(!app.settings.opening);
        assert_eq!(app.settings.opened, Some(Ok("Speakers\n48000 Hz, 2 ch".into())));

        // A failed background open sets the status message too.
        app.exec("options.set", json!({"output_device": "gone"}));
        sync(&mut app, &ctx);
        assert_eq!((*starts.borrow(), app.settings.opening, &app.settings.opened), (2, true, &None));
        *pending.borrow_mut() = Some(Err("audio server busy".into()));
        sync(&mut app, &ctx);
        assert!(!app.settings.opening);
        assert!(app.status.contains("No audio: audio server busy"));
        assert_eq!(app.settings.opened, Some(Err("audio server busy".into())));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A host that keeps the output playing by itself, as the desktop one does: what it delivers
    /// after the first open comes unasked.
    struct Keeper(Rc<RefCell<Vec<Result<String, String>>>>);

    impl AudioSettingsHost for Keeper {
        fn outputs(&self) -> Vec<String> {
            Vec::new()
        }

        fn inputs(&self) -> Vec<String> {
            Vec::new()
        }

        fn apply(&mut self, _: &prefs::Prefs) -> Result<String, String> {
            Err("the interface must not wait for a device".into())
        }

        fn start_apply(&mut self, _: &prefs::Prefs) -> Option<Result<String, String>> {
            None
        }

        fn poll(&mut self) -> Option<Result<String, String>> {
            let mut queue = self.0.borrow_mut();
            (!queue.is_empty()).then(|| queue.remove(0))
        }
    }

    #[test]
    fn what_the_host_says_by_itself_reaches_the_status_line_once() {
        let dir = sandbox("reopen");
        let ctx = egui::Context::default();
        let queue = Rc::new(RefCell::new(Vec::new()));
        let mut app = LoopcraftApp::new(loopcraft_engine::Session::default()).with_audio_settings(Box::new(Keeper(queue.clone())));
        let deliver = |app: &mut LoopcraftApp, outcomes: &[Result<&str, &str>]| {
            queue.borrow_mut().extend(outcomes.iter().map(|o| o.map(str::to_string).map_err(str::to_string)));
            sync(app, &ctx);
        };
        let down = Err("Host is down");

        // Nothing to open at start (the sound server is not up): said.
        sync(&mut app, &ctx);
        deliver(&mut app, &[down]);
        assert_eq!(app.status, "No audio: Host is down");
        // The host tries again by itself and fails as before: the status line is left alone.
        app.status = "Saved".into();
        deliver(&mut app, &[down, down]);
        assert_eq!(app.status, "Saved");
        // Another reason is said.
        deliver(&mut app, &[Err("busy")]);
        assert_eq!(app.status, "No audio: busy");
        // It opens: the output is back, and that is said once.
        deliver(&mut app, &[Ok("Speakers\n48000 Hz, 2 ch")]);
        assert_eq!(app.status, "Audio output back: Speakers");
        assert_eq!(app.settings.opened, Some(Ok("Speakers\n48000 Hz, 2 ch".into())));
        app.status = "Saved".into();
        sync(&mut app, &ctx);
        assert_eq!(app.status, "Saved");

        // It stops while playing and comes back on its own, between two frames: both are seen.
        deliver(&mut app, &[Err("the output stopped; opening it again"), Ok("Speakers")]);
        assert_eq!(app.status, "Audio output back: Speakers");

        // A change of settings that fails as the host failed before is said all the same.
        deliver(&mut app, &[down]);
        app.status = "Saved".into();
        app.exec("options.set", json!({"buffer_size": 512}));
        sync(&mut app, &ctx);
        deliver(&mut app, &[down]);
        assert_eq!(app.status, "No audio: Host is down");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_combination_bound_to_nothing_runs_nothing_though_it_holds_a_shortcut() {
        let dir = sandbox("unbound-keys");
        let ctx = egui::Context::default();
        let mut app = LoopcraftApp::new(loopcraft_engine::Session::default());
        let ctrl = Modifiers::CTRL | Modifiers::COMMAND;
        app.exec("transport.tempo", json!({"bpm": 150}));
        // Redo moved to Ctrl+Y: Ctrl+Shift+Z is no one's now, and is not Undo's Ctrl+Z either.
        app.exec("options.shortcut", json!({"command": "edit.redo", "shortcut": "Ctrl+Y"}));
        press(&mut app, &ctx, Key::Z, ctrl | Modifiers::SHIFT);
        release(&ctx, Key::Z);
        // Nor is Ctrl+Alt+Z, which nothing ever had.
        press(&mut app, &ctx, Key::Z, ctrl | Modifiers::ALT);
        release(&ctx, Key::Z);
        assert_eq!(app.session.project.tempo, 150.0, "an undo the user never asked for");
        // Shift+F5 is not the playlist's F5.
        app.exec("view.playlist", json!({"open": false}));
        let closed = serde_json::to_value(&app.session.view).ok();
        press(&mut app, &ctx, Key::F5, Modifiers::SHIFT);
        assert_eq!(serde_json::to_value(&app.session.view).ok(), closed);
        // The keys themselves still run their commands, with Ctrl and without.
        press(&mut app, &ctx, Key::Z, ctrl);
        assert_ne!(app.session.project.tempo, 150.0);
        press(&mut app, &ctx, Key::F5, Modifiers::NONE);
        assert_ne!(serde_json::to_value(&app.session.view).ok(), closed);
        // Shift counts with Minus too: Undo on Ctrl+Shift+Minus leaves Ctrl+Minus unbound.
        app.exec("transport.tempo", json!({"bpm": 150}));
        app.exec("options.shortcut", json!({"command": "edit.undo", "shortcut": "Ctrl+Shift+Minus"}));
        press(&mut app, &ctx, Key::Minus, ctrl);
        release(&ctx, Key::Minus);
        assert_eq!(app.session.project.tempo, 150.0, "Ctrl+Minus is bound to nothing");
        press(&mut app, &ctx, Key::Minus, ctrl | Modifiers::SHIFT);
        assert_ne!(app.session.project.tempo, 150.0);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
