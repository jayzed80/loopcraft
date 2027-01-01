//! The settings window (Options ▸ Audio / MIDI / General / Theme settings and Keyboard shortcuts)
//! and the part of the app that follows the preferences: the autosave interval and, through the
//! hosts, the audio devices and MIDI input and output ports.
//!
//! The window owns no settings. Every control sends `options.set`, so a person, an agent and the
//! saved file all go through the same validation; what the engine then holds is applied here once
//! per change (see [`follow`]), whether it came from this window or from a command. Scale,
//! contrast and motion are read from the preferences by the root env each frame, not here: each
//! one not set (`null`) follows the system's own setting, as the framework reads it.

use std::cell::Cell;
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::sync::Arc;

use craft::audio::ui::meter::{LevelMeter, MeterZones};
use craft::behavior::{Axis, ColumnWidth, DragModifier, DragModifiers, EditEvent, MotionMode};
use craft::keymap::{CommandRef, Trigger};
use craft::menu::shortcuts::{BindingEdit, DialogState, Options, ShortcutsPage};
use craft::theme::Contrast;
use craft::theme::variant::Tone;
use craft::theme_store::ui::{ThemeChip, ThemeChipLook};
use craft::ui::buttons::{Button, ToggleButton};
use craft::ui::choice::{RadioGroup, Segmented, SegmentedLook, Switch, SwitchLook};
use craft::ui::contract::{Bind, Entry, Gap, LabelScheme, LeastHeight, LeastWidth, Pad, Politeness, Props as _, Scroll, Show as _, ShowContainer as _, Sizing};
use craft::ui::display::{Shade, Text};
use craft::ui::form::{Field, FieldGroup};
use craft::ui::layout::{CellAlign, empty_cell};
use craft::ui::layout_components::{Grid, Row, Stack};
use craft::ui::pickers::Select;
use craft::ui::runtime::env::{Env, Label, RootEnv, system_text_scale};
use craft::ui::style::{StyleCx, SurfaceKind};
use craft::ui::text::{NumberFace, NumberField, SelectableText};
use egui::{Pos2, Ui};
use loopcraft_audio::ClickSound;
use loopcraft_engine::prefs::{self, Tab};
use loopcraft_engine::{COMMANDS, Theme};
use loopcraft_midi::sync::SyncMessage;
use loopcraft_project::PITCH_BEND;
use serde_json::{Value, json};

use crate::midi::{MidiEvent, MidiInputHost, MidiOutputHost};
use crate::theme as t;
use crate::{AudioSettingsHost, LoopcraftApp, control, scripts};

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
    /// Audio output, audio input, MIDI input and MIDI output names, listed when a device tab opens and on Rescan.
    devices: Option<[Vec<String>; 4]>,
    /// Seconds between recovery copies.
    pub autosave_secs: f64,
    /// The test tone that is sounding: when to end it, and its channel.
    tone: Option<(f64, u32)>,
    /// The MIDI input port whose custom velocity curve is open to shape on the MIDI tab.
    velocity_port: Option<String>,
    /// The point of that curve held by the pointer: its index, where it was and where the press
    /// was. It moves as the pointer does and is written when let go.
    curve_drag: Option<(usize, [u8; 2], Pos2)>,
    /// The selected point of that curve, by its struck velocity (the first when none is).
    curve_point: Option<u8>,
    /// How hard a key was last struck on each MIDI input port: its curve shows where it lands.
    pub(crate) struck: BTreeMap<std::sync::Arc<str>, u8>,
    /// The Keyboard tab's search, scroll and the cell that is recording.
    shortcuts: DialogState,
    /// The number being scrubbed (keyed by its control) and the value it shows until the scrub
    /// lands; the setting is written once, when it does.
    number_preview: Option<(String, f64)>,
}

impl State {
    /// Leave a chord for the shortcut recorder while it is waiting for a key.
    pub(crate) fn recording_shortcut(&self) -> bool {
        self.shortcuts.is_recording()
    }

    pub(crate) fn master_levels(&self) -> Option<[f32; 2]> {
        self.host.as_ref()?.master_levels().filter(|levels| levels.iter().all(|v| v.is_finite() && *v >= 0.0))
    }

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
            devices: None,
            autosave_secs: f64::from(prefs::Prefs::default().autosave_secs),
            tone: None,
            velocity_port: None,
            curve_drag: None,
            curve_point: None,
            struck: BTreeMap::new(),
            shortcuts: DialogState::default(),
            number_preview: None,
        }
    }

    /// For hosts with a real user: the saved preferences apply from the first frame, audio included.
    pub fn attach(&mut self, host: Box<dyn AudioSettingsHost>) {
        self.host = Some(host);
        self.seen = None;
    }

    /// The MIDI input ports the saved preferences switch on open from the first frame.
    pub fn attach_midi(&mut self, host: Box<dyn MidiInputHost>) {
        self.midi = Some(host);
        self.seen = None;
    }

    /// The MIDI output port the saved preferences name opens from the first frame.
    pub fn attach_midi_output(&mut self, host: Box<dyn MidiOutputHost>) {
        self.midi_out = Some(host);
        self.midi_out_applied = None;
        self.seen = None;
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
            self.heard_count = self.heard_count.saturating_add(1);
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

    /// Whether the MIDI output still holds messages for their time.
    pub fn midi_waiting(&self) -> bool {
        self.midi_out.as_ref().is_some_and(|host| host.waiting())
    }

    /// Whether the MIDI output port the preferences pick is the one in place ([`apply_midi_output`]),
    /// or there is no output host.
    pub fn midi_output_in_place(&self) -> bool {
        self.midi_out.is_none() || self.midi_out_applied.as_deref().is_some_and(prefs::midi_output_port_is)
    }

    /// Sends messages to another MIDI output port, leaving the open one as it is.
    pub fn midi_send_to(&mut self, port: &str, messages: &[Vec<u8>]) -> Result<(), String> {
        self.midi_out.as_mut().map_or(Ok(()), |host| host.send_to(port, messages))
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

/// Opens the requested port once per selection or rescan and remembers whether it was available.
pub(crate) fn apply_midi_output(app: &mut LoopcraftApp, port: &str) {
    if app.settings.midi_out_applied.as_deref() == Some(port) {
        return;
    }
    // No audio callback starts the sync or sends its clock until the new port is in place and listed.
    app.release_midi_notes();
    if let Some(midi) = app.settings.midi_out.as_mut() {
        app.session.controllers.available_output = match midi.open(port) {
            Ok(()) => midi.ports().into_iter().find(|name| !port.is_empty() && name == port),
            Err(e) => {
                app.status = format!("MIDI output: {e}");
                None
            }
        };
        app.settings.midi_out_applied = Some(port.to_owned());
    }
    app.session.with_renderer(|r| r.pause_midi_sync(false));
}

/// Tone expiry, then once per prefs revision the autosave interval, the MIDI in and out opening
/// and the audio apply.
pub(crate) fn follow(app: &mut LoopcraftApp) {
    if let Some((_, id)) = app.settings.tone.filter(|(until, _)| app.now >= *until) {
        app.settings.tone = None;
        // Its channel may have moved in the rack since (one that is gone took its note with it).
        if let Some(channel) = app.session.project.channels.iter().position(|ch| ch.id == id) {
            app.exec("channel.noteOff", json!({"channel": channel, "key": loopcraft_project::ROOT_KEY}));
        }
    }
    while let Some(opened) = app.settings.host.as_mut().and_then(|host| host.poll()) {
        delivered(app, opened);
    }
    if app.session.view.settings.is_none() {
        // Listed again the next time the window opens: devices come and go.
        app.settings.devices = None;
    }
    let ports_changed = hotplug(app);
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
    apply_midi_output(app, &prefs.midi_output_port);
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
            app.settings.outputs = app.settings.outputs.wrapping_add(1);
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
fn hotplug(app: &mut LoopcraftApp) -> bool {
    let Some(midi) = app.settings.midi.as_ref() else { return false };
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
fn connected(app: &mut LoopcraftApp, ui: &mut Ui) {
    use craft::ui::dialog::Dialog;
    use craft::ui::display::Elide;
    use craft::ui::fonts::FontRef;
    use craft::ui::notices::Notice;
    use craft::ui::primitives::DocRun;
    use craft::ui::runtime::focus::Initial;
    use craft::ui::style::DataColor;

    if app.settings.midi.is_some() {
        ui.ctx().request_repaint_after(std::time::Duration::from_secs_f64(PORT_SCAN_SECS));
    }
    let Some(name) = app.settings.midi_pending.front().cloned() else { return };
    let full = app.settings.midi_applied.as_ref().is_some_and(|ports| ports.len() >= prefs::MAX_PORTS);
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
    let room = app.desk.home().unwrap_or_else(|| ui.max_rect());
    let (enable, dismiss) = (Cell::new(false), Cell::new(false));
    let mut open = true;
    Dialog::new("MIDI input")
        .modeless()
        .initial_focus(Initial::Keep)
        .opened(Bind::bound(&mut open))
        .closable(false)
        .automation_key("settings.midi.notice")
        .overlay(|layer| layer.most_width(LeastWidth::Line))
        .first_place(room.right_top(), egui::Align2::RIGHT_TOP)
        .footer(|ui, _| {
            Row::new().gap(Gap::Item).show(ui, |ui, _| {
                let listen = Button::new(action)
                    .automation_key("settings.midi.connected.enable")
                    .tooltip("Listen to this MIDI input port, as well as the ones switched on already")
                    .show(ui);
                enable.set(enable.get() || listen.clicked());
                let leave = Button::new("Dismiss").automation_key("settings.midi.connected.dismiss").tooltip("Leave this port off").show(ui);
                dismiss.set(dismiss.get() || leave.clicked());
            });
        })
        .show(ui, |ui, _| {
            Notice::new(Tone::Neutral, title.clone()).announce(Politeness::Polite).automation_key("settings.midi.connected").show(ui);
            if !full && error.is_some() {
                // Keep the host's full diagnostic in the text layout and tooltip. A document
                // run lets the typesetter elide the line to the available width above the actions.
                let env = Env::of(ui);
                let ink = StyleCx::of_env(ui.ctx(), &env).color(env.tokens.color.text.normal);
                let diagnostic = DocRun::new(message.as_str(), FontRef::proportional(), env.tokens.typography.body.size, DataColor::new(ink.egui()));
                Text::spans(&[diagnostic]).sizing(Sizing::FillWidth).elide(Elide::End).tooltip(message.clone()).show(ui);
            } else {
                Text::new(message.clone()).sizing(Sizing::FillWidth).show(ui);
            }
        });
    if dismiss.get() || !open {
        app.settings.midi_error = None;
        app.settings.midi_pending.pop_front();
    } else if enable.get() {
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
}

/// The footer's grid: Reset to defaults at the start, Close at the end.
static FOOT: [ColumnWidth; 3] = [ColumnWidth::Content, ColumnWidth::fill(1.0), ColumnWidth::Content];

/// The Settings tool window while the view has it open: the tabbed page over a footer pinned to
/// the window's foot (Reset to defaults at the start, Close at the end), so a long page (the
/// Keyboard tab's every command) scrolls inside and never pushes the footer out of reach.
/// It opens first in the workspace's `middle` (production's first place).
pub(crate) fn show(app: &mut LoopcraftApp, ui: &mut Ui, middle: egui::Pos2) {
    connected(app, ui);
    if app.session.view.settings.is_none() {
        return;
    }
    let mut open = true;
    let (reset, close) = (Cell::new(false), Cell::new(false));
    // Keep the tabs and footer in place when the page changes or the shortcut list is filtered.
    // Reserve space for the audio input controls. Craft limits the window to the room available
    // and lets a longer page scroll inside it.
    let mut size = egui::vec2(20.0, 22.0);
    // Hosts with recording have one more row for the saved take format.
    if app.recorder.is_some() {
        size.y += 1.0 + Gap::Row.points(ui) / Env::of(ui).tokens.size.control.md;
    }
    let window = crate::widgets::tool_window("settings", "Settings", &mut open).first_place(middle, egui::Align2::CENTER_CENTER);
    let window = crate::widgets::opening(window, ui, size).footer(|ui, _| {
        Grid::new(&FOOT).fill_width().cells(CellAlign::Center).show(ui, |ui, _| {
            reset.set(
                reset.get()
                    | (Button::new("Reset to defaults").tooltip("Puts every setting back as it came").automation_key("settings.reset").show(ui).clicks > 0),
            );
            empty_cell(ui);
            close.set(
                close.get()
                    | (Button::new("Close")
                        .least_width(LeastWidth::DialogButton)
                        .tooltip("Close the settings")
                        .automation_key("settings.close")
                        .show(ui)
                        .clicks
                        > 0),
            );
        });
    });
    let shown = window.show(ui, |ui, _| crate::widgets::fine().fill().show(ui, |ui, _| body(app, ui)));
    open &= !app.escaped(ui.ctx(), shown.output.response.id);
    if reset.get() {
        app.exec("options.reset", json!({}));
    }
    if !open || close.get() {
        app.session.view.settings = None;
    }
}

/// The Settings tool-window body: the tabbed preferences page.
///
/// Controls act on what their output reports. A body can run twice in a pass (a measuring run,
/// then the real one), and only the real run senses input, so an action is taken once.
fn body(app: &mut LoopcraftApp, ui: &mut Ui) {
    let Some(tab) = app.session.view.settings else { return };
    // The tabs are a row of equal buttons across the window, the shown one lit, as production's
    // were; each is `settings.tab.<id>`.
    let tabs: Vec<Entry<Tab>> = Tab::ALL.into_iter().map(|tab| Entry::new(tab, caption(tab)).key(tab.id()).description(tab_hint(tab))).collect();
    let pressed = Segmented::new("Settings pages", Bind::given(tab), &tabs)
        .look(SegmentedLook::Buttons)
        .sizing(Sizing::FillWidth)
        .automation_key("settings.tab")
        .show(ui)
        .value()
        .copied();
    let page = crate::widgets::form_surface(ui);
    Stack::new().fill().surface(page).pad(Pad::Regular).label(caption(tab)).show(ui, |ui, _| {
        let current = json!(app.session.prefs());
        // A form page's labels stand in one column at the start, with no colon, and each control fills the rest.
        let form = |ui: &mut Ui, page: &mut dyn FnMut(&mut Ui)| {
            FieldGroup::new(caption(tab)).labels(LabelScheme::Inspector).show(ui, |ui, _| page(ui));
        };
        match tab {
            Tab::Audio => form(ui, &mut |ui| audio_page(app, ui, &current)),
            Tab::Midi => midi_page(app, ui, &current),
            Tab::General => form(ui, &mut |ui| general_page(app, ui, &current)),
            Tab::Keyboard => keyboard_page(app, ui),
            Tab::Theme => theme_page(app, ui),
        }
    });
    // The tab shown is the session's, so a press goes through the command.
    if let Some(other) = pressed.filter(|other| *other != tab) {
        app.exec(&format!("options.{}", other.id()), json!({}));
    }
}

/// The caption of a tab, in [`Tab::ALL`] order.
fn caption(tab: Tab) -> &'static str {
    match tab {
        Tab::Audio => "Audio",
        Tab::Midi => "MIDI",
        Tab::General => "General",
        Tab::Keyboard => "Keyboard",
        Tab::Theme => "Theme",
    }
}

/// What a tab's hint says.
fn tab_hint(tab: Tab) -> &'static str {
    match tab {
        Tab::Audio => "Audio settings",
        Tab::Midi => "MIDI settings",
        Tab::General => "General settings",
        Tab::Keyboard => "Keyboard settings",
        Tab::Theme => "Theme settings",
    }
}

/// The entries of a drop-down, keyed `0..n` so that the rows are `<id>.<n>`.
fn entries(options: &[(String, Value)]) -> Vec<Entry<Value>> {
    options.iter().enumerate().map(|(n, (name, value))| Entry::new(value.clone(), name.clone()).key(n.to_string())).collect()
}

/// A drop-down that shows which of `options` is `value`; the one picked from it. A device that is
/// saved but not plugged in keeps its name on show.
fn select(ui: &mut Ui, id: &str, caption: &'static str, value: &Value, options: &[(String, Value)], hint: &'static str) -> Option<Value> {
    let entries = entries(options);
    let saved = value.as_str().unwrap_or("?");
    Select::new(caption, Bind::given(value.clone()), &entries)
        .look(crate::widgets::form_choice(ui))
        .unlisted_label(Label::from(format!("{saved} (not connected)")))
        .tooltip(hint)
        .automation_key(id.to_owned())
        .show(ui)
        // Moving through a long list previews entries. Persist a setting only when it is picked.
        .events
        .committed()
        .cloned()
}

/// A captioned drop-down over the setting `key`: the picked choice is sent as `options.set`.
fn choice_row(
    app: &mut LoopcraftApp,
    ui: &mut Ui,
    id: &str,
    caption: &'static str,
    key: &str,
    current: &Value,
    options: &[(String, Value)],
    hint: &'static str,
) {
    let picked = Field::new(caption).show(ui, |ui, _| select(ui, id, caption, &current[key], options, hint)).inner.flatten();
    if let Some(option) = picked {
        app.exec("options.set", json!({key: option}));
    }
}

/// A lamp names itself even inside a row with several controls, where the field cannot label it.
fn switched(ui: &mut Ui, id: &str, label: impl Into<Label>, on: bool, hint: &'static str) -> bool {
    let switch = Switch::new(Bind::given(on)).look(SwitchLook::FieldLamp).label(label).tooltip(hint).automation_key(id.to_owned());
    switch.show(ui).value().is_some()
}

/// A captioned lamp over the boolean setting `key`.
fn lamp_row(app: &mut LoopcraftApp, ui: &mut Ui, id: &str, caption: &'static str, key: &str, current: &Value, hint: &'static str) {
    let on = current[key] == true;
    // Let the row fill the field, so the blank area beside the lamp cannot toggle the setting.
    let pressed = Field::new(caption).show(ui, |ui, _| Row::new().show(ui, |ui, _| switched(ui, id, caption, on, hint)).inner).inner.flatten();
    if pressed == Some(true) {
        app.exec("options.set", json!({key: !on}));
    }
}

/// A captioned lamp over the setting `key`, which follows the system's own while it is not set
/// (`null`): the lamp shows `on`, what applies, and pressed sets the other. Beside it a second
/// lamp, `<id>.system`, hands the setting back to the system, or keeps what applies as set.
fn follow_row(app: &mut LoopcraftApp, ui: &mut Ui, id: &str, (key, caption): (&str, &'static str), current: &Value, on: bool, hint: &'static str) {
    let follows = current[key].is_null();
    let pressed = Field::new(caption)
        .show(ui, |ui, _| {
            Row::new()
                .show(ui, |ui, _| {
                    let lamp = switched(ui, id, caption, on, hint);
                    let told = format!("{caption} follows the system: as the operating system's own accessibility setting says, and whenever it changes");
                    // A lamp shows no text: its label is its name, which says whose it is.
                    let follow = Switch::new(Bind::given(follows))
                        .look(SwitchLook::FieldLamp)
                        .label(format!("Follow system for {}", caption.to_lowercase()))
                        .tooltip(told)
                        .automation_key(format!("{id}.system"))
                        .show(ui)
                        .value()
                        .is_some();
                    // Its state in words as well as in light.
                    let state = Text::new(if follows { "Follow system: on" } else { "Follow system: off" });
                    let state = if follows { state } else { state.shade(Shade::Muted) };
                    state.show(ui);
                    (lamp, follow)
                })
                .inner
        })
        .inner
        .flatten();
    let Some((lamp, follow)) = pressed else { return };
    if lamp {
        app.exec("options.set", json!({key: !on}));
    }
    if follow {
        app.exec("options.set", json!({key: if follows { json!(on) } else { Value::Null }}));
    }
}

/// A number in a display that is dragged up or down (Shift drags finely, an arrow key steps it):
/// in steps of `unit` between `min` and `max`, half a unit a point of travel. A running scrub
/// shows in `preview`; the value to write comes once, when the scrub or step lands, rounded to
/// `unit` and clamped. A press with no travel proposes nothing, so it writes nothing.
fn readout(
    preview: &mut Option<(String, f64)>,
    ui: &mut Ui,
    id: &str,
    caption: impl Into<Label>,
    stored: f64,
    (unit, min, max): (f64, f64, f64),
    show: &dyn Fn(f64) -> String,
    hint: &'static str,
) -> Option<f64> {
    let shown = preview.as_ref().filter(|(at, _)| at == id).map_or(stored, |(_, value)| *value);
    let out = NumberField::new(caption, Bind::given(Some(shown)))
        .look(craft::ui::text::FieldLook::Quiet)
        .face(NumberFace::Readout)
        .scrub_axis(Axis::Y)
        .range(min..=max)
        .step(unit)
        .scrub_step(unit * 0.5)
        .pointer_modifiers(DragModifiers::new(Some(DragModifier::Shift), None))
        .format(show)
        .tooltip(hint)
        .automation_key(id.to_owned())
        .show(ui);
    let events = &out.edit.events;
    if let Some(value) = events.committed().copied().flatten() {
        *preview = None;
        return Some(((value / unit).round() * unit).clamp(min, max));
    }
    if matches!(events.ended(), Some(EditEvent::Cancel { .. })) {
        *preview = None;
    } else if let Some(Some(value)) = events.value() {
        *preview = Some((id.to_owned(), *value));
    }
    None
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

/// The Rescan button of the device tabs: whether it was pressed.
fn rescan_button(ui: &mut Ui, id: &str) -> bool {
    Button::new("Rescan devices").tooltip("Lists the audio and MIDI devices again and reopens them").automation_key(id.to_owned()).show(ui).clicks > 0
}

/// Lists the devices again, the audio input among them.
fn relist(app: &mut LoopcraftApp) {
    app.settings.rescan();
    app.rec.seen = None;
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

fn audio_page(app: &mut LoopcraftApp, ui: &mut Ui, current: &Value) {
    let listed = listed(&mut app.settings);
    let (outputs, inputs) = (devices("System default", &listed[0]), devices("System default", &listed[1]));
    choice_row(app, ui, "settings.audio.output", "Output device", "output_device", current, &outputs, "The device LoopCraft plays through");
    choice_row(app, ui, "settings.audio.input", "Input device", "input_device", current, &inputs, "The device audio is recorded from");
    let sizes = numbers(&[0, 64, 128, 256, 512, 1024, 2048, 4096], "Device default", "frames");
    choice_row(app, ui, "settings.audio.buffer", "Buffer size", "buffer_size", current, &sizes, "Smaller is more immediate, larger is safer from crackle");
    let rates = numbers(&[0, 44100, 48000, 88200, 96000], "Device default", "Hz");
    choice_row(app, ui, "settings.audio.rate", "Sample rate", "sample_rate", current, &rates, "The rate asked of the device; it may offer only its own");

    opened(app, ui);
    // A version without an audio input (the web) has nothing to record or monitor.
    if app.recorder.is_some() {
        recording_rows(app, ui, current);
    }

    let mut destinations = tracks(app, current, "metronome_track", "Output");
    destinations.insert(0, ("Master".into(), json!(-1)));
    let sounding = app.settings.tone.is_some();
    const ACTIONS: [ColumnWidth; 3] = [ColumnWidth::fill(1.0), ColumnWidth::Content, ColumnWidth::Content];
    let (picked, tone, again) = Field::new("Metronome destination")
        .show(ui, |ui, _| {
            Grid::new(&ACTIONS)
                .fill_width()
                .gap(Gap::Tight)
                .show(ui, |ui, _| {
                    let hint = "Metronome destination: Output bypasses the mixer. Master and inserts apply their fader, mute and effects to the click";
                    let picked = select(ui, "settings.audio.metronomeTrack", "Metronome destination", &current["metronome_track"], &destinations, hint);
                    let tone = ToggleButton::new("Test tone", Bind::given(sounding))
                        .tooltip("Plays a short note on the selected channel")
                        .automation_key("settings.audio.test")
                        .show(ui)
                        .value()
                        .is_some();
                    (picked, tone, rescan_button(ui, "settings.audio.rescan"))
                })
                .inner
        })
        .inner
        .flatten()
        .unwrap_or_default();
    if let Some(track) = picked {
        app.exec("options.set", json!({"metronome_track": track}));
    }
    if tone && !sounding {
        let channel = app.session.channel;
        if let Some(id) = app.session.project.channels.get(channel).map(|ch| ch.id)
            && app.exec("channel.noteOn", json!({"channel": channel, "key": loopcraft_project::ROOT_KEY})).is_some()
        {
            app.settings.tone = Some((app.now + TONE, id));
            ui.ctx().request_repaint_after(std::time::Duration::from_secs_f64(TONE));
        }
    }
    if again {
        relist(app);
    }
}

/// What is actually open, which is not always what was asked for; under it, the input.
fn opened(app: &LoopcraftApp, ui: &mut Ui) {
    let (text, tone) = match (&app.settings.host, &app.settings.opened) {
        (None, _) => ("This version of LoopCraft plays through the system's own output.\nAudio devices cannot be chosen here.".to_string(), None),
        (_, Some(Ok(opened))) => (opened.clone(), Some(Tone::Good)),
        (_, Some(Err(e))) => (format!("No audio\n{e}"), Some(Tone::Bad)),
        (_, None) if app.settings.opening => ("Opening audio output…".to_string(), None),
        (_, None) => ("The output is not open yet".to_string(), None),
    };
    let input = match (app.rec.input, app.recorder.is_some()) {
        (Some(input), _) if input.latency.rate == 0 => format!("Input: {} ch", input.channels),
        (Some(input), _) => format!("Input: {} ch, {} Hz, about {:.1} ms latency", input.channels, input.latency.rate, input.latency.secs() * 1000.0),
        (None, true) => "Input: none found".to_string(),
        (None, false) => String::new(),
    };
    Stack::new()
        .surface(SurfaceKind::Well)
        .pad(Pad::Control)
        .fill_width()
        .tooltip("The audio output that is open, and the input")
        .automation_key("settings.audio.opened")
        .show(ui, |ui, _| {
            for (n, line) in text.lines().take(3).enumerate() {
                let line = Text::new(line.to_owned());
                // The first line says how it went; the others are plain.
                let line = match (n, tone) {
                    (0, Some(tone)) => line.tone(tone),
                    (0, None) => line.shade(Shade::Muted),
                    _ => line,
                };
                line.show(ui);
            }
            if !input.is_empty() {
                Text::new(input.clone()).show(ui);
            }
        });
}

/// The recording rows of the Audio tab: the input channels, saved take format, recording
/// offset and the measurement that finds it, and input monitoring with the input's meter.
fn recording_rows(app: &mut LoopcraftApp, ui: &mut Ui, current: &Value) {
    let stereo = current["input_stereo"] == true;
    let first = current["input_channel"].as_u64().unwrap_or(0) as usize;
    // Every channel the device has, and the chosen one though it has not: a saved choice stays on show.
    let count = app.rec.input.map_or(2, |input| usize::from(input.channels)).saturating_sub(usize::from(stereo)).max(first.saturating_add(1));
    let channels: Vec<(String, Value)> =
        (0..count).map(|n| (if stereo { format!("Channels {} + {}", n + 1, n + 2) } else { format!("Channel {}", n + 1) }, json!(n))).collect();
    let hint = "The input channel that is recorded and monitored";
    choice_row(app, ui, "settings.audio.channel", "Input channels", "input_channel", current, &channels, hint);
    let hint = "Record that channel and the next one as a stereo pair";
    lamp_row(app, ui, "settings.audio.stereo", "Stereo pair", "input_stereo", current, hint);
    let hint = "Keep a take of one channel as a mono file; off, as a stereo file with it on both sides";
    lamp_row(app, ui, "settings.audio.monoFiles", "Mono files", "mono_files", current, hint);

    let formats: Vec<(String, Value)> =
        prefs::RECORD_BITS.iter().map(|&bits| (if bits == 32 { "32-bit float".into() } else { format!("{bits}-bit integer") }, json!(bits))).collect();
    let hint = "The format kept takes are written in; 32-bit float keeps peaks above full scale. The device records at its own depth either way";
    choice_row(app, ui, "settings.audio.recordBits", "Take format", "record_bits", current, &formats, hint);

    // Listening for the sweep, then looking for it in what was heard (off the thread that draws).
    let (listening, finding) = (app.rec.measuring.is_some(), app.rec.analysis.is_some());
    let busy = listening || finding;
    let stored = current["record_offset_ms"].as_f64().unwrap_or_default();
    let preview = &mut app.settings.number_preview;
    let asked = Field::new("Recording offset")
        .show(ui, |ui, _| {
            Row::new()
                .show(ui, |ui, _| {
                    let hint = "Recording offset: takes are moved this much earlier on top of the latency the devices report. Drag up or down";
                    let range = (0.1, -prefs::MAX_OFFSET_MS, prefs::MAX_OFFSET_MS);
                    let offset = readout(preview, ui, "settings.audio.offset", "Recording offset", stored, range, &|ms| format!("{ms:+.1} ms"), hint);
                    let hint =
                        "Plays a short sweep through the output and listens for it on the input: join them with a cable, or hold the microphone to the speaker";
                    let caption = if busy { "Measuring…" } else { "Measure round trip" };
                    let measure = Button::new(caption).tooltip(hint).automation_key("settings.audio.measure").show(ui).clicks > 0;
                    (offset, measure)
                })
                .inner
        })
        .inner
        .flatten();
    if let Some((offset, measure)) = asked {
        if let Some(ms) = offset {
            app.exec("options.set", json!({"record_offset_ms": ms}));
        }
        if measure && !busy {
            app.measure_round_trip();
        }
    }

    // What the measurement found, and the offer to make the offset of it.
    let reported = crate::recording::reported(app) * 1000.0;
    let offered = match (listening, app.rec.measured.clone()) {
        (true, _) => {
            Text::new("Listening for the sweep…").tone(Tone::Accent).show(ui);
            None
        }
        _ if finding => {
            Text::new("Finding the sweep in what was heard…").tone(Tone::Accent).show(ui);
            None
        }
        (_, Some(Ok(found))) => {
            let found = found * 1000.0;
            let wanted = ((found - reported) * 10.0).round() / 10.0;
            let taken = Row::new()
                .fill_width()
                .show(ui, |ui, _| {
                    Text::new(format!("Round trip {found:.1} ms; {reported:.1} ms of it is reported")).tone(Tone::Good).show(ui);
                    let hint = "Sets the recording offset so that takes are moved earlier by the round trip that was measured";
                    Button::new(format!("Set offset to {wanted:+.1} ms")).tooltip(hint).automation_key("settings.audio.useMeasured").show(ui).clicks > 0
                })
                .inner
                .unwrap_or(false);
            taken.then_some(wanted)
        }
        (_, Some(Err(why))) => {
            Text::new(why).tone(Tone::Bad).show(ui);
            None
        }
        (_, None) => {
            Text::new(format!("Reported round trip: {reported:.1} ms. Measure it to find what is not reported.")).shade(Shade::Muted).show(ui);
            None
        }
    };
    if let Some(wanted) = offered {
        app.exec("options.set", json!({"record_offset_ms": wanted}));
        app.rec.measured = None;
    }

    let tracks = tracks(app, current, "monitor_track", "Master");
    let monitored = app.session.monitor_input;
    let db = 20.0 * app.rec.level.max(1e-6).log10();
    // The clip latch is the recorder's (`recording::follow_input` sets it); a click on the meter's clip cell clears it.
    let clipped = &mut app.rec.clipped;
    // The clip light is a button. Give it a full control height and leave enough bar
    // beside it to read the level, even when the track name is long.
    const MONITOR: [ColumnWidth; 3] = [ColumnWidth::Content, ColumnWidth::fill(1.0), ColumnWidth::Controls(5.0)];
    let asked = Field::new("Monitor input")
        .show(ui, |ui, _| {
            let row = Grid::new(&MONITOR).fill_width().gap(Gap::Tight);
            row.show(ui, |ui, _| {
                let hint =
                    "Monitor input: the live input is heard through the mixer track beside this. Use headphones: a microphone near the speakers feeds back";
                let monitor = switched(ui, "settings.audio.monitor", "Monitor input", monitored, hint);
                let hint = "The mixer track the monitored input plays through, effects and all";
                let track = select(ui, "settings.audio.monitorTrack", "Monitor track", &current["monitor_track"], &tracks, hint);
                input_meter(ui, db, clipped);
                (monitor, track)
            })
            .inner
        })
        .inner
        .flatten();
    if let Some((monitor, track)) = asked {
        if monitor {
            app.exec("options.monitorInput", json!({}));
        }
        if let Some(track) = track {
            app.exec("options.set", json!({"monitor_track": track}));
        }
    }
    // The meter moves while the input is open.
    if app.session.monitor_input || busy || app.capture_wanted {
        ui.ctx().request_repaint_after(std::time::Duration::from_millis(50));
    }
}

/// The monitor's bar fills its cell, so its square clip button is as tall as the track selector.
fn input_meter(ui: &mut Ui, db: f32, clipped: &mut bool) {
    let height = Env::of(ui).tokens.size.control.md;
    Row::new().fill_width().least_height(LeastHeight::Points(height)).show(ui, |ui, _| {
        // Horizontal meters measure at the thin track height even inside a taller row.
        // The row reserves the height. Show the bar and its clip cell across that whole area.
        let room = ui.available_rect_before_wrap();
        let rect = egui::Rect::from_min_size(room.min, egui::vec2(room.width(), height));
        LevelMeter::new("Input level", db)
            .axis(Axis::X)
            .range(-48.0..=6.0)
            .zones(MeterZones::new(-10.2, 0.0))
            .clip_latch(Bind::bound(&mut *clipped))
            .tooltip("The input's level. The clip light is lit once the input has clipped: turn the input down. Click it to put it out")
            .automation_key("settings.audio.level")
            .show_at(ui, rect);
    });
}

/// The MIDI input ports, each with its on/off light. A port that is switched on but not connected
/// stays listed, so that it can be switched off. Below them, the program, rack preview and output port that notes and clock
/// are sent to (Options ▸ Enable MIDI output and Enable MIDI master sync).
fn midi_page(app: &mut LoopcraftApp, ui: &mut Ui, current: &Value) {
    let enabled: BTreeSet<&str> = current["midi_inputs"].as_array().into_iter().flatten().filter_map(Value::as_str).collect();
    let [_, _, connected, outputs] = listed(&mut app.settings).clone();
    let ports: Vec<(&str, bool)> = connected
        .iter()
        .map(|name| (name.as_str(), true))
        .chain(enabled.iter().filter(|name| !connected.iter().any(|c| c == *name)).map(|name| (*name, false)))
        .collect();
    let about = match (&app.settings.midi, ports.is_empty()) {
        (None, _) => "This version of LoopCraft has no MIDI input.",
        (_, true) => "No MIDI input ports found. Connect a keyboard, then rescan.",
        _ => "Input ports: the ones switched on are listened to",
    };
    Text::new(about).shade(Shade::Muted).show(ui);
    // The port names share a column. The heading and the velocity controls start together,
    // with the amount beside its curve. In a narrow room the grid stacks the two cells.
    const PORTS: [ColumnWidth; 2] = [ColumnWidth::fill(1.0), ColumnWidth::Content];
    Stack::new().scroll(Scroll::vertical()).fill().automation_key("settings.midi.list").show(ui, |ui, _| {
        if ports.is_empty() {
            return;
        }
        let choices = entries(&curves());
        Grid::new(&PORTS).fill_width().show(ui, |ui, _| {
            empty_cell(ui);
            Text::new("Velocity").shade(Shade::Muted).show(ui);
            for (n, &(name, connected)) in ports.iter().enumerate() {
                let on = enabled.contains(name);
                let velocity = prefs::velocity_of(name);
                let preview = &mut app.settings.number_preview;
                let listen = Row::new()
                    .fill_width()
                    .show(ui, |ui, _| {
                        let listen = switched(ui, &format!("settings.midi.{n}"), format!("Listen to {name}"), on, "Listen to this MIDI input port");
                        let caption = if connected { Text::new(name.to_owned()) } else { Text::new(format!("{name} (not connected)")).shade(Shade::Muted) };
                        caption.sizing(Sizing::FillWidth).show(ui);
                        listen
                    })
                    .inner
                    .unwrap_or(false);
                // Measure the curve and its amount or Edit button as one cell. The grid can move
                // the whole pair below a long port name when there is too little room beside it.
                let asked = Row::new()
                    .show(ui, |ui, _| {
                        let hint =
                            "How hard this keyboard's notes play: Soft makes light touches louder, Hard asks for a firmer strike, Fixed plays every note alike";
                        let curve = Select::new(format!("Velocity curve of {name}"), Bind::given(json!(velocity.curve)), &choices)
                            .look(crate::widgets::form_choice(ui))
                            .sizing(Sizing::Content)
                            .tooltip(hint)
                            .automation_key(format!("settings.midi.{n}.curve"))
                            .show(ui)
                            .value()
                            .cloned();
                        let open = app.settings.velocity_port.as_deref() == Some(name);
                        if velocity.curve == prefs::VelocityCurve::Custom
                            && ToggleButton::new(format!("Edit the velocity curve of {name}"), Bind::given(open))
                                .painted("Edit")
                                .tooltip("Show or hide the point editor for this keyboard")
                                .automation_key(format!("settings.midi.{n}.edit"))
                                .show(ui)
                                .value()
                                .is_some()
                        {
                            app.settings.velocity_port = (!open).then(|| name.to_owned());
                            app.settings.curve_drag = None;
                            app.settings.curve_point = None;
                        }
                        let amount = (!matches!(velocity.curve, prefs::VelocityCurve::Linear | prefs::VelocityCurve::Custom))
                            .then(|| {
                                let hint = "How far the curve bends, or the velocity Fixed plays at. Drag up or down";
                                let show = |amount: f64| format!("{:.0}%", amount * 100.0);
                                readout(
                                    preview,
                                    ui,
                                    &format!("settings.midi.{n}.amount"),
                                    format!("Velocity amount of {name}"),
                                    velocity.amount,
                                    (0.01, 0.0, 1.0),
                                    &show,
                                    hint,
                                )
                            })
                            .flatten();
                        (curve, amount)
                    })
                    .inner;
                let (curve, amount) = asked.unwrap_or_default();
                if listen {
                    let wanted: Vec<&str> = enabled.iter().copied().filter(|other| *other != name).chain((!on).then_some(name)).collect();
                    app.exec("options.set", json!({"midi_inputs": wanted}));
                }
                if let Some(curve) = curve {
                    if curve == json!(prefs::VelocityCurve::Custom) {
                        app.settings.velocity_port = Some(name.to_owned());
                        app.settings.curve_point = None;
                        app.settings.curve_drag = None;
                    }
                    app.exec("options.velocity", json!({"port": name, "curve": curve}));
                }
                if let Some(amount) = amount {
                    app.exec("options.velocity", json!({"port": name, "amount": amount}));
                }
            }
        });
    });
    let shaping = app
        .settings
        .velocity_port
        .clone()
        .filter(|port| ports.iter().any(|(n, _)| *n == port) && prefs::velocity_of(port).curve == prefs::VelocityCurve::Custom);
    if let Some(port) = shaping.as_deref() {
        // Keep the graph in its own column. When the first point adds controls, the port list
        // above must not shrink and move the graph under the pointer.
        const EDITOR: [ColumnWidth; 2] = [ColumnWidth::Fixed(CURVE_H), ColumnWidth::fill(1.0)];
        FieldGroup::new(format!("Velocity curve of {port}")).automation_key("settings.midi.curve.group").show(ui, |ui, _| {
            Grid::new(&EDITOR).fill_width().show(ui, |ui, _| velocity_curve(app, ui, port));
        });
    }
    heard(&app.settings, ui, shaping.is_some());
    program_change(app, ui);
    let channels: Vec<(String, Value)> = std::iter::once(("off".into(), json!(0))).chain((1..=16).map(|c| (format!("ch {c}"), json!(c)))).collect();
    choice_row(
        app,
        ui,
        "settings.midi.rackPreview",
        "Rack preview",
        "midi_rack_preview",
        current,
        &channels,
        "The MIDI channel whose keys play the rack channels in turn, from C4 up",
    );
    let outputs = devices("No MIDI output", &outputs);
    let (output, again) = Row::new()
        .fill_width()
        .show(ui, |ui, _| {
            let hint = "The MIDI output port: notes and clock go there when Options > Enable MIDI output and Enable MIDI master sync are on";
            let output = select(ui, "settings.midi.output", "MIDI output", &current["midi_output_port"], &outputs, hint);
            (output, rescan_button(ui, "settings.midi.rescan"))
        })
        .inner
        .unwrap_or_default();
    if let Some(port) = output {
        app.exec("options.set", json!({"midi_output_port": port}));
    }
    if again {
        relist(app);
    }
}

/// The MIDI output patch. Show the channel and program as one-based numbers.
/// The bank bytes start at zero, with one step below zero to omit a bank message.
fn program_change(app: &mut LoopcraftApp, ui: &mut Ui) {
    let c = app.session.controllers.program;
    let byte = |value: Option<u8>| value.map_or(-1.0, f64::from);
    let fields = [
        ("channel", f64::from(c.channel), 0.0, 15.0, "Ch", 1.0, "The MIDI channel the program change goes out on"),
        ("msb", byte(c.msb), -1.0, 127.0, "Bank MSB", 0.0, "Bank select MSB (controller 0), sent before the program; off sends none"),
        ("lsb", byte(c.lsb), -1.0, 127.0, "Bank LSB", 0.0, "Bank select LSB (controller 32), sent before the program; off sends none"),
        ("program", f64::from(c.program), 0.0, 127.0, "Program", 1.0, "The program (sound) the MIDI output port's instrument switches to"),
    ];
    const PART: ColumnWidth = ColumnWidth::fill(1.0);
    const PATCH: [ColumnWidth; 5] = [ColumnWidth::Content, PART, PART, PART, PART];
    Grid::new(&PATCH).fill_width().gap(Gap::Tight).cells(CellAlign::Center).show(ui, |ui, _| {
        Text::new("Program change").shade(Shade::Muted).show(ui);
        for (key, value, min, max, name, offset, hint) in fields {
            let id = format!("settings.midi.{key}");
            // Match the readout's commit rounding, including a fine drag from off to bank zero.
            let show = |v: f64| if v.round() < 0.0 { format!("{name} off") } else { format!("{name} {:.0}", v.round() + offset) };
            if let Some(value) = readout(&mut app.settings.number_preview, ui, &id, name, value, (1.0, min, max), &show, hint) {
                let mut patch = json!(app.session.controllers.program);
                patch[key] = if value < 0.0 { Value::Null } else { json!(value as u8) };
                app.exec("midi.programChange", patch);
            }
        }
    });
}

/// How many messages the MIDI monitor keeps.
const HEARD: usize = 64;

fn heard(settings: &State, ui: &mut Ui, shaping: bool) {
    const KEY: &str = "settings.midi.monitor";
    let messages: Vec<_> = settings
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
    Text::new("Incoming MIDI: what arrives, newest last, whether or not it plays").shade(Shade::Muted).show(ui);
    // Bound the scrolling region so a burst of input cannot grow the settings window.
    let line = Env::of(ui).tokens.size.control.sm;
    // With the point editor open, leave room for the port selector and keep the latest message
    // visible. Earlier events stay in the same scrollable, keyboard-accessible log.
    let height = if shaping { line } else { 4.0 * line };
    Stack::new().fill_width().room_height(height).scroll(Scroll::vertical().anchored_end()).show(ui, |ui, _| {
        crate::widgets::History::new(ui, messages.join("\n"), line)
            .label("Incoming MIDI")
            .automation_key(KEY)
            .tooltip("Incoming MIDI history: the arrow keys, Page Up, Page Down, Home and End scroll it")
            .read_only(true)
            .show(ui, |ui, _| {
                if messages.is_empty() {
                    Text::new("Play a key or move a control on a port that is switched on").show(ui);
                }
                // Stable identities let a screen reader announce only the new message when the oldest expires.
                let first = settings.heard_count.saturating_sub(settings.heard.len() as u64);
                for (offset, text) in messages.iter().enumerate() {
                    let number = first.saturating_add(offset as u64);
                    Text::new(text.clone()).id(egui::Id::unique((KEY, number))).sizing(Sizing::FillWidth).show(ui);
                }
            });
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

mod velocity_plot;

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
fn velocity_curve(app: &mut LoopcraftApp, ui: &mut Ui, port: &str) {
    let velocity = prefs::velocity_of(port);
    let struck = app.settings.struck.get(port).copied();
    let mut preview = velocity.clone();
    if let Some((n, from, origin)) = app.settings.curve_drag
        && velocity.points.get(n) == Some(&from)
        && let Some(pos) = ui.input(|i| i.pointer.latest_pos())
        && let Some(point) = preview.points.get_mut(n)
    {
        *point = moved_point(&velocity.points, n, from, pos - origin);
    }
    let (resp, remove) = velocity_plot::show(ui, port, preview, app.settings.curve_point, struck);
    let plot = velocity_plot::plot(resp.rect);
    let at = |point| velocity_plot::at(plot, point);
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
    if let (Some((i, from, origin)), Some(pos)) = (held, latest) {
        let moved = moved_point(&points, i, from, pos - origin);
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
    } else if let Some(i) = remove.and_then(|pos| near(&points, pos)) {
        points.remove(i);
        changed = true;
    }
    app.settings.curve_drag = held;
    let shaped = prefs::Velocity { points: points.clone(), ..velocity };

    Stack::new().fill_width().gap(Gap::Tight).show(ui, |ui, _| {
        changed |= curve_controls(app, ui, port, &mut points, &shaped);
        let last = last_key(struck, &shaped);
        Row::new().fill_width().show(ui, |ui, _| {
            Text::new(last.clone()).sizing(Sizing::FillWidth).show(ui);
            if Button::new("Straight").automation_key("settings.midi.curve.reset").tooltip("Takes every point away: notes play as struck").show(ui).clicked()
                && !points.is_empty()
            {
                points.clear();
                changed = true;
            }
        });
    });
    if changed {
        app.exec("options.velocity", json!({"port": port, "points": points}));
    }
}

/// Moving the pointer through the plot moves both the drag preview and the final point by the
/// same amount. The two endpoints of each axis are one hit radius inside the square.
fn moved_point(points: &[[u8; 2]], n: usize, [x, y]: [u8; 2], by: egui::Vec2) -> [u8; 2] {
    let (low, high) = room(points, n);
    let velocity = |start: u8, offset: f32| (f32::from(start) + offset * 127.0 / (CURVE_H - 2.0 * GRAB)).round().clamp(0.0, 127.0) as u8;
    [velocity(x, by.x).clamp(low, high), velocity(y, -by.y)]
}

/// The velocity of the last strike and what the shaped curve played.
fn last_key(struck: Option<u8>, shaped: &prefs::Velocity) -> String {
    match struck {
        Some(v) => format!("Last key: struck {v} plays {}", shaped.apply(v)),
        None => "Strike a key to see where it lands".to_string(),
    }
}

/// The selected point and its two velocities. Keep the controls beside the graph even as points change.
fn curve_controls(app: &mut LoopcraftApp, ui: &mut Ui, port: &str, points: &mut Vec<[u8; 2]>, shaped: &prefs::Velocity) -> bool {
    let mut changed = false;
    Text::new(format!("Velocity curve of {port}")).show(ui);
    let selected = points.iter().position(|point| Some(point[0]) == app.settings.curve_point).or((!points.is_empty()).then_some(0));
    if let Some(n) = selected {
        let options: Vec<(String, Value)> = points.iter().enumerate().map(|(n, [x, y])| (format!("Point {}: {x} to {y}", n + 1), json!(n))).collect();
        let hint = "The point the velocities below and Remove are for";
        if let Some(picked) = select(ui, "settings.midi.curve.point", "Point", &json!(n), &options, hint) {
            app.settings.curve_point = picked.as_u64().and_then(|m| points.get(m as usize)).map(|point| point[0]);
        }
    }
    let (add, remove) = Row::new()
        .fill_width()
        .gap(Gap::Tight)
        .show(ui, |ui, _| {
            let hint = "Adds a point in the widest gap, on the curve as it runs";
            let add = Button::new("Add").automation_key("settings.midi.curve.add").tooltip(hint).show(ui).clicked();
            let remove = selected.is_some()
                && Button::new("Remove").automation_key("settings.midi.curve.remove").tooltip("Takes the selected point away").show(ui).clicked();
            (add, remove)
        })
        .inner
        .unwrap_or_default();
    if add {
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
        let ([x, y], (low, high)) = (points.get(n).copied().unwrap_or_default(), room(points, n));
        let show = |v: f64| format!("{v:.0}");
        let id = "settings.midi.curve.struck";
        let (struck, plays) = Row::new()
            .fill_width()
            .gap(Gap::Tight)
            .show(ui, |ui, _| {
                Text::new("Struck").show(ui);
                let struck = if low < high {
                    let hint = "How hard a key is struck at the selected point. Drag up or down, or use the arrow keys";
                    readout(&mut app.settings.number_preview, ui, id, "Struck", f64::from(x), (1.0, f64::from(low), f64::from(high)), &show, hint)
                } else {
                    let hint = "How hard a key is struck at the selected point: its neighbours hold it there";
                    SelectableText::new("Struck", &x.to_string()).field_inset().automation_key(id).tooltip(hint).show(ui);
                    None
                };
                Text::new("Plays").show(ui);
                let plays = readout(
                    &mut app.settings.number_preview,
                    ui,
                    "settings.midi.curve.plays",
                    "Plays",
                    f64::from(y),
                    (1.0, 0.0, 127.0),
                    &show,
                    "How hard it plays at the selected point. Drag up or down, or use the arrow keys",
                );
                (struck, plays)
            })
            .inner
            .unwrap_or_default();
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
    changed
}

/// The engine stores keyboard combinations only. Reject unsupported triggers before a
/// recording can displace the shortcut already assigned to a command.
fn shortcut_text(trigger: &Trigger) -> Result<String, String> {
    let chord = trigger.single_chord().ok_or_else(|| "Choose a keyboard shortcut that uses a single press".to_string())?;
    let pressed = chord.to_egui_shortcut();
    // On macOS the engine spells Command as Ctrl and has no spelling for Control.
    if pressed.modifiers.ctrl {
        return Err("Control is not a shortcut modifier here; use ⌘".to_string());
    }
    Ok(control::format_shortcut(pressed.modifiers, pressed.logical_key))
}

/// Every command with its shortcut, then the user's scripts under Tools > Scripts (the keymap's
/// rows, [`scripts::defs`]). A cell records the next combination pressed; the page reports each
/// edit and the app applies it through `options.shortcut`, which also frees the combination from
/// the command or script that held it.
fn keyboard_page(app: &mut LoopcraftApp, ui: &mut Ui) {
    let options = Options::default().with(|o| {
        // The engine stores a single shortcut. A bound command can replace it or clear it.
        o.bindings_per_command = 1;
        o.backspace_clears = true;
        // Tab, Shift+Tab and Escape take the keyboard off the piano roll's grid and the
        // playlist's: no command of either grid can have them, and the page says why.
        o.accept = Some(Box::new(|def, binding| {
            let shortcut = shortcut_text(&binding.trigger)?;
            let id = def.command.id.as_str();
            if !crate::on_a_grid(id) {
                return Ok(());
            }
            match loopcraft_engine::gridkeys::reserved(&shortcut) {
                Some(why) => Err(why.to_string()),
                None => Ok(()),
            }
        }));
    });
    // The page reads the app's keymap while its state is the app's too: the state is lent out for the pass.
    let mut state = std::mem::take(&mut app.settings.shortcuts);
    // Ask the shared table to bring a virtual row into view before the control channel
    // dispatches the click. Match the full key so scripts keep their parameters.
    let reveal = app.control.as_ref().and_then(|c| c.revealing()).and_then(|id| id.strip_prefix(crate::control::SHORTCUT_CELL)).map(str::to_owned);
    let keymap = app.keymap();
    if let Some(key) = reveal
        && let Some(def) = keymap.catalog().iter().find(|def| def.command.key_text() == key)
    {
        state.select(&def.command);
    }
    // Row activation belongs to the shortcut recorder. Offer the selected song action separately.
    let run_signature = !state.is_recording()
        && state.snapshot(keymap).and_then(|page| page.selected).is_some_and(|command| command.id == "marker.signature")
        && Button::new("Add time signature change")
            .description("Open the time signature prompt at the song playhead")
            .automation_key("settings.keyboard.run.marker.signature")
            .show(ui)
            .clicked();
    let out = ShortcutsPage::new(keymap).options(&options).automation_key("settings.keyboard").show(ui, &mut state);
    app.settings.shortcuts = state;
    if run_signature {
        app.invoke("marker.signature");
    }
    for edit in out.edits {
        let shortcut = match &edit.to {
            BindingEdit::Set { to, .. } => match shortcut_text(&to.trigger) {
                Ok(keys) => Some(keys),
                Err(why) => {
                    app.notice = why;
                    continue;
                }
            },
            // One shortcut a command: removing it and clearing the command both leave it with none.
            BindingEdit::Remove(_) | BindingEdit::Clear => Some(String::new()),
            BindingEdit::Default => None,
            _ => continue,
        };
        set_shortcut(app, &edit.command, shortcut);
    }
    if out.reset_all {
        app.exec("options.resetShortcuts", json!({}));
    }
}

/// Gives `command` (an engine command, or one of the user's scripts) the shortcut spelled `keys`
/// (`""` for none, `None` for its own: a script has none), and says in the notice what it was
/// taken from. (A combination refused, Tab on a piano roll grid command or a clipboard key for a
/// script, says why in the hint bar.)
fn set_shortcut(app: &mut LoopcraftApp, command: &CommandRef, keys: Option<String>) {
    let mut params = match scripts::named(command) {
        Some(name) => json!({"script": name}),
        None => json!({"command": command.id}),
    };
    if let Some(keys) = &keys {
        params["shortcut"] = json!(keys);
    }
    let Some(out) = app.exec("options.shortcut", params) else { return };
    let label = |id: &Value| COMMANDS.iter().find(|c| Some(c.id) == id.as_str()).map(|c| c.label);
    let commands = out["unbound"].as_array().into_iter().flatten().filter_map(label).map(str::to_string);
    let named = out["unbound_scripts"].as_array().into_iter().flatten().filter_map(Value::as_str).map(|name| format!("the script {name}"));
    let labels: Vec<String> = commands.chain(named).collect();
    let mut said = Vec::new();
    if !labels.is_empty() {
        let keys = keys.unwrap_or_else(|| prefs::shortcut_of(&command.id));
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
}

fn general_page(app: &mut LoopcraftApp, ui: &mut Ui, current: &Value) {
    // The last follows the system's text size (after the sizes, so that each keeps its row key).
    let system = system_text_scale(ui.ctx()).map_or(1.0, |scale| f64::from(scale).clamp(0.5, 2.5));
    let scales: Vec<(String, Value)> = [0.75, 0.9, 1.0, 1.1, 1.25, 1.5, 1.75, 2.0]
        .iter()
        .map(|s| (format!("{:.0}%", s * 100.0), json!(s)))
        .chain(std::iter::once((format!("Follow system ({:.0}%)", system * 100.0), Value::Null)))
        .collect();
    let hint = "Interface scale: the size of everything on screen; Follow system takes the operating system's text size";
    choice_row(app, ui, "settings.general.scale", "Interface scale", "ui_scale", current, &scales, hint);
    let every: Vec<(String, Value)> =
        [5u32, 15, 30, 60, 120, 300].iter().map(|s| (if *s < 60 { format!("Every {s} seconds") } else { format!("Every {} min", s / 60) }, json!(s))).collect();
    choice_row(app, ui, "settings.general.autosave", "Recovery copy", "autosave_secs", current, &every, "How often unsaved work is copied for recovery");

    let stored = current["default_tempo"].as_f64().unwrap_or_default();
    let preview = &mut app.settings.number_preview;
    let tempo = Field::new("Tempo of new projects")
        .show(ui, |ui, _| {
            let hint = "Tempo of new projects: drag up or down";
            readout(preview, ui, "settings.general.tempo", "Tempo of new projects", stored, (1.0, 10.0, 522.0), &|tempo| format!("{tempo:.0} BPM"), hint)
        })
        .inner
        .flatten();
    if let Some(tempo) = tempo {
        app.exec("options.set", json!({"default_tempo": tempo}));
    }

    lamp_row(app, ui, "settings.general.typingKeyboard", "Typing keyboard", "typing_keyboard", current, "The computer keyboard plays the selected channel");
    lamp_row(app, ui, "settings.general.metronome", "Metronome", "metronome", current, "A click on every beat while playing");
    let sounds: Vec<_> = ClickSound::ALL.iter().map(|sound| (format!("{sound:?}"), json!(sound))).collect();
    let hint = "What the metronome and the recording count-in click with";
    choice_row(app, ui, "settings.general.metronomeSound", "Metronome sound", "metronome_sound", current, &sounds, hint);
    let hint = "When LoopCraft starts: open the project you last opened or saved, instead of a new one";
    lamp_row(app, ui, "settings.general.reopen", "Reopen last project", "reopen_last", current, hint);
    let hint = "When LoopCraft starts without a project: show the welcome window (Help > Welcome)";
    lamp_row(app, ui, "settings.general.welcome", "Welcome on start", "show_welcome", current, hint);
    let hint = "A double-click on a pattern opens the piano roll, even when the pattern is only steps (off: those open in the channel rack)";
    lamp_row(app, ui, "settings.general.alwaysPianoRoll", "Always open piano roll", "always_piano_roll", current, hint);
    let hint = "Piano roll at clicked bar: double-click a pattern clip to open its piano roll at that bar (off: at the pattern's first bar)";
    lamp_row(app, ui, "settings.general.pianoRollAtClick", "Piano roll at clicked bar", "piano_roll_at_click", current, hint);
    // Each lamp shows what applies: what is set, else what the system says.
    let applied = t::root_env(&app.session.prefs(), RootEnv::new()).resolved(ui.ctx());
    let hint = "High contrast: stronger lettering and outlines around every control, in the theme you use";
    let high_contrast = applied.contrast == Contrast::High;
    follow_row(app, ui, "settings.general.highContrast", ("high_contrast", "High contrast"), current, high_contrast, hint);
    let hint = "Reduce motion: nothing fades or eases in, lists do not scroll smoothly, and the meters do not fall back slowly";
    let reduce_motion = applied.motion != MotionMode::Full;
    follow_row(app, ui, "settings.general.reduceMotion", ("reduce_motion", "Reduce motion"), current, reduce_motion, hint);
}

/// The three themes as miniatures, each in its own colours; the chosen one is outlined. A pick
/// goes to the preferences, and the root env takes the theme from there.
fn theme_page(app: &mut LoopcraftApp, ui: &mut Ui) {
    const THEMES: [(Theme, &str, &str); 3] = [(Theme::Charcoal, "charcoal", "Charcoal"), (Theme::Dark, "dark", "Dark"), (Theme::Light, "light", "Light")];
    let current = app.session.view.theme;
    let picked = RadioGroup::new("Theme", Bind::given(current))
        .show(ui, |ui, _| {
            Row::new().fill_width().show(ui, |ui, _| {
                for (theme, id, name) in THEMES {
                    // A theme whose file fails to parse has no def and no chip; the others still pick.
                    let Some((def, dark)) = t::def(theme) else { continue };
                    ThemeChip::new(def, dark)
                        .member(theme)
                        .look(ThemeChipLook::Sequencer)
                        .can_favorite(false)
                        .label(name)
                        .tooltip(format!("Use the {name} theme"))
                        .automation_key(format!("settings.theme.{id}"))
                        .show(ui);
                }
            });
        })
        .output
        .value()
        .copied();
    if let Some(theme) = picked.filter(|theme| *theme != current) {
        app.exec("options.set", json!({"theme": theme}));
    }
}

#[cfg(test)]
mod tests {
    use egui::{Event, Key, Modifiers, Rect, pos2, vec2};
    use egui_kittest::kittest::Queryable;
    use std::cell::RefCell;
    use std::rc::Rc;

    use super::*;
    use crate::rig::{Rig, sandbox};

    #[test]
    fn clicked_bar_switch_announces_its_label_and_state() {
        use egui::accesskit::Role;
        use egui_kittest::kittest::NodeT;

        let mut rig = Rig::with(loopcraft_engine::Session::default(), 0.1);
        rig.run("options.general", json!({}));
        let toggled = |rig: &Rig| rig.h.get_by_role_and_label(Role::Switch, "Piano roll at clicked bar").accesskit_node().toggled();
        assert_eq!(toggled(&rig), Some(false.into()));
        rig.click("settings.general.pianoRollAtClick");
        assert_eq!(toggled(&rig), Some(true.into()));
    }

    const METRONOME_PICKER: &str = "settings.audio.metronomeTrack";

    fn metronome_settings() -> Rig {
        let mut session = loopcraft_engine::Session::default();
        std::sync::Arc::make_mut(&mut session.project).mixer.resize_with(loopcraft_project::MAX_INSERTS, Default::default);
        session.view.settings = Some(Tab::Audio);
        Rig::with(session, 1.0 / 60.0)
    }

    // Craft can omit a row outside the list viewport or expose it as clipped. Check before
    // asking the control channel to click, since a click can reveal its target automatically.
    fn destination_visible(rig: &Rig, key: &str) -> bool {
        let tree = rig.tree();
        let screen = Rect::from_min_size(egui::Pos2::ZERO, rig.size());
        tree.find_key(key)
            .into_iter()
            .any(|node| !tree.clipped(node) && tree.bounds_of(node).is_some_and(|rect| rect.is_positive() && screen.contains(rect.center())))
    }

    #[test]
    fn metronome_destinations_that_share_a_name_show_their_slots() {
        let mut session = loopcraft_engine::Session::default();
        session.execute("mixer.set", &json!({"insert": 2, "name": "Click"})).unwrap();
        session.execute("mixer.set", &json!({"insert": 3, "name": "Click"})).unwrap();
        let rig = Rig::with(session, 1.0 / 60.0);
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
        assert!(!destination_visible(&rig, &last));
        let over = rig.rect(&format!("{picker}.2")).center();
        rig.send("ui.scroll", json!({"x": over.x, "y": over.y, "dy": -5000}));
        assert!(destination_visible(&rig, &last));
        rig.click(&last);
        assert_eq!(rig.app().session.prefs().metronome_track as usize, count - 1);
    }

    /// An input that records nothing: enough for the Audio tab to show its recording rows.
    struct NoInput;

    impl crate::AudioRecorder for NoInput {
        fn start(&mut self, _: crate::TakeFile) -> Result<(), String> {
            Err("no input".into())
        }

        fn stop(&mut self) -> Result<crate::TakeFile, String> {
            Err("no input".into())
        }
    }

    #[test]
    fn the_take_format_is_picked_on_the_audio_tab_above_the_footer() {
        let mut rig = Rig::hosted(loopcraft_engine::Session::default(), 1.0 / 60.0, |mut app| {
            app.attach_audio_recorder(Box::new(NoInput));
            app
        });
        rig.run("options.audio", json!({}));
        let picker = "settings.audio.recordBits";
        assert_eq!(rig.app().session.prefs().record_bits, 24);
        rig.click(picker);
        rig.click(&format!("{picker}.2"));
        assert_eq!(rig.app().session.prefs().record_bits, 32);
        rig.click(picker);
        rig.click(&format!("{picker}.0"));
        assert_eq!(rig.app().session.prefs().record_bits, 16);
        // The tab's last row still clears the window's footer.
        assert!(destination_visible(&rig, METRONOME_PICKER));
        assert!(rig.rect(METRONOME_PICKER).bottom() < rig.rect("settings.reset").top());
    }

    #[test]
    fn keyboard_reveals_the_metronome_destination_before_selecting_it() {
        let mut rig = metronome_settings();
        let count = loopcraft_project::MAX_INSERTS;
        let last = format!("{METRONOME_PICKER}.{count}");
        let master = format!("{METRONOME_PICKER}.0");
        let open = |rig: &mut Rig| {
            rig.send("ui.focus", json!({"id": METRONOME_PICKER}));
            rig.key("Enter");
        };
        let before = rig.app().session.prefs().metronome_track;
        open(&mut rig);
        assert!(!destination_visible(&rig, &last));
        rig.key("End");
        assert!(destination_visible(&rig, &last));
        assert_eq!(rig.app().session.prefs().metronome_track, before, "moving through the list only previews a destination");
        rig.key("Enter");
        assert_eq!(rig.app().session.prefs().metronome_track as usize, count - 1);

        open(&mut rig);
        rig.key("End");
        assert!(!destination_visible(&rig, &master));
        rig.key("Home");
        assert!(destination_visible(&rig, &master));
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

    /// The control-channel key press of the shortcut spelled `keys`.
    fn stroke(keys: &str) -> Value {
        let parsed = control::parse_shortcut(keys).unwrap_or_else(|| panic!("{keys} is no shortcut"));
        json!({"key": parsed.logical_key.name(), "ctrl": parsed.modifiers.command, "shift": parsed.modifiers.shift, "alt": parsed.modifiers.alt})
    }

    #[test]
    fn midi_velocity_controls_line_up_across_port_names_and_leave_room_for_the_amount() {
        let dir = sandbox("midi-columns");
        let mut rig = Rig::with(loopcraft_engine::Session::default(), 0.01);
        rig.run("options.set", json!({"midi_inputs": ["Keyboard with a much longer name", "Pads"]}));
        rig.run("options.velocity", json!({"port": "Pads", "curve": "fixed", "amount": 0.75}));
        rig.run("options.midi", json!({}));
        let (first, second) = (rig.rect("settings.midi.0.curve"), rig.rect("settings.midi.1.curve"));
        let amount = rig.rect("settings.midi.1.amount");
        assert!((first.left() - second.left()).abs() < 1.0 && first.bottom() <= second.top(), "{first:?} and {second:?}");
        assert!(second.right() < amount.left() && rig.rect("settings").contains_rect(amount), "{second:?} beside {amount:?}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn blank_space_beside_a_settings_lamp_does_not_toggle_it() {
        let dir = sandbox("settings-lamp");
        let mut rig = Rig::with(loopcraft_engine::Session::default(), 0.01);
        rig.run("options.general", json!({}));
        let initial = rig.app().session.prefs().metronome;
        let lamp = "settings.general.metronome";
        let blank = pos2(rig.rect("settings.close").center().x, rig.rect(lamp).center().y);
        rig.click_at(blank, json!({}));
        assert_eq!(rig.app().session.prefs().metronome, initial);
        rig.click(lamp);
        assert_ne!(rig.app().session.prefs().metronome, initial);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn clicking_the_space_between_settings_actions_leaves_preferences_alone() {
        let dir = sandbox("settings-footer");
        let mut rig = Rig::with(loopcraft_engine::Session::default(), 0.01);
        let default = rig.app().session.prefs().autosave_secs;
        let chosen = if default == 60 { 30 } else { 60 };
        rig.run("options.set", json!({"autosave_secs": chosen}));
        rig.run("options.general", json!({}));
        let middle = pos2(rig.rect("settings").center().x, rig.rect("settings.close").center().y);
        rig.click_at(middle, json!({}));
        assert_eq!(rig.app().session.prefs().autosave_secs, chosen);
        rig.click("settings.reset");
        assert_eq!(rig.app().session.prefs().autosave_secs, default);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn switching_settings_pages_keeps_the_tabs_and_close_button_under_the_pointer() {
        let mut rig = Rig::with(loopcraft_engine::Session::default(), 0.01);
        rig.run("options.general", json!({}));
        let theme = rig.rect("settings.tab.theme").center();
        let keyboard = rig.rect("settings.tab.keyboard").center();
        let close = rig.rect("settings.close").center();
        rig.click_at(theme, json!({}));
        assert_eq!(rig.app().session.view.settings, Some(Tab::Theme));
        rig.click_at(keyboard, json!({}));
        assert_eq!(rig.app().session.view.settings, Some(Tab::Keyboard));
        rig.click_at(close, json!({}));
        assert_eq!(rig.app().session.view.settings, None);
    }

    #[test]
    fn the_keyboard_tab_lists_every_command_inside_the_window_and_keeps_its_footer_in_reach() {
        let mut rig = Rig::with(loopcraft_engine::Session::default(), 0.01);
        rig.run("options.keyboard", json!({}));
        rig.frames(4);
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, rig.size());
        // The list of every command scrolls inside the page: the footer is not pushed off the screen.
        for id in ["settings.reset", "settings.close", "settings.tab.keyboard", "settings.keyboard.search"] {
            assert!(rig.has(id) && screen.contains_rect(rig.rect(id)), "{id} at {:?} in {screen:?}", rig.has(id).then(|| rig.rect(id)));
        }
        let (window, close) = (rig.rect("settings"), rig.rect("settings.close"));
        assert!(window.contains_rect(close), "Close at {close:?} is in the window {window:?}");
        // Close closes.
        rig.click("settings.close");
        assert_eq!(rig.app().session.view.settings, None);
    }

    #[test]
    fn shortcut_edits_do_not_convert_unsupported_gestures_into_single_presses() {
        use craft::keymap::{Button, Chord, Click, Mods};
        let chord = Chord::parse("Cmd+Shift+K").unwrap();
        assert_eq!(shortcut_text(&Trigger::single(chord)).unwrap(), "Ctrl+Shift+K");
        for gesture in [
            Trigger::hold(chord),
            Trigger::double(chord),
            Trigger::click(Click::new(Mods::SHIFT, Button::Primary)),
            Trigger::single(Chord::parse("Ctrl+Cmd+K").unwrap()),
        ] {
            assert!(shortcut_text(&gesture).is_err());
        }
    }

    #[test]
    fn a_shortcut_cell_takes_the_next_combination_without_running_anything() {
        use egui::Key;
        let dir = sandbox("keys");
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

        let mut rig = Rig::with(loopcraft_engine::Session::default(), 0.01);
        let switches = |rig: &Rig| (rig.app().session.typing_keyboard, rig.app().session.metronome);
        let before = switches(&rig);
        let old = prefs::shortcut_of("options.typingKeyboard");
        let label = COMMANDS.iter().find(|c| c.id == "options.typingKeyboard").map(|c| c.label).unwrap_or_default();
        assert!(!old.is_empty() && !label.is_empty());

        // The typing keyboard's combination, pressed into the metronome's cell, moves there, and
        // neither command runs.
        rig.run("options.keyboard", json!({}));
        rig.click("settings.keyboard.cell.options.metronome");
        let press = stroke(&old);
        rig.send("ui.key", press.clone());
        assert_eq!((prefs::shortcut_of("options.metronome"), prefs::shortcut_of("options.typingKeyboard")), (old.clone(), String::new()));
        assert_eq!(switches(&rig), before, "neither command ran");
        let notice = rig.app().notice.clone();
        assert!(notice.contains(&old) && notice.contains(label), "the notice names the shortcut and the command it was taken from: {notice}");

        // From then on the dispatcher follows it, and the metronome's old combination does nothing.
        rig.click("settings.close");
        rig.send("ui.key", press.clone());
        assert_eq!(switches(&rig), (before.0, !before.1));
        let own = COMMANDS.iter().find(|c| c.id == "options.metronome").map(|c| c.shortcut).unwrap_or_default();
        if control::parse_shortcut(own).is_some() {
            rig.send("ui.key", stroke(own));
            assert_eq!(switches(&rig), (before.0, !before.1), "the old combination is no one's");
        }

        // A bare key is a shortcut too, and does not play the typing keyboard on its way in.
        rig.run("options.keyboard", json!({}));
        rig.click("settings.keyboard.cell.transport.panic");
        rig.send("ui.key", json!({"key": "Z"}));
        assert_eq!(prefs::shortcut_of("transport.panic"), "Z");
        assert!(rig.app().held.is_empty() && rig.app().session.with_renderer(|r| r.voice_count()) == 0, "no note was played");

        // The rows of the tab narrowed to the one named `label`.
        let find = |rig: &mut Rig, label: &str| {
            rig.click("settings.keyboard.search");
            rig.send("ui.key", json!({"key": "A", "ctrl": true}));
            rig.text(label);
        };
        let label_of = |id: &str| COMMANDS.iter().find(|c| c.id == id).map(|c| c.label).unwrap_or_default();

        // A piano roll grid command: one of another grid command's second combinations moves to
        // it, and the notice says so; Tab stays the grid's own, so the shortcut stays.
        find(&mut rig, label_of("pianoRoll.addNote"));
        rig.click("settings.keyboard.cell.pianoRoll.addNote");
        rig.send("ui.key", stroke("Ctrl+Alt+Right"));
        assert_eq!(prefs::shortcut_of("pianoRoll.addNote"), "Ctrl+Alt+Right");
        let notice = rig.app().notice.clone();
        assert!(notice.contains("Ctrl+Alt+Right") && notice.contains(label_of("pianoRoll.moveRight")), "{notice}");
        rig.run("options.shortcut", json!({"command": "pianoRoll.addNote"}));
        find(&mut rig, label_of("pianoRoll.deleteNotes"));
        let own = prefs::shortcut_of("pianoRoll.deleteNotes");
        rig.click("settings.keyboard.cell.pianoRoll.deleteNotes");
        rig.key("Tab");
        assert_eq!(prefs::shortcut_of("pianoRoll.deleteNotes"), own, "Tab is refused");

        // A script's cell takes a combination the same way, from the command that had it, and
        // gives it up to a command the same way. A script saved meanwhile has its row once the tab opens.
        rig.run("script.save", json!({"name": "Faster", "text": "transport.tempo {\"bpm\": 150}"}));
        rig.click("settings.close");
        rig.run("options.keyboard", json!({}));
        find(&mut rig, "Faster");
        rig.click(&format!("settings.keyboard.cell.{}", scripts::command("Faster").key()));
        rig.send("ui.key", press.clone());
        assert!(rig.app().status.is_empty(), "{}", rig.app().status);
        assert_eq!((prefs::script_shortcut("Faster"), prefs::shortcut_of("options.metronome")), (old.clone(), String::new()));
        let notice = rig.app().notice.clone();
        assert!(notice.contains(&old) && notice.contains(label_of("options.metronome")), "{notice}");
        assert!(rig.app().session.project.tempo != 150.0, "nothing ran on the way in");
        find(&mut rig, label_of("options.metronome"));
        rig.click("settings.keyboard.cell.options.metronome");
        rig.send("ui.key", press);
        assert!(prefs::script_shortcuts().is_empty() && rig.app().notice.contains("the script Faster"), "{}", rig.app().notice);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// High contrast handed back to the system follows it; taken over again, it keeps what applied
    /// as set. The interface scale's list says it follows the system.
    #[test]
    fn a_setting_handed_back_to_the_system_follows_it_and_taken_over_keeps_what_applied() {
        let dir = sandbox("follow-system");
        let mut rig = Rig::with(loopcraft_engine::Session::default(), 0.01);
        rig.run("options.general", json!({}));
        let tree = rig.tree();
        for (key, caption) in [("settings.general.highContrast", "High contrast"), ("settings.general.reduceMotion", "Reduce motion")] {
            assert!(tree.find_key(key).into_iter().any(|node| tree.name_of(node).is_some_and(|name| name.starts_with(caption))), "{key}");
        }
        assert!(rig.value("settings.general.scale").is_some_and(|shown| shown.contains("Follow system")), "{:?}", rig.value("settings.general.scale"));
        rig.run("options.set", json!({"high_contrast": false}));
        rig.click("settings.general.highContrast.system");
        assert_eq!(prefs::stored().high_contrast, None, "handed back");
        rig.click("settings.general.highContrast.system");
        assert_eq!(prefs::stored().high_contrast, Some(false), "taken over as it stood");
        rig.run("options.set", json!({"high_contrast": null}));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_combination_runs_only_the_command_it_is_bound_to() {
        let dir = sandbox("exact-keys");
        let mut rig = Rig::with(loopcraft_engine::Session::default(), 1.0 / 60.0);
        let press = |rig: &mut Rig, key, modifiers| {
            rig.h.key_press_modifiers(modifiers, key);
            rig.frames(8);
        };
        let ctrl = Modifiers::CTRL | Modifiers::COMMAND;
        rig.run("transport.tempo", json!({"bpm": 150}));
        // A Shift or Alt that Ctrl+Z does not name makes another combination: it does not undo.
        press(&mut rig, Key::Z, ctrl | Modifiers::ALT);
        assert_eq!(rig.app().session.project.tempo, 150.0);
        // With Redo moved, its old combination is bound to nothing and does nothing.
        rig.run("options.shortcut", json!({"command": "edit.redo", "shortcut": "Ctrl+Y"}));
        press(&mut rig, Key::Z, ctrl | Modifiers::SHIFT);
        assert_eq!(rig.app().session.project.tempo, 150.0);
        // The combinations it is bound to still run it.
        press(&mut rig, Key::Z, ctrl);
        assert_ne!(rig.app().session.project.tempo, 150.0);
        press(&mut rig, Key::Y, ctrl);
        assert_eq!(rig.app().session.project.tempo, 150.0);
        rig.run("options.shortcut", json!({"command": "edit.undo", "shortcut": "Ctrl+Equals"}));
        rig.run("options.shortcut", json!({"command": "edit.redo", "shortcut": "Ctrl+Plus"}));
        press(&mut rig, Key::Equals, ctrl);
        assert_ne!(rig.app().session.project.tempo, 150.0);
        press(&mut rig, Key::Plus, ctrl);
        assert_eq!(rig.app().session.project.tempo, 150.0);

        rig.run("options.shortcut", json!({"command": "edit.undo", "shortcut": "F5"}));
        // On macOS, physical Control can be down while Command is up.
        press(&mut rig, Key::F5, Modifiers::CTRL);
        assert_eq!(rig.app().session.project.tempo, 150.0);
        press(&mut rig, Key::F5, Modifiers::NONE);
        assert_ne!(rig.app().session.project.tempo, 150.0);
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
        let ports = Ports::default();
        let mut app = LoopcraftApp::new(loopcraft_engine::Session::default());
        app.attach_midi_input(Box::new(ports.clone()));
        let play = |app: &mut LoopcraftApp, port, message| {
            ports.sent.borrow_mut().push((port, message));
            app.midi_input();
        };
        let voices = |app: &LoopcraftApp| app.session.with_renderer(|r| r.voice_count());

        // Nothing is switched on yet. A saved port that is not connected is not an error.
        follow(&mut app);
        play(&mut app, "Keys", [0x90, 60, 100]);
        assert_eq!((voices(&app), ports.open.borrow().len()), (0, 0));
        app.exec("options.set", json!({"midi_inputs": ["Keys", "Unplugged"]}));
        follow(&mut app);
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
        follow(&mut app);
        assert!(app.status.contains("MIDI input: Busy"), "{}", app.status);
        app.exec("options.set", json!({"midi_inputs": []}));
        follow(&mut app);
        play(&mut app, "Keys", [0x90, 65, 100]);
        assert!(app.held.is_empty() && ports.open.borrow().is_empty());
        app.exec("options.set", json!({"midi_inputs": ["Pads"]}));
        follow(&mut app);
        ports.open.borrow_mut().clear();
        app.settings.rescan();
        follow(&mut app);
        assert!(ports.open.borrow().contains("Pads") && listed(&mut app.settings)[2] == ["Keys", "Pads"]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn midi_rig(ports: &Ports) -> Rig {
        let host = ports.clone();
        // Four frames a second: a scan of the ports every eight.
        Rig::hosted(loopcraft_engine::Session::default(), 0.25, move |mut app| {
            app.attach_midi_input(Box::new(host));
            app
        })
    }

    #[test]
    fn a_keyboard_connected_while_the_app_runs_is_named_in_a_notice_that_switches_it_on() {
        let dir = sandbox("midi-hotplug");
        let ports = Ports::default();
        let mut rig = midi_rig(&ports);
        rig.run("options.set", json!({"midi_inputs": ["Keys", "Unplugged"]}));
        let notices = |rig: &Rig| rig.tree().find_key("settings.midi.connected").len();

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
        rig.set_size(vec2(1024.0, 600.0) / 2.5);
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
        rig.send("ui.focus", json!({"id": "transport.play"}));
        let focus = rig.h.ctx.memory(|m| m.focused()).expect("Play has keyboard focus");
        ports.plugged.borrow_mut().extend(["Bass (USB)", "Organ: Keys"].map(String::from));
        let mut changes = Vec::new();
        let mut previous = None;
        for frame in 0..24 {
            if frame == 12 {
                ports.plugged.borrow_mut().remove(0);
            }
            rig.frames(1);
            assert_eq!(rig.h.ctx.memory(|m| m.focused()), Some(focus));
            assert_eq!(rig.focused().as_deref(), Some("transport.play"));
            // The desk has other live regions. Follow the keyed notice itself through both names.
            let current = rig.tree().find_key("settings.midi.connected").into_iter().next().map(|key| {
                let title = rig.h.get_by(move |node| node.locate().0 == egui::accesskit::NodeId::from(key));
                assert_eq!(title.accesskit_node().live(), egui::accesskit::Live::Polite);
                (title.accesskit_node().id(), title.accesskit_node().label())
            });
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
        rig.set_size(vec2(1024.0, 600.0) / 2.5);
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
        let mut session = loopcraft_engine::Session::default();
        session.add_sample("tone", loopcraft_dsp::AudioBuffer { sample_rate: 48_000, channels: vec![vec![0.5; 480_000]] });
        session.execute("channel.add", &json!({"kind": "sampler", "sample": "tone"})).unwrap();
        // The rack preview's key of that sampler, the last row.
        let key = prefs::RACK_PREVIEW_KEY + (session.project.channels.len() - 1) as u8;
        let ports = Plugged::default();
        let mut app = LoopcraftApp::new(session);
        app.attach_midi_input(Box::new(ports.clone()));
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
        follow(&mut app);
        play(&mut app, "Keys", [0x99, key, 100]);
        app.exec("options.set", json!({"midi_inputs": ["Keys", "Pads"]}));
        follow(&mut app);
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
        follow(&mut app);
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
        follow(&mut app);
        assert!(app.status.contains("MIDI input: Keys: in use"), "{}", app.status);
        assert_eq!(settled(&app), 0);
        ports.failing.borrow_mut().clear();
        app.settings.rescan();
        follow(&mut app);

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
        app.keyboards();
        follow(&mut app);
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
        follow(&mut app);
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
        let ports = Ports::default();
        let mut app = LoopcraftApp::new(loopcraft_engine::Session::default());
        app.attach_midi_input(Box::new(ports.clone()));
        app.exec("options.set", json!({"midi_inputs": ["Keys"]}));
        follow(&mut app);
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
        follow(&mut app);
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
        let mut rig = Rig::hosted(loopcraft_engine::Session::default(), 1.0 / 60.0, move |mut app| {
            app.attach_midi_input(Box::new(hosted));
            app
        });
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
            // Craft keeps every row in the tree. A clipped row has zero height at the edge
            // of the viewport, whose inclusive bounds would still contain its centre.
            let node = rig.h.get_by(|node| node.role() == Role::Label && node.value().as_deref() == Some(text));
            let rect = node.rect();
            rect.is_positive() && rig.rect("settings.midi.monitor").contains(rect.center())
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
                let mut app = LoopcraftApp::new(loopcraft_engine::Session::default());
                app.attach_midi_input(Box::new(ports.clone()));
                app.exec("options.set", json!({"midi_inputs": ["Keys", "Pads"]}));
                follow(&mut app);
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
            let mut app = LoopcraftApp::new(loopcraft_engine::Session::default());
            app.attach_midi_input(Box::new(ports.clone()));
            app.exec("options.set", json!({"midi_inputs": ["Keys"]}));
            follow(&mut app);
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
        let ports = Ports::default();
        let mut app = LoopcraftApp::new(loopcraft_engine::Session::default());
        app.attach_midi_input(Box::new(ports.clone()));
        let play = |app: &mut LoopcraftApp, port, message| {
            ports.sent.borrow_mut().push((port, message));
            app.midi_input();
        };
        let voices = |app: &LoopcraftApp| app.session.with_renderer(|r| r.voice_count());
        let notes = |app: &LoopcraftApp| app.session.project.patterns[0].notes.values().flatten().map(|n| (n.key, n.start, n.len, n.vel)).collect::<Vec<_>>();
        app.exec("options.set", json!({"midi_inputs": ["Keys", "Pads"]}));
        app.exec("options.velocity", json!({"port": "Pads", "curve": "fixed", "amount": 1.0}));
        follow(&mut app);
        start_take(&mut app);

        // The pedal (on any port) holds a key let go until it lifts, and the note is recorded that long.
        play(&mut app, "Pads", [0x90, 60, 10]);
        play(&mut app, "Keys", [0xB0, 64, 127]);
        app.transport.tick = 24.0;
        play(&mut app, "Pads", [0x80, 60, 0]);
        assert_eq!((voices(&app), app.held.len(), notes(&app).len()), (1, 1, 0), "still sounding");
        // A key struck again under the pedal ends the note it held and starts over; the typing keyboard is held too.
        app.transport.tick = 48.0;
        play(&mut app, "Pads", [0x90, 60, 127]);
        app.play(62, true, None);
        app.play(62, false, None);
        play(&mut app, "Pads", [0x80, 60, 0]);
        assert_eq!(notes(&app), [(60, 0, 48, 1.0)], "fixed at full, as Pads has it, though struck softly");
        assert_eq!(app.held.len(), 2);
        app.transport.tick = 96.0;
        play(&mut app, "Keys", [0xB0, 64, 0]);
        assert!(app.held.is_empty() && app.sustained.is_empty());
        let mut written = notes(&app);
        written.sort_by_key(|n| n.0);
        assert_eq!(
            written,
            [(60, 0, 48, 1.0), (60, 48, 48, 1.0), (62, 48, 48, 0.78)],
            "Pads plays at full velocity; the typing keyboard leaves it to the engine"
        );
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
    fn a_keyboard_bound_to_a_channel_plays_it_while_another_has_focus() {
        let dir = sandbox("midi-bound");
        std::fs::create_dir_all(&dir).unwrap();
        let ports = Ports::default();
        let mut app = LoopcraftApp::new(loopcraft_engine::Session::default());
        app.attach_midi_input(Box::new(ports.clone()));
        let play = |app: &mut LoopcraftApp, port, message| {
            ports.sent.borrow_mut().push((port, message));
            app.midi_input();
        };
        let notes = |app: &LoopcraftApp, channel: usize| {
            let id = app.session.project.channels[channel].id;
            app.session.project.patterns[0].notes.get(&id).into_iter().flatten().map(|n| (n.key, n.start, n.len)).collect::<Vec<_>>()
        };
        app.exec("options.set", json!({"midi_inputs": ["Keys", "Pads"]}));
        follow(&mut app);
        // Keys (on MIDI channel 2 only) is bound to the bass, row 1; the piano, row 3, has focus.
        let (bass, piano) = (1, 3);
        app.exec("channel.input", json!({"channel": bass, "port": "Keys", "midiChannel": 2}));
        app.exec("channel.select", json!({"channel": piano}));
        start_take(&mut app);

        // The same key on both keyboards, and on Keys' other MIDI channel: each ends on its own release.
        play(&mut app, "Keys", [0x91, 60, 100]);
        play(&mut app, "Pads", [0x90, 60, 100]);
        app.transport.tick = 24.0;
        play(&mut app, "Keys", [0x81, 60, 0]);
        assert_eq!((app.held.len(), notes(&app, bass)), (1, vec![(60, 0, 24)]));
        app.transport.tick = 48.0;
        play(&mut app, "Keys", [0x90, 62, 100]);
        app.transport.tick = 72.0;
        play(&mut app, "Pads", [0x80, 60, 0]);
        play(&mut app, "Keys", [0x80, 62, 0]);
        assert!(app.held.is_empty());
        assert_eq!((notes(&app, bass), notes(&app, piano)), (vec![(60, 0, 24)], vec![(60, 0, 72), (62, 48, 24)]));

        // The binding is kept in the project file.
        let path = dir.join("bound.loopproj").to_string_lossy().into_owned();
        assert!(app.exec("file.save", json!({"path": path})).is_some(), "{}", app.status);
        app.exec("channel.input", json!({"channel": bass, "port": ""}));
        assert!(app.exec("file.open", json!({"path": path})).is_some(), "{}", app.status);
        assert_eq!(app.session.project.input_channels("Keys", 1), [bass]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn layered_midi_keys_keep_their_instruments_and_release_independently() {
        let dir = sandbox("midi-layers");
        let ports = Ports::default();
        let mut app = LoopcraftApp::new(loopcraft_engine::Session::default());
        app.attach_midi_input(Box::new(ports.clone()));
        app.exec("options.set", json!({"midi_inputs": ["Keys"]}));
        follow(&mut app);
        let play = |app: &mut LoopcraftApp, tick, status| {
            app.transport.tick = tick;
            ports.sent.borrow_mut().push(("Keys", [status, 60, 100]));
            app.midi_input();
        };
        for _ in 0..2 {
            app.exec("channel.add", json!({"kind": "triple-osc", "at": 0}));
        }
        let (bass, layer) = (app.session.project.channels[0].id, app.session.project.channels[1].id);
        app.exec("channel.input", json!({"channel": 0, "port": "Keys"}));
        app.exec("channel.input", json!({"channel": 1, "port": "Keys", "midiChannel": 1}));
        app.exec("channel.select", json!({"channel": 3}));
        start_take(&mut app);
        play(&mut app, 0.0, 0x90);
        assert_eq!(app.session.with_renderer(|r| r.voice_count()), 2);
        play(&mut app, 24.0, 0x91);
        assert_eq!(app.held.len(), 3);

        app.exec("channel.input", json!({"channel": 0, "port": ""}));
        app.exec("channel.moveDown", json!({"channel": 0}));
        play(&mut app, 36.0, 0xA0);
        // The log groups consecutive pressure commands and keeps the final destination.
        let pressure = app.session.log().back().unwrap();
        assert_eq!((pressure.command.as_str(), pressure.count), ("channel.pressure", 2));
        let params: Value = serde_json::from_str(&pressure.params).unwrap();
        assert_eq!((&params["channel"], &params["key"]), (&json!(0), &json!(60)));
        play(&mut app, 48.0, 0x80);
        assert_eq!(app.held.len(), 1);
        app.session.with_renderer(|r| {
            for _ in 0..200 {
                r.render(&mut [0.0; 512]);
            }
            assert_eq!(r.voice_count(), 1, "the second MIDI channel still sounds");
        });
        play(&mut app, 96.0, 0x81);
        assert!(app.held.is_empty());

        let recorded = &app.session.project.patterns[0].notes;
        let times = |id| recorded[&id].iter().map(|n| (n.start, n.len)).collect::<Vec<_>>();
        assert_eq!(times(bass), [(0, 48), (24, 72)]);
        assert_eq!(times(layer), [(0, 48)]);
        assert_eq!(recorded.len(), 2);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_custom_velocity_curve_shapes_the_notes_recorded_and_outlives_a_restart() {
        let dir = sandbox("midi-curve");
        let ports = Ports::default();
        let mut app = LoopcraftApp::new(loopcraft_engine::Session::default());
        app.attach_midi_input(Box::new(ports.clone()));
        let play = |app: &mut LoopcraftApp, message| {
            ports.sent.borrow_mut().push(("Keys", message));
            app.midi_input();
        };
        let notes = |app: &LoopcraftApp| app.session.project.patterns[0].notes.values().flatten().map(|n| (n.key, n.start, n.len, n.vel)).collect::<Vec<_>>();
        app.exec("options.set", json!({"midi_inputs": ["Keys"]}));
        app.exec("options.velocity", json!({"port": "Keys", "points": [[32, 48], [96, 88]]}));
        follow(&mut app);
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
    fn program_dial_shows_the_program_that_will_be_sent_on_release() {
        use egui::accesskit::Role;
        use egui_kittest::kittest::Queryable;
        let mut rig = crate::rig::Rig::with(loopcraft_engine::Session::default(), 1.0 / 60.0);
        rig.run("options.midi", json!({}));
        let from = rig.rect("settings.midi.program").center();
        let to = from - vec2(0.0, 15.0);
        let button = |pos, pressed| Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed, modifiers: Modifiers::NONE };
        rig.h.input_mut().events.extend([Event::PointerMoved(from), button(from, true)]);
        rig.frames(2);
        rig.h.input_mut().events.push(Event::PointerMoved(to));
        rig.frames(2);
        let shown = rig.h.get_by_role_and_label(Role::SpinButton, "Program").value().unwrap();
        rig.h.input_mut().events.push(button(to, false));
        rig.frames(2);
        let program = rig.app().session.controllers.program.program;
        assert!(program > 0);
        assert_eq!(shown, format!("Program {}", program + 1));

        // From off (-1), a fine drag of 15 pixels lands at -0.25, which sends bank 0.
        let from = rig.rect("settings.midi.msb").center();
        let to = from - vec2(0.0, 15.0);
        rig.h.input_mut().events.extend([Event::PointerMoved(from), button(from, true)]);
        rig.frames(2);
        rig.h.input_mut().events.extend([Event::ModifiersChanged(Modifiers::SHIFT), Event::PointerMoved(to)]);
        rig.frames(2);
        let shown = rig.h.get_by_role_and_label(Role::SpinButton, "Bank MSB").value().unwrap();
        rig.h.input_mut().events.push(button(to, false));
        rig.frames(2);
        assert_eq!(rig.app().session.controllers.program.msb, Some(0));
        assert_eq!(shown, "Bank MSB 0");
    }

    #[test]
    fn a_custom_velocity_curve_is_shaped_with_points_on_the_midi_tab() {
        use crate::rig::Rig;
        use egui::accesskit::Role;
        use egui_kittest::kittest::{NodeT, Queryable};
        let dir = sandbox("midi-curve-editor");
        let ports = Ports::default();
        let hosted = ports.clone();
        let mut rig = Rig::hosted(loopcraft_engine::Session::default(), 1.0 / 60.0, move |mut app| {
            app.attach_midi_input(Box::new(hosted));
            app
        });
        rig.run("options.set", json!({"midi_inputs": ["Keys", "Pads"]}));
        rig.run("options.midi", json!({}));
        assert!(!rig.has("settings.midi.curve"), "closed until a curve is custom");
        rig.click("settings.midi.0.curve");
        rig.click("settings.midi.0.curve.4");
        assert_eq!(prefs::velocity_of("Keys").curve, prefs::VelocityCurve::Custom);

        ports.sent.borrow_mut().push(("Keys", [0xb0, 74, 64]));
        rig.frames(3);
        let message = rig.h.get_by(|node| node.role() == Role::Label && node.value().as_deref() == Some("Keys   Ch 1   CC 74 = 64"));
        assert!(message.rect().is_positive() && rig.rect("settings.midi.monitor").contains_rect(message.rect()));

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
        let ports = Ports::default();
        let mut app = LoopcraftApp::new(loopcraft_engine::Session::default());
        app.attach_midi_input(Box::new(ports.clone()));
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
        follow(&mut app);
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
        assert_eq!((app.held.len(), app.sustained.iter().map(|s| (s.0, s.2.clone())).collect::<Vec<_>>()), (1, vec![(69, Some(("Keys".into(), 0)))]));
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
        assert_eq!(
            (app.pedal.as_slice(), app.sustained.iter().map(|s| (s.0, s.2.clone())).collect::<Vec<_>>(), app.bent),
            (&[1][..], vec![(62, Some(("Keys".into(), 0)))], Some((ch, 1)))
        );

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
        assert_eq!(
            (app.pedal.as_slice(), app.sustained.iter().map(|s| (s.0, s.2.clone())).collect::<Vec<_>>()),
            (&[0][..], vec![(62, Some(("Keys".into(), 0)))])
        );
        play(&mut app, [0xB0, 64, 0]);
        play(&mut app, [0xE1, 0, 0x40]);
        assert!(app.pedal.is_empty() && app.sustained.is_empty() && app.held.is_empty() && app.bent.is_none());

        // A parameter that waited but has left the project links nothing: the pedal it took still holds.
        let gone = serde_json::from_value(json!({"type": "channel-pan", "channel": 99})).unwrap_or(loopcraft_project::Target::Tempo);
        app.session.controllers.learning.push_back(loopcraft_engine::controllers::Waiting { target: gone, global: false });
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

    #[test]
    fn the_wheel_and_a_linked_mod_wheel_played_into_a_recording_song_write_their_curves() {
        use loopcraft_project::Target;
        let dir = sandbox("midi-wheels");
        let ports = Ports::default();
        let mut app = LoopcraftApp::new(loopcraft_engine::Session::default());
        app.attach_midi_input(Box::new(ports.clone()));
        let play = |app: &mut LoopcraftApp, message| {
            ports.sent.borrow_mut().push(("Keys", message));
            app.midi_input();
        };
        let hz = |app: &LoopcraftApp| {
            app.session.with_renderer(|r| {
                let mut out = vec![0.0; 44032];
                out.chunks_mut(512).for_each(|block| r.render(block));
                let left: Vec<f32> = out.iter().step_by(2).skip(2205).copied().collect();
                left.windows(2).filter(|w| w[0] < 0.0 && w[1] >= 0.0).count() as f32 * r.sample_rate() / left.len() as f32
            })
        };
        let near = |hz: f32, want: f32| (hz / want - 1.0).abs() < 0.03;
        // The level of `target`'s curve where the song is now.
        let curve = |app: &LoopcraftApp, target: &Target| {
            let at = app.session.with_renderer(|r| r.pos_ticks()).floor();
            app.session.project.automation.iter().find(|a| a.target == *target).and_then(|a| a.curve_at(at))
        };
        app.exec("options.set", json!({"midi_inputs": ["Keys"]}));
        follow(&mut app);
        app.exec("channel.add", json!({"kind": "fm"}));
        let ch = app.session.channel;
        let id = app.session.project.channels[ch].id;
        app.exec("channel.param", json!({"param": "amount", "value": 0.0}));
        app.exec("channel.settings", json!({"bend_range": 12}));
        // An empty pattern over the song, which plays with Record armed and automation recorded.
        app.exec("pattern.add", json!({}));
        app.exec("playlist.addClip", json!({"pattern": app.session.pattern, "track": 0, "start": 0}));
        app.exec("playlist.setClip", json!({"clip": 0, "len": 16 * 384}));
        app.exec("transport.mode", json!({"mode": "song"}));
        app.exec("options.recordAutomation", json!({"on": true}));
        app.exec("options.midiRemote", json!({"on": true}));
        app.exec("controller.link", json!({"target": {"type": "channel-volume", "channel": id}, "cc": 1}));
        app.exec("transport.record", json!({"on": true}));
        app.exec("transport.play", json!({}));

        play(&mut app, [0x90, 69, 127]);
        assert!(near(hz(&app), 440.0), "{}", hz(&app));
        // All the way up: the 12 semitones are written into the channel's pitch curve (48 either
        // way), and heard once, through it, not twice.
        play(&mut app, [0xE0, 0x7F, 0x7F]);
        let pitch = Target::ChannelPitch { channel: id };
        assert!(curve(&app, &pitch).is_some_and(|level| (level - 0.625).abs() < 1e-3), "{:?}", curve(&app, &pitch));
        assert!(near(hz(&app), 880.0), "{}", hz(&app));
        play(&mut app, [0xE0, 0, 0x40]);
        assert!(curve(&app, &pitch).is_some_and(|level| (level - 0.5).abs() < 1e-3), "back to the middle");
        assert!(near(hz(&app), 440.0), "{}", hz(&app));
        // The mod wheel, linked to the channel's volume, writes that curve.
        play(&mut app, [0xB0, 1, 0]);
        let volume = Target::ChannelVolume { channel: id };
        assert_eq!((curve(&app, &volume), app.session.project.channels[ch].volume), (Some(0.0), 0.0));
        play(&mut app, [0xB0, 1, 127]);
        assert_eq!(curve(&app, &volume), Some(1.0));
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
        let calls = Rc::new(RefCell::new(Vec::new()));
        let mut app = LoopcraftApp::new(loopcraft_engine::Session::default());

        // Without a host nothing saved is applied, but a change still is.
        follow(&mut app);
        app.exec("options.set", json!({"autosave_secs": 60, "theme": "dark"}));
        follow(&mut app);
        assert_eq!((app.settings.autosave_secs, &app.settings.opened), (60.0, &None));

        // A host gets the saved settings on the first frame, then only what changes the audio.
        app = LoopcraftApp::new(loopcraft_engine::Session::default());
        app.attach_audio_settings(Box::new(Host(calls.clone())));
        assert_eq!(app.session.view.theme, Theme::Dark, "the saved theme is back");
        follow(&mut app);
        follow(&mut app);
        app.exec("options.set", json!({"metronome": true}));
        follow(&mut app);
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
        follow(&mut app);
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
        follow(&mut app);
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
                Err("follow must use non-blocking start_apply".into())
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
        let pending = Rc::new(RefCell::new(None));
        let starts = Rc::new(RefCell::new(0));
        let mut app = LoopcraftApp::new(loopcraft_engine::Session::default());
        app.attach_audio_settings(Box::new(AsyncHost { pending: pending.clone(), starts: starts.clone() }));

        // The first follow starts opening without blocking and leaves `opening` set.
        follow(&mut app);
        assert_eq!((*starts.borrow(), app.settings.opening, &app.settings.opened), (1, true, &None));

        // While the Audio tab is open and the output still opening, following again neither
        // restarts the open nor overwrites its state.
        app.session.view.settings = Some(Tab::Audio);
        follow(&mut app);
        follow(&mut app);
        assert_eq!((*starts.borrow(), app.settings.opening, &app.settings.opened), (1, true, &None));

        // Once the background open finishes, poll delivers the outcome even without a prefs change.
        *pending.borrow_mut() = Some(Ok("Speakers\n48000 Hz, 2 ch".into()));
        follow(&mut app);
        assert!(!app.settings.opening);
        assert_eq!(app.settings.opened, Some(Ok("Speakers\n48000 Hz, 2 ch".into())));

        // A failed background open sets the status message too.
        app.exec("options.set", json!({"output_device": "gone"}));
        follow(&mut app);
        assert_eq!((*starts.borrow(), app.settings.opening, &app.settings.opened), (2, true, &None));
        *pending.borrow_mut() = Some(Err("audio server busy".into()));
        follow(&mut app);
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
        let queue = Rc::new(RefCell::new(Vec::new()));
        let mut app = LoopcraftApp::new(loopcraft_engine::Session::default());
        app.attach_audio_settings(Box::new(Keeper(queue.clone())));
        let deliver = |app: &mut LoopcraftApp, outcomes: &[Result<&str, &str>]| {
            queue.borrow_mut().extend(outcomes.iter().map(|o| o.map(str::to_string).map_err(str::to_string)));
            follow(app);
        };
        let down = Err("Host is down");

        // Nothing to open at start (the sound server is not up): said.
        follow(&mut app);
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
        follow(&mut app);
        assert_eq!(app.status, "Saved");

        // It stops while playing and comes back on its own, between two frames: both are seen.
        deliver(&mut app, &[Err("the output stopped; opening it again"), Ok("Speakers")]);
        assert_eq!(app.status, "Audio output back: Speakers");

        // A change of settings that fails as the host failed before is said all the same.
        deliver(&mut app, &[down]);
        app.status = "Saved".into();
        app.exec("options.set", json!({"buffer_size": 512}));
        follow(&mut app);
        deliver(&mut app, &[down]);
        assert_eq!(app.status, "No audio: Host is down");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_combination_bound_to_nothing_runs_nothing_though_it_holds_a_shortcut() {
        let dir = sandbox("unbound-keys");
        use crate::tests_journeys::chord;
        let mut rig = Rig::with(loopcraft_engine::Session::default(), 0.01);
        rig.run("transport.tempo", json!({"bpm": 150}));
        // Redo moved to Ctrl+Y: Ctrl+Shift+Z is no one's now, and is not Undo's Ctrl+Z either.
        rig.run("options.shortcut", json!({"command": "edit.redo", "shortcut": "Ctrl+Y"}));
        chord(&mut rig, "ctrl+shift", "Z");
        // Nor is Ctrl+Alt+Z, which nothing ever had.
        chord(&mut rig, "ctrl+alt", "Z");
        assert_eq!(rig.app().session.project.tempo, 150.0, "an undo the user never asked for");
        // Shift+F5 is not the playlist's F5.
        rig.run("view.playlist", json!({"open": false}));
        let closed = serde_json::to_value(&rig.app().session.view).ok();
        chord(&mut rig, "shift", "F5");
        assert_eq!(serde_json::to_value(&rig.app().session.view).ok(), closed);
        // The keys themselves still run their commands, with Ctrl and without.
        chord(&mut rig, "ctrl", "Z");
        assert_ne!(rig.app().session.project.tempo, 150.0);
        chord(&mut rig, "", "F5");
        assert_ne!(serde_json::to_value(&rig.app().session.view).ok(), closed);
        // Shift counts with Minus too: Undo on Ctrl+Shift+Minus leaves Ctrl+Minus unbound.
        rig.run("transport.tempo", json!({"bpm": 150}));
        rig.run("options.shortcut", json!({"command": "edit.undo", "shortcut": "Ctrl+Shift+Minus"}));
        chord(&mut rig, "ctrl", "Minus");
        assert_eq!(rig.app().session.project.tempo, 150.0, "Ctrl+Minus is bound to nothing");
        chord(&mut rig, "ctrl+shift", "Minus");
        assert_ne!(rig.app().session.project.tempo, 150.0);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
