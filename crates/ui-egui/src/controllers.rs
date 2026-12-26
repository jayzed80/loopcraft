//! Controllers: the Remote control window (which hardware controller moves which parameter), the
//! Touch controller window (an on-screen keyboard and pads), what the MIDI inputs' controllers and
//! clock do, and what goes to the MIDI output port.
//!
//! What is linked, what waits for a controller and which switches are on is the engine's to say
//! (`loopcraft_engine::controllers`, `controllers` in `engine.inspect`); here is only what the
//! frontend has to remember from one frame to the next.

use craft::audio::ui::pads::{Pad, PadEvent, PadGrid, PadLayout, PadOrder, PadSlide, pad_key};
use craft::audio::ui::piano_keys::{KeyEdge, PianoKeys, PianoKeysAxis};
use craft::behavior::{DisplayOrder, ItemSource, keyed};
use craft::theme::Size;
use craft::theme::variant::Tone;
use craft::ui::buttons::{Button, ButtonOutput};
use craft::ui::choice::{Switch, SwitchLook};
use craft::ui::contract::{Bind, CollectionEvent, Entry, Pad as Inset, Politeness, Props, SelectMode, Show, ShowCollection, ShowContainer, Sizing, ThemeScope};
use craft::ui::display::Text;
use craft::ui::layout_components::{Row, Stack};
use craft::ui::list::{List, ListRow};
use craft::ui::notices::{Notice, NoticeIcon, NoticeLayout};
use craft::ui::pickers::Select;
use craft::ui::style::SurfaceKind;
use egui::Ui;
use loopcraft_engine::controllers::{Controllers, GlobalLink, Learn, Switches, linked, relink, relink_global, resolve, source_name, target_name};
use loopcraft_engine::pianoroll::InputSource;
use loopcraft_engine::prefs;
use loopcraft_midi::sync::{Cue, Follower, Rate, SyncMessage};
use loopcraft_project::{ControllerLink, Mapping, Project, ROOT_KEY};
use serde_json::json;

use crate::midi::MidiControl;
use crate::{LoopcraftApp, piano};

/// The touch controller: a 4×4 grid of pads beside two octaves of keys, both from C5 up.
const PADS: u8 = 16;
/// Pads per row of the touch controller.
const PAD_COLUMNS: usize = 4;
/// The keys of the touch controller: two octaves.
const KEYS: u8 = 24;
/// The softest a key or pad plays, pressed at its very top; its foot plays full.
const SOFTEST: f32 = 0.3;

#[derive(Default)]
pub(crate) struct State {
    /// The key or pad the pointer holds on the touch controller.
    touch: Option<u8>,
    /// How many parameters waited for a controller last frame.
    waiting: usize,
    /// The link Accept would have made last frame.
    detected: Option<ControllerLink>,
    /// The tempo of an external clock, from when its clocks came.
    follower: Follower,
}

impl LoopcraftApp {
    /// Send queued changes before playback sends new notes, even when the window is hidden. A
    /// change for a port other than the selected one goes there beside it, so the playback port
    /// keeps its notes and sync.
    pub(crate) fn send_program_changes(&mut self) {
        if self.session.controllers.outbox.is_empty() {
            return;
        }
        let selected = self.session.prefs().midi_output_port;
        crate::settings::apply_midi_output(self, &selected);
        for (port, change) in std::mem::take(&mut self.session.controllers.outbox) {
            if port != selected {
                if let Err(e) = self.settings.midi_send_to(&port, &change.messages()) {
                    self.status = format!("MIDI output: {e}");
                }
            } else if self.session.controllers.available_output.as_ref() == Some(&port) {
                for message in change.messages() {
                    self.settings.midi_send(&message);
                }
            }
        }
    }

    /// MIDI output, once a frame. With Options ▸ Enable MIDI output the notes the playing pattern
    /// or song starts and ends, each channel on the MIDI channel of its place in the rack, and with
    /// Enable MIDI master sync start, continue, stop, the song position and the clock (24 to the
    /// quarter note) are the renderer's to send: it notes each at the frame it falls on
    /// (`loopcraft_audio::midiout`), and the desktop app's audio callback hands them to its MIDI
    /// output with the time that frame is heard (the app's `midi_out::timed`). Here the
    /// renderer is told what is switched on, and what no audio callback took (no audio device, a
    /// headless run) goes out now. The output host is told where the transport is ([`Cue`]) for
    /// the time code, which it times on a clock of its own. `now` is the frame's time, in seconds.
    pub(crate) fn midi_output(&mut self, now: f64) {
        let Switches { midi_output, midi_sync, midi_timecode, timecode_fps, .. } = self.session.controllers.switches;
        let (rolling, tick) = (self.rolling(), self.transport.tick);
        let session = &self.session;
        let project = &session.project;
        // As the renderer loops: the loop region in song mode when one is set, else the whole pattern or song.
        let whole = if session.song_mode { project.song_len() } else { project.pattern_len(session.pattern) };
        let (start, end) = session.loop_range.filter(|(start, end)| session.song_mode && end > start).unwrap_or((0, whole));
        let timecode = midi_timecode.then(|| Rate::of(timecode_fps));
        let wrap = Some((f64::from(start), f64::from(end)));
        let bpm = f64::from(project.tempo) * if session.half_speed_active() { 0.5 } else { 1.0 };
        self.settings.midi_cue(Cue { clock: false, timecode, rolling, tick, bpm, wrap });
        let patched = self.session.controllers.outbox.is_empty();
        self.session.with_renderer(|r| {
            r.set_midi_out(midi_output, midi_sync);
            // The patches the notes waited for went out before this ([`Self::send_program_changes`]).
            if patched {
                r.midi_patched();
            }
        });
        self.send_unheard(now);
    }

    /// What the renderer noted for the MIDI output and no audio callback took goes to the open
    /// port, once what the callbacks took before has gone: a note off or stop never passes the
    /// note on or start it is for. (Sent under the hold of the renderer, as a callback hands its
    /// own over: one that starts again meanwhile comes after. While callbacks run, nothing is sent here.)
    fn send_unheard(&mut self, now: f64) {
        if self.settings.midi_waiting() {
            // Callbacks still count as seen meanwhile, so the wait after the last one is not started again.
            self.session.with_renderer(|r| r.watch_midi_drains(now));
            return;
        }
        let settings = &mut self.settings;
        self.session.with_renderer(|r| r.drain_midi_unheard(now, |o| settings.midi_send(o.message())));
    }

    /// Before another port opens: the notes that sound on the open one end there, and what
    /// follows its clock stops. (With an audio callback sending them, the output itself lets go
    /// of what it sounds, and stops, as its port closes.)
    pub(crate) fn release_midi_notes(&mut self) {
        self.session.with_renderer(|r| {
            r.end_midi_notes();
            r.restart_midi_sync();
        });
        self.send_unheard(self.now);
    }
}

/// The controllers that moved on the MIDI inputs this frame, each where it stands by now: with
/// remote control on, a linked one moves its parameter, and one that was waited for is linked.
pub(crate) fn moved(app: &mut LoopcraftApp, controls: &[MidiControl]) {
    if !app.session.controllers.switches.midi_remote {
        return;
    }
    for control in controls {
        app.exec("controller.input", json!({"channel": control.channel, "cc": control.cc, "value": control.value}));
    }
}

/// Which controllers of one poll of the MIDI inputs remote control takes. The engine's learning
/// runs on copies of its queue and links, message by message as [`moved`] hands them to
/// `controller.input`, so a link learned or replaced earlier in the poll counts. Taken, the pitch
/// wheel and the sustain pedal move what they are linked to instead of bending or holding the notes.
pub(crate) struct Routing {
    controllers: Controllers,
    links: Vec<ControllerLink>,
    global: Vec<GlobalLink>,
    /// How many parameters the poll has learned, or controllers it has detected, so far: the
    /// links and the detection only change when it grows.
    pub(crate) learned: usize,
}

/// What `controller.input` does with one message, as [`Routing::route`] works it out.
pub(crate) struct Route {
    /// It goes to the engine: it moves a link, or a parameter waiting for a controller is learned
    /// from it (even one that is then not linked), or detects it (with auto accept off).
    pub(crate) sent: bool,
    /// Its source has a link, so the wheel and pedal do not also bend or hold notes.
    pub(crate) linked: bool,
    /// The source is waiting for confirmation, including repeat messages from the same control.
    pub(crate) detection_only: bool,
}

impl Routing {
    pub(crate) fn new(app: &LoopcraftApp) -> Self {
        Routing { controllers: app.session.controllers.clone(), links: app.session.project.controllers.clone(), global: prefs::global_links(), learned: 0 }
    }

    /// What `controller.input` does with `control`, after the messages routed before it.
    pub(crate) fn route(&mut self, project: &Project, control: &MidiControl) -> Route {
        let source = (control.channel, control.cc);
        if !self.controllers.switches.midi_remote {
            return Route { sent: false, linked: false, detection_only: false };
        }
        let (waiting, detected) = (self.controllers.learning.len(), self.controllers.detected());
        let outcome = self.controllers.learn(project, source);
        let detection_only = matches!(outcome, Learn::Detected);
        if let Learn::Link(link, global) = outcome {
            // A link the engine refuses (too many) is refused here too.
            let _ = if global { relink_global(&mut self.global, GlobalLink::new(project, link)) } else { relink(&mut self.links, link) };
        }
        let learned = waiting != self.controllers.learning.len() || detected != self.controllers.detected();
        self.learned += usize::from(learned);
        let linked = resolve(project, &self.links, &self.global, source).is_some();
        Route { sent: learned || (linked && !detection_only), linked, detection_only }
    }
}

/// What an external clock sent: with Follow external MIDI clock on the transport starts, stops and
/// moves where it says, and takes the tempo worked out from when its clocks came.
pub(crate) fn clocked(app: &mut LoopcraftApp, message: SyncMessage, micros: u64) {
    if !app.session.controllers.switches.midi_clock_in {
        // Switched on again, the tempo is worked out afresh and answered.
        app.controllers.follower = Follower::default();
        return;
    }
    let follow = match message {
        SyncMessage::Clock => match app.controllers.follower.clock(micros) {
            Some(bpm) => json!({"message": "tempo", "bpm": bpm}),
            None => return,
        },
        SyncMessage::Start => json!({"message": "start"}),
        SyncMessage::Continue => json!({"message": "continue"}),
        SyncMessage::Stop => json!({"message": "stop"}),
        SyncMessage::Position(sixteenths) => json!({"message": "position", "sixteenths": sixteenths}),
    };
    app.exec("controller.clock", follow);
}

/// Says in the hint bar what the controllers are waited for, and what the one that came now moves.
fn announce(app: &mut LoopcraftApp) {
    let session = &app.session;
    let waiting = session.controllers.learning.len();
    let before = std::mem::replace(&mut app.controllers.waiting, waiting);
    if waiting > before
        && let Some(next) = session.controllers.learning.front()
    {
        let every = if next.global { " in every project" } else { "" };
        app.notice = format!("Move a knob or slider on your controller to link it to {}{every}", target_name(session, &next.target));
    } else if waiting < before
        && let Some((channel, cc)) = session.controllers.learned()
        && let Some(link) = linked(&session.project, (channel, cc))
    {
        app.notice = format!("{} now moves {}", source_name(&link), target_name(session, &link.target));
    }
    // With auto accept off: the Remote control window opens on what was detected, to accept it.
    let detected = session.controllers.detected();
    if detected != app.controllers.detected {
        if let Some(link) = &detected {
            let notice = format!("{} detected for {}: accept or cancel it in Remote control", source_name(link), target_name(session, &link.target));
            if !app.session.view.remote_control {
                app.exec("view.remoteControl", json!({"open": true}));
            }
            app.notice = notice;
        }
        app.controllers.detected = detected;
    }
}

/// The per-frame non-UI work: announcements, and the release of the note the touch controller holds when its
/// window is closed (a closed body is not drawn, so no release event reaches it).
pub(crate) fn follow(app: &mut LoopcraftApp) {
    announce(app);
    if !app.session.view.touch_controller
        && let Some(old) = app.controllers.touch.take()
    {
        app.input_key(InputSource::Touch, old, false, None);
    }
}

/// A controller row has a position within its own scope, independent of the section heading.
struct RemoteLink {
    index: usize,
    global: bool,
    source: String,
    target: String,
    picker: String,
    mapping: Mapping,
}

/// Project links, then the optional global heading and links. Keyboard navigation skips the heading.
struct RemoteRows(Vec<Option<RemoteLink>>);

impl DisplayOrder<(usize, egui::IdSalt)> for RemoteRows {
    fn len(&self) -> usize {
        self.0.len()
    }

    fn key(&self, at: usize) -> (usize, egui::IdSalt) {
        // Hosted fields inherit the row identity. A relearned link may have the same index
        // but a different scope, source or target. Close the old picker in that case.
        let key = self.0.get(at).and_then(Option::as_ref).map(|row| row.picker.as_str());
        (at, egui::IdSalt::new(key))
    }

    fn is_section(&self, at: usize) -> bool {
        self.0.get(at).is_some_and(Option::is_none)
    }
}

impl ItemSource<(usize, egui::IdSalt)> for RemoteRows {}

/// The Remote control tool-window body: learning, switching and managing project and global links.
pub(crate) fn body_remote(app: &mut LoopcraftApp, ui: &mut Ui) {
    let session = &app.session;
    let (remote_on, multilink) = (session.controllers.switches.midi_remote, session.controllers.multilink);
    let global = prefs::global_links();
    let count = session.project.controllers.len() + global.len();
    let row = |index, global, link: &ControllerLink, target| {
        let prefix = if global { "remote.global" } else { "remote" };
        let picker = format!("{prefix}.{}.{}.{:?}.mapping", link.channel, link.cc, link.target);
        Some(RemoteLink { index, global, source: source_name(link), target, picker, mapping: link.mapping })
    };
    let mut links =
        RemoteRows(session.project.controllers.iter().enumerate().map(|(i, link)| row(i, false, link, target_name(session, &link.target))).collect());
    if !global.is_empty() {
        links.0.push(None);
        links.0.extend(global.iter().enumerate().map(|(i, link)| {
            let target = link.target(&session.project).map_or_else(|| "(gone)".into(), |target| target_name(session, target));
            row(i, true, &link.link, target)
        }));
    }
    let waiting = session.controllers.learning.len();
    let detected = session.controllers.detected();
    let (line, accent) = match session.controllers.learning.front() {
        Some(next) if detected.is_some() => {
            (format!("Detected: {} for {}", detected.as_ref().map(source_name).unwrap_or_default(), target_name(session, &next.target)), true)
        }
        Some(next) if waiting > 1 => (format!("Waiting for a controller: {} (and {} more)", target_name(session, &next.target), waiting - 1), true),
        Some(next) => (format!("Waiting for a controller: {}", target_name(session, &next.target)), true),
        None if count == 0 => ("Right-click a knob or fader and choose Link to controller…".to_string(), false),
        None if !remote_on => ("Remote control is off: the links below are not heard".to_string(), false),
        None => (format!("{} linked", if count == 1 { "1 controller".to_string() } else { format!("{count} controllers") }), false),
    };
    let switches = [
        ("remote.enabled", "options.midiRemote", "Remote control", remote_on, "Linked controllers move their parameters"),
        (
            "remote.multilink",
            "options.multilink",
            "Multilink",
            multilink,
            "While on, every control you tweak waits for a controller: move one for each, in the same order",
        ),
        (
            "remote.autoAccept",
            "options.midiAutoAccept",
            "Auto accept",
            session.controllers.switches.auto_accept,
            "Auto accept. Link the first controller you move immediately. Turn off to confirm each link.",
        ),
    ];

    // Each switch is a form lamp with its caption after it, sharing the row equally.
    let mut flipped = switches.map(|_| false);
    Row::new().fill_width().show(ui, |ui, _| {
        for (n, (key, _, caption, on, hint)) in switches.iter().enumerate() {
            Row::new().fill_width().show(ui, |ui, _| {
                let mut value = *on;
                Switch::new(Bind::bound(&mut value)).look(SwitchLook::FieldLamp).label(*caption).tooltip(*hint).automation_key(*key).show(ui);
                Text::new(*caption).show(ui);
                flipped[n] = value != *on;
            });
        }
    });
    for ((_, command, ..), flipped) in switches.iter().zip(flipped) {
        if flipped {
            app.exec(command, json!({}));
        }
    }

    let (mut accept, mut cancel) = (false, false);
    Row::new().fill_width().show(ui, |ui, _| {
        Notice::new(if accent { Tone::Accent } else { Tone::Neutral }, line.clone())
            .layout(NoticeLayout::Line)
            .icon(NoticeIcon::None)
            .announce(Politeness::Polite)
            .automation_key("remote.status")
            .sizing(Sizing::FillWidth)
            .show(ui);
        if detected.is_some() {
            accept = Button::new("Accept").automation_key("remote.accept").tooltip("Link the detected controller").show(ui).clicks > 0;
        }
        if waiting > 0 {
            cancel = Button::new("Cancel").automation_key("remote.cancel").tooltip("Stop waiting for a controller").show(ui).clicks > 0;
        }
    });
    if accept {
        app.exec("controller.learn", json!({"accept": true}));
    } else if cancel {
        app.exec("controller.learn", json!({"cancel": true}));
    }

    let choices: Vec<_> = Mapping::ALL.into_iter().enumerate().map(|(i, m)| Entry::new(m, m.label()).key(i.to_string())).collect();
    let look = crate::widgets::form_choice(ui);
    let command = std::cell::Cell::new(None);
    let command = &command;
    List::new("Links")
        .tooltip("The parameters linked to a controller")
        .automation_key("remote.list")
        .select(SelectMode::None)
        .sizing(Sizing::Content)
        .show_items(ui, &links, &mut |&(n, _), _| {
            let Some(row) = links.0.get(n).and_then(Option::as_ref) else {
                return ListRow::new("Global: in every project").section_heading();
            };
            let (index, global, mapping) = (row.index, row.global, row.mapping);
            let id = if global { format!("remote.global.{index}") } else { format!("remote.{index}") };
            let picker = Select::new(format!("Mapping for {}", row.target), Bind::given(mapping), &choices)
                .id_salt(row.picker.as_str())
                .look(look)
                .sizing(Sizing::Content)
                .tooltip("How the controller moves the parameter")
                .automation_key(row.picker.clone());
            let (caption, hint) = if global { ("Project", "Make this link this project's own") } else { ("Global", "Make this link work in every project") };
            ListRow::new(row.target.clone())
                .detail(row.source.clone())
                .tooltip("A parameter linked to a controller, and the controller that moves it")
                .automation_key(id.clone())
                .trailing_field(picker, move |out| {
                    if let Some(value) = out.value().copied().filter(|v| *v != mapping) {
                        command.set(Some(("controller.set", json!({"link": index, "mapping": value, "global": global}))));
                    }
                })
                .trailing_field(Button::new(caption).automation_key(format!("{id}.global")).tooltip(hint), move |out: ButtonOutput| {
                    if out.clicks > 0 {
                        command.set(Some(("controller.global", json!({"link": index, "global": !global}))));
                    }
                })
                .trailing_field(Button::new("Remove").automation_key(format!("{id}.remove")).tooltip("Remove this link"), move |out: ButtonOutput| {
                    if out.clicks > 0 {
                        command.set(Some(("controller.unlink", json!({"link": index, "global": global}))));
                    }
                })
        });
    if let Some((name, params)) = command.take() {
        app.exec(name, params);
    }
}

/// Plays `note` from the touch controller: one pointer, one note, so the note held before it ends first.
pub(crate) fn touch_strike(app: &mut LoopcraftApp, note: u8, vel: f32) {
    if let Some(old) = app.controllers.touch.replace(note) {
        app.input_key(InputSource::Touch, old, false, None);
    }
    app.input_key(InputSource::Touch, note, true, Some(vel));
}

/// Ends `note` of the touch controller, when it is the one held.
fn touch_release(app: &mut LoopcraftApp, note: u8) {
    if app.controllers.touch == Some(note) {
        app.controllers.touch = None;
        app.input_key(InputSource::Touch, note, false, None);
    }
}

/// The Touch controller tool-window body: sixteen pads, the lowest note bottom left, beside two octaves of keys, both
/// from C5 up. A press plays the note on the selected channel, harder the lower it lands on a pad and the further
/// along a key, until the pointer lets go.
pub(crate) fn body_touch(app: &mut LoopcraftApp, ui: &mut Ui) {
    let notes: Vec<u8> = (ROOT_KEY..ROOT_KEY + PADS).collect();
    let sounding: Vec<u8> = app.held.iter().map(|held| held.0).chain(app.controllers.touch).collect();
    // Give the playing surface finger-sized targets without changing the density of the tool window.
    let (pads, keys) = Stack::new()
        .theme(ThemeScope::new().density(Size::Comfortable))
        .surface(SurfaceKind::Sunken)
        .pad(Inset::Control)
        .show(ui, |ui, _| {
            Row::new()
                .show(ui, |ui, _| {
                    let mut slide = PadSlide::default();
                    let pads = PadGrid::new("Pads")
                        .slide_with_keys(&mut slide)
                        .tooltip("Press a pad to play the selected channel, harder the lower you press")
                        .automation_key("touch.pads")
                        .in_columns(PAD_COLUMNS)
                        .order(PadOrder::BottomUp)
                        .show_items(ui, &keyed(&notes, |note| *note), &mut |note, _| {
                            Pad::new(piano::key_name(*note))
                                .layout(PadLayout::Centered)
                                .lit(sounding.contains(note))
                                .automation_key(pad_key("touch.pads", usize::from(*note - ROOT_KEY)))
                        });
                    let keys = PianoKeys::new("Keys", ROOT_KEY..=ROOT_KEY + KEYS - 1)
                        .automation_key("touch")
                        .tooltip("Press a key to play the selected channel, harder the further along it you press")
                        .axis(PianoKeysAxis::Horizontal)
                        .with_pads(slide, &pads)
                        .held(&sounding)
                        .sizing(Sizing::Fill)
                        .show(ui);
                    (pads.events, keys.edges)
                })
                .inner
        })
        .inner
        .flatten()
        .unwrap_or_default();
    for event in pads {
        match event {
            // `at.y` is up: the lower the press, the harder.
            CollectionEvent::Item(note, PadEvent::Strike { at, .. }) => touch_strike(app, note, SOFTEST + (1.0 - SOFTEST) * (1.0 - at.y)),
            CollectionEvent::Item(note, PadEvent::Release) => touch_release(app, note),
            _ => {}
        }
    }
    for edge in keys {
        match edge {
            KeyEdge::Strike { key, at, .. } => touch_strike(app, key, SOFTEST + (1.0 - SOFTEST) * at),
            KeyEdge::Release { key, .. } => touch_release(app, key),
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::collections::BTreeSet;
    use std::rc::Rc;

    use loopcraft_engine::Session;
    use loopcraft_project::{ControllerLink, Mapping, PITCH_BEND, PPQ, Target};
    use serde_json::Value;

    use loopcraft_midi::sync::{CLOCK, CONTINUE, Master, START, STOP};

    use super::*;
    use crate::Transport;
    use crate::midi::{MidiEvent, MidiInputHost, MidiOutputHost};
    use crate::rig::Rig;

    /// A MIDI input that delivers what the test puts in.
    #[derive(Clone, Default)]
    struct Feed(Rc<RefCell<Vec<[u8; 3]>>>);

    impl MidiInputHost for Feed {
        fn ports(&self) -> Vec<String> {
            vec!["Knobs".into()]
        }

        fn open(&mut self, _: &BTreeSet<String>) -> Result<(), String> {
            Ok(())
        }

        fn poll(&mut self) -> Vec<(std::sync::Arc<str>, MidiEvent)> {
            self.0.borrow_mut().drain(..).filter_map(|message| Some(("Feed".into(), MidiEvent::parse(&message)?))).collect()
        }
    }

    /// A MIDI output that keeps what it is sent, and times the sync as a host does, on a clock
    /// the test moves on (seconds).
    #[derive(Clone)]
    struct Sent(Rc<RefCell<Vec<Vec<u8>>>>, Rc<RefCell<(Master, f64)>>);

    impl Default for Sent {
        fn default() -> Self {
            Sent(Rc::default(), Rc::new(RefCell::new((Master::new(PPQ), 0.0))))
        }
    }

    impl MidiOutputHost for Sent {
        fn ports(&self) -> Vec<String> {
            vec!["Synth".into()]
        }

        fn open(&mut self, _: &str) -> Result<(), String> {
            Ok(())
        }

        fn send(&mut self, message: &[u8]) {
            self.0.borrow_mut().push(message.to_vec());
        }

        fn send_to(&mut self, _: &str, messages: &[Vec<u8>]) -> Result<(), String> {
            self.0.borrow_mut().extend_from_slice(messages);
            Ok(())
        }

        fn cue(&mut self, cue: Cue) {
            let (master, now) = &mut *self.1.borrow_mut();
            let mut out = |message: &[u8]| self.0.borrow_mut().push(message.to_vec());
            master.cue(cue, *now, &mut out);
            master.due(*now, &mut out);
        }
    }

    impl Sent {
        /// How many of what was sent since the last call start with each of `statuses`.
        fn take<const N: usize>(&self, statuses: [u8; N]) -> [usize; N] {
            let sent = std::mem::take(&mut *self.0.borrow_mut());
            statuses.map(|status| sent.iter().filter(|message| message[0] == status).count())
        }
    }

    #[test]
    fn a_controller_is_learned_from_the_midi_input_and_moves_its_parameter() {
        let feed = Feed::default();
        let mut app = LoopcraftApp::new(Session::default());
        app.attach_midi_input(Box::new(feed.clone()));
        let turn = |app: &mut LoopcraftApp, messages: &[[u8; 3]]| {
            feed.0.borrow_mut().extend_from_slice(messages);
            app.midi_input();
        };
        let volume = |app: &LoopcraftApp| app.session.project.channels[0].volume;
        let was = volume(&app);

        // Remote control is off: a controller is not heard, and a note still plays.
        turn(&mut app, &[[0xB0, 7, 127], [0x90, 60, 100]]);
        assert!(volume(&app) == was && app.session.project.controllers.is_empty() && app.held.len() == 1);
        turn(&mut app, &[[0x80, 60, 0]]);

        // "Link to controller…" waits for the next controller; a sweep of it is one link, and the
        // parameter ends where the controller did.
        app.exec("controller.learn", json!({"target": {"type": "channel-volume", "channel": 1}}));
        announce(&mut app);
        assert!(app.notice.contains("link it to Kick volume") && app.status.is_empty(), "a notice, not an error: {}", app.notice);
        let revision = app.session.revision;
        turn(&mut app, &[[0xB0, 7, 10], [0xB0, 7, 64], [0xB0, 7, 127]]);
        assert_eq!(
            app.session.project.controllers,
            [ControllerLink { channel: 0, cc: 7, target: Target::ChannelVolume { channel: 1 }, mapping: Mapping::Default }]
        );
        assert_eq!((volume(&app), app.session.revision), (1.0, revision + 1), "one command for the frame's sweep");
        announce(&mut app);
        assert_eq!(app.notice, "CC 7 (ch 1) now moves Kick volume");
        turn(&mut app, &[[0xB0, 7, 0]]);
        assert_eq!(volume(&app), 0.0);
        assert!(!app.session.can_undo(), "controller moves are not undo steps");

        // The pitch wheel and other MIDI channels are controllers of their own.
        app.exec("controller.learn", json!({"target": {"type": "tempo"}}));
        turn(&mut app, &[[0xE2, 0x7F, 0x7F]]);
        assert_eq!(app.session.project.controllers[1], ControllerLink { channel: 2, cc: PITCH_BEND, target: Target::Tempo, mapping: Mapping::Default });
        assert_eq!(app.session.project.tempo, loopcraft_project::TEMPO_RANGE.1);
        turn(&mut app, &[[0xB1, 7, 127]]);
        assert_eq!(volume(&app), 0.0, "controller 7 on another MIDI channel is not the linked one");

        // Switched off, the links stay and nothing follows them.
        app.exec("options.midiRemote", json!({"on": false}));
        turn(&mut app, &[[0xB0, 7, 127]]);
        assert_eq!((volume(&app), app.session.project.controllers.len()), (0.0, 2));
    }

    #[test]
    fn detecting_the_wheel_and_pedal_only_allows_active_bend_and_sustain_to_release() {
        let feed = Feed::default();
        let mut app = LoopcraftApp::new(Session::default());
        app.attach_midi_input(Box::new(feed.clone()));
        let play = |app: &mut LoopcraftApp, message| {
            feed.0.borrow_mut().push(message);
            app.midi_input();
        };
        play(&mut app, [0x90, 60, 100]);
        play(&mut app, [0xE0, 0, 96]);
        play(&mut app, [0xB0, 64, 127]);
        play(&mut app, [0x80, 60, 0]);
        app.exec("options.midiAutoAccept", json!({"on": false}));
        app.exec("controller.learn", json!({"target": {"type": "channel-volume", "channel": 1}}));
        play(&mut app, [0xE1, 0, 64]);
        play(&mut app, [0xB1, 64, 0]);
        assert_eq!(app.bent, Some((app.session.channel, 0)));
        assert_eq!(app.sustained.len(), 1);
        play(&mut app, [0xE0, 0, 64]);
        play(&mut app, [0xB0, 64, 0]);
        assert!(app.bent.is_none() && app.sustained.is_empty() && app.held.is_empty());

        play(&mut app, [0x90, 60, 100]);
        for cc in [PITCH_BEND, 64] {
            let message = if cc == PITCH_BEND { [0xE0, 127, 127] } else { [0xB0, 64, 127] };
            for _ in 0..2 {
                play(&mut app, message);
                assert_eq!(app.session.controllers.detected().map(|l| l.cc), Some(cc));
                assert!(app.bent.is_none() && app.pedal.is_empty());
            }
        }
        play(&mut app, [0x80, 60, 0]);
        assert!(app.held.is_empty() && app.session.project.controllers.is_empty());
    }

    #[test]
    fn with_auto_accept_off_the_remote_control_window_shows_the_detected_controller_to_accept() {
        use egui::accesskit::{Role, Toggled};
        use egui_kittest::kittest::{NodeT, Queryable};

        let feed = Feed::default();
        let input = feed.clone();
        let mut rig = Rig::hosted(Session::default(), 1.0 / 60.0, move |mut app| {
            app.attach_midi_input(Box::new(input));
            app
        });
        rig.run("options.midiAutoAccept", json!({"on": false}));
        rig.run("controller.link", json!({"target": {"type": "channel-volume", "channel": 1}, "cc": 7}));
        rig.run("controller.learn", json!({"target": {"type": "channel-volume", "channel": 1}}));
        let was = rig.app().session.project.channels[0].volume;

        let links = rig.app().session.project.controllers.clone();
        rig.send("ui.focus", json!({"id": "transport.play"}));
        let focus = rig.h.ctx.memory(|m| m.focused()).expect("Play has keyboard focus");
        let mut status_id = None;
        for cc in [7, 10] {
            feed.0.borrow_mut().extend_from_slice(&[[0xB0, 7, 100], [0xB0, cc, 20], [0xB0, cc, 30]]);
            rig.frames(3);
            let expected = format!("Detected: CC {cc} (ch 1) for Kick volume");
            // Craft exposes the live status as its accessible name.
            let keys = rig.tree().find_key("remote.status");
            assert_eq!(keys.len(), 1);
            let key = egui::accesskit::NodeId::from(keys[0]);
            let status = rig.h.get_by(move |node| node.locate().0 == key);
            let node = status.accesskit_node();
            assert_eq!(node.role(), Role::Status);
            assert_eq!(node.live(), egui::accesskit::Live::Polite);
            assert_eq!(node.label().as_deref(), Some(expected.as_str()));
            let id = node.id();
            assert_eq!(*status_id.get_or_insert(id), id);
            assert_eq!(rig.h.ctx.memory(|m| m.focused()), Some(focus));
            assert_eq!(rig.focused().as_deref(), Some("transport.play"));
            assert_eq!(rig.app().session.project.channels[0].volume, was);
            assert_eq!(rig.app().session.project.controllers, links);
        }
        let app = rig.app();
        assert!(app.session.view.remote_control && app.notice.starts_with("CC 10 (ch 1) detected for Kick volume"), "{}", app.notice);
        assert!(rig.has("remote.accept") && rig.has("remote.cancel"));
        let auto_accept = |rig: &Rig| rig.h.get_by_role_and_label(Role::Switch, "Auto accept").accesskit_node().toggled();
        assert_eq!(auto_accept(&rig), Some(Toggled::False));

        // Accept makes the link; with auto accept back on, the next parameter links at once.
        rig.click("remote.accept");
        assert_eq!(
            rig.app().session.project.controllers,
            [ControllerLink { channel: 0, cc: 10, target: Target::ChannelVolume { channel: 1 }, mapping: Mapping::Default }]
        );
        assert!(!rig.has("remote.accept"));
        rig.click("remote.autoAccept");
        assert!(rig.app().session.controllers.switches.auto_accept);
        assert_eq!(auto_accept(&rig), Some(Toggled::True));
        rig.run("controller.learn", json!({"target": {"type": "tempo"}}));
        feed.0.borrow_mut().push([0xB0, 11, 0]);
        rig.frames(3);
        assert_eq!(rig.app().session.project.controllers.len(), 2);
    }

    #[test]
    fn closing_the_remote_control_window_stops_manual_learning_before_or_after_detection() {
        let feed = Feed::default();
        let input = feed.clone();
        let mut rig = Rig::hosted(Session::default(), 1.0 / 60.0, move |mut app| {
            app.attach_midi_input(Box::new(input));
            app
        });
        rig.run("options.midiAutoAccept", json!({"on": false}));
        rig.run("controller.link", json!({"target": {"type": "channel-volume", "channel": 1}, "cc": 7}));
        for detected in [false, true] {
            if !detected {
                rig.run("view.remoteControl", json!({"open": true}));
            }
            rig.run("controller.learn", json!({"target": {"type": "tempo"}}));
            if detected {
                feed.0.borrow_mut().push([0xB0, 7, 20]);
            }
            rig.frames(3);
            assert!(rig.app().session.view.remote_control);
            assert_eq!(rig.app().session.controllers.detected().is_some(), detected);

            rig.key("Escape");
            rig.frames(2);
            let app = rig.app();
            assert!(!app.session.view.remote_control && app.session.controllers.detected().is_none() && app.session.controllers.learning.is_empty());
            let value = if detected { 127 } else { 0 };
            feed.0.borrow_mut().push([0xB0, 7, value]);
            rig.frames(3);
            assert_eq!(rig.app().session.project.channels[0].volume, f32::from(value) / 127.0);
            assert!(!rig.app().session.view.remote_control);
        }
    }

    /// The audio device plays `frames` (at 48 kHz, as the output's clock moves on) and the next
    /// frame of the app sends its MIDI.
    fn advance(app: &mut LoopcraftApp, sent: &Sent, frames: usize) {
        let (playing, tick) = app.session.with_renderer(|r| {
            r.render(&mut vec![0.0; frames * 2]);
            (r.playing, r.pos_ticks())
        });
        sent.1.borrow_mut().1 += frames as f64 / 48_000.0;
        app.transport = Transport { playing, tick };
        let now = sent.1.borrow().1;
        app.midi_output(now);
    }

    #[test]
    fn the_midi_output_gets_the_clock_and_each_note_of_the_playing_pattern_once() {
        let sent = Sent::default();
        let mut app = LoopcraftApp::new(Session::default());
        app.attach_midi_output(Box::new(sent.clone()));
        let run = |app: &mut LoopcraftApp, id: &str, p: Value| app.session.execute(id, &p).unwrap();
        // 120 BPM at 48 kHz: 250 frames a tick, a quarter note every half second, a bar in two.
        run(&mut app, "transport.tempo", json!({"bpm": 120}));
        run(&mut app, "note.add", json!({"channel": 0, "start": 0, "key": 60, "len": 24, "vel": 1.0}));
        run(&mut app, "note.add", json!({"channel": 1, "start": 96, "key": 62, "len": 48}));
        run(&mut app, "note.add", json!({"channel": 2, "start": 300, "key": 64, "len": 24}));
        const ON: [u8; 3] = [0x90, 0x91, 0x92];
        const OFF: [u8; 3] = [0x80, 0x81, 0x82];

        // Both switches off: the song plays and nothing is sent.
        run(&mut app, "transport.play", json!({}));
        advance(&mut app, &sent, 4800);
        run(&mut app, "transport.stop", json!({}));
        advance(&mut app, &sent, 0);
        assert!(sent.0.borrow().is_empty());

        // Stop just short of a second to exclude the first pulse of the next second.
        run(&mut app, "options.midiSync", json!({}));
        run(&mut app, "options.midiOutput", json!({}));
        for (half_speed, pulses) in [(true, 24), (false, 48)] {
            run(&mut app, "transport.halfSpeed", json!({"on": half_speed}));
            run(&mut app, "transport.play", json!({}));
            for _ in 0..10 {
                advance(&mut app, &sent, 4790);
            }
            assert_eq!(sent.0.borrow()[0], [START]);
            assert_eq!(sent.take([START, CLOCK, CONTINUE, STOP]), [1, pulses, 0, 0]);
            assert_eq!(app.session.project.tempo, 120.0);
            run(&mut app, "transport.stop", json!({}));
            advance(&mut app, &sent, 0);
            assert_eq!(sent.take([STOP]), [1]);
        }

        // A bar and most of the first quarter of the next lap: by then every note has
        // started and ended once, and the first one a second time, each on its channel's MIDI channel.
        run(&mut app, "transport.play", json!({}));
        for _ in 0..49 {
            advance(&mut app, &sent, 2400);
        }
        assert!((app.transport.tick - 86.4).abs() < 1.0, "a bar and most of a quarter: {}", app.transport.tick);
        let messages = sent.0.borrow().clone();
        assert_eq!(messages.iter().find(|m| m[0] == 0x90), Some(&vec![0x90, 60, 127]));
        assert_eq!(messages.iter().filter(|m| ON.contains(&m[0])).map(|m| m[0]).collect::<Vec<_>>(), [0x90, 0x91, 0x92, 0x90]);
        assert_eq!(messages.iter().filter(|m| OFF.contains(&m[0])).map(|m| m[0]).collect::<Vec<_>>(), [0x80, 0x81, 0x82, 0x80]);
        assert_eq!(sent.take([START, CLOCK]), [1, 96 + 22], "a bar of clock, and on round the loop without a gap or a double");

        // A muted channel sends nothing; stopping mid-note ends the note; Play from there continues
        // at the next sixteenth, with its song position (tick 96 is the 4th).
        run(&mut app, "transport.stop", json!({}));
        run(&mut app, "channel.set", json!({"channel": 0, "muted": true}));
        run(&mut app, "transport.seek", json!({"tick": 90}));
        advance(&mut app, &sent, 0);
        // (Moved while stopped, the devices that follow are told there already.)
        assert_eq!(sent.0.borrow().last(), Some(&vec![0xF2, 4, 0]));
        sent.take([]);
        run(&mut app, "transport.play", json!({}));
        advance(&mut app, &sent, 2400);
        assert_eq!(sent.0.borrow()[..2], [vec![0xF2, 4, 0], vec![CONTINUE]]);
        assert_eq!(sent.take([CONTINUE, 0x91, 0x81]), [1, 1, 0]);
        run(&mut app, "transport.stop", json!({}));
        advance(&mut app, &sent, 0);
        assert_eq!(sent.take([STOP, 0x81, 0x90]), [1, 1, 0]);

        // Time code instead of the clock: a full frame where the song stands, then quarter frames.
        run(&mut app, "options.midiSync", json!({"on": false}));
        run(&mut app, "options.midiTimecode", json!({"fps": 24}));
        run(&mut app, "transport.play", json!({}));
        advance(&mut app, &sent, 2400);
        let messages = std::mem::take(&mut *sent.0.borrow_mut());
        assert_eq!(messages.iter().find(|m| m[0] == 0xF0).map(|m| m[5..9].to_vec()), Some(vec![0, 0, 0, 0]), "{messages:?}");
        assert_eq!(messages.iter().filter(|m| m[0] == 0xF1).count(), 5, "24 frames a second, 4 quarter frames each, for 50 ms");
        assert!(!messages.iter().any(|m| [START, CLOCK].contains(&m[0])));
    }

    #[test]
    fn what_no_audio_callback_took_waits_for_what_the_output_still_holds() {
        /// An output that holds messages for their time while the cell says so.
        struct Holding(Sent, Rc<std::cell::Cell<bool>>);
        impl MidiOutputHost for Holding {
            fn ports(&self) -> Vec<String> {
                self.0.ports()
            }
            fn open(&mut self, port: &str) -> Result<(), String> {
                self.0.open(port)
            }
            fn send(&mut self, message: &[u8]) {
                self.0.send(message);
            }
            fn send_to(&mut self, port: &str, messages: &[Vec<u8>]) -> Result<(), String> {
                self.0.send_to(port, messages)
            }
            fn waiting(&self) -> bool {
                self.1.get()
            }
            fn cue(&mut self, cue: Cue) {
                self.0.cue(cue);
            }
        }
        let (sent, holds) = (Sent::default(), Rc::new(std::cell::Cell::new(true)));
        let mut app = LoopcraftApp::new(Session::default());
        app.attach_midi_output(Box::new(Holding(sent.clone(), holds.clone())));
        for (id, p) in [
            ("note.add", json!({"channel": 0, "start": 0, "key": 60, "len": 96})),
            ("options.midiOutput", json!({"on": true})),
            ("options.midiSync", json!({"on": true})),
            ("transport.play", json!({})),
        ] {
            app.session.execute(id, &p).unwrap();
        }
        // The last audio callback handed the start and the note on over, and the output holds them.
        app.session.with_renderer(|r| {
            r.render(&mut [0.0; 512]);
            r.drain_midi(|_| {});
        });
        app.session.execute("transport.stop", &json!({})).unwrap();
        for now in 0..5 {
            app.midi_output(f64::from(now));
        }
        assert!(sent.0.borrow().is_empty(), "the note off and stop went first: {:?}", sent.0.borrow());
        // They have gone: the note off and the stop follow on the first frame after, since no
        // callback has come for longer than the wait while the output held them.
        holds.set(false);
        app.midi_output(5.0);
        assert_eq!(sent.0.borrow()[..2], [vec![0x80, 60, 0], vec![STOP]]);
    }

    #[test]
    fn a_program_change_goes_to_the_midi_output_once_with_the_output_switch_off() {
        let sent = Sent::default();
        let host = sent.clone();
        let mut rig = crate::rig::Rig::hosted(Session::default(), 1.0 / 60.0, move |mut app| {
            app.attach_midi_output(Box::new(host));
            app
        });
        rig.run("options.set", json!({"midi_output_port": "Synth"}));
        let reply = rig.run("midi.programChange", json!({"channel": 1, "program": 19, "msb": 0, "lsb": 3}));
        assert!(reply.get("warning").is_none());
        assert_eq!(*sent.0.borrow(), [vec![0xB1, 0, 0], vec![0xB1, 32, 3], vec![0xC1, 19]]);
        rig.frames(2);
        assert_eq!(sent.0.borrow().len(), 3, "sent once");
        rig.run("options.set", json!({"midi_output_port": "Disconnected"}));
        assert!(rig.run("midi.programChange", json!({"program": 19}))["warning"].as_str().unwrap().contains("Disconnected"));
        assert_eq!(sent.0.borrow().len(), 3, "no send to a port that did not open");
    }

    type Delivery = (String, Vec<u8>);

    /// MIDI outputs "A" and "B" that keep what each is sent. With the time code on, a quarter frame falls
    /// due during every send and goes where the host's sync sends it: the open port.
    struct Ports {
        open: String,
        master: Master,
        now: f64,
        sent: Rc<RefCell<Vec<Delivery>>>,
    }

    impl Ports {
        fn new() -> Self {
            Self { open: String::new(), master: Master::new(PPQ), now: 0.0, sent: Rc::default() }
        }

        fn advance_to_deadline(&mut self) {
            if let Some(next) = self.master.next_due() {
                self.now = next;
                self.master.due(next, &mut |message| self.sent.borrow_mut().push((self.open.clone(), message.to_vec())));
            }
        }
    }

    impl MidiOutputHost for Ports {
        fn ports(&self) -> Vec<String> {
            vec!["A".into(), "B".into()]
        }

        fn open(&mut self, port: &str) -> Result<(), String> {
            self.open = port.into();
            Ok(())
        }

        fn send(&mut self, message: &[u8]) {
            self.advance_to_deadline();
            self.sent.borrow_mut().push((self.open.clone(), message.to_vec()));
        }

        fn send_to(&mut self, port: &str, messages: &[Vec<u8>]) -> Result<(), String> {
            self.advance_to_deadline();
            self.sent.borrow_mut().extend(messages.iter().map(|message| (port.to_owned(), message.clone())));
            Ok(())
        }

        fn cue(&mut self, cue: Cue) {
            let mut out = |message: &[u8]| self.sent.borrow_mut().push((self.open.clone(), message.to_vec()));
            self.master.cue(cue, self.now, &mut out);
            self.master.due(self.now, &mut out);
        }
    }

    #[test]
    fn scripted_program_changes_reach_the_requested_ports_in_order_only_on_success() {
        let ports = Ports::new();
        let sent = ports.sent.clone();
        let mut rig = crate::rig::Rig::hosted(Session::default(), 1.0 / 60.0, move |mut app| {
            app.attach_midi_output(Box::new(ports));
            app
        });
        rig.run("options.set", json!({"midi_output_port": "A"}));
        let script = r#"midi.programChange {"program":1}
options.set {"midi_output_port":"B"}
midi.programChange {"program":19,"msb":4,"lsb":3}
midi.programChange {"program":20}
options.set {"midi_output_port":""}
midi.programChange {"program":21}"#;
        rig.run("script.run", json!({"text": script}));
        assert_eq!(
            *sent.borrow(),
            [
                ("A".into(), vec![0xC0, 1]),
                ("B".into(), vec![0xB0, 0, 4]),
                ("B".into(), vec![0xB0, 32, 3]),
                ("B".into(), vec![0xC0, 19]),
                ("B".into(), vec![0xC0, 20])
            ]
        );

        sent.borrow_mut().clear();
        rig.run("options.set", json!({"midi_output_port": "A"}));
        let script = "midi.programChange {\"program\":22}\nmidi.programChange {\"program\":128}";
        let reply = rig.request("engine.execute", json!({"command":"script.run", "params":{"text":script}}));
        assert_eq!(reply["ok"], false);
        assert!(sent.borrow().is_empty());
        assert_eq!(rig.app().session.controllers.program.program, 21);

        rig.run("options.midiOutput", json!({"on": true}));
        rig.run("note.add", json!({"channel": 0, "start": 0, "key": 60, "len": 96, "vel": 1.0}));
        let app = rig.h.state_mut();
        app.session.execute("transport.play", &json!({})).unwrap();
        app.session.with_renderer(|r| r.render(&mut [0.0; 4800]));
        rig.frames(1);
        assert_eq!(*sent.borrow(), [("A".into(), vec![0x90, 60, 127])]);
        let script = "transport.stop {}\noptions.set {\"midi_output_port\":\"B\"}\nmidi.programChange {\"program\":19}";
        rig.run("script.run", json!({"text":script}));
        assert_eq!(&sent.borrow()[1..], [("A".into(), vec![0x80, 60, 0]), ("B".into(), vec![0xC0, 19])]);
    }

    #[test]
    fn a_port_opened_while_the_song_plays_is_started_before_its_first_clock() {
        let ports = Ports::new();
        let sent = ports.sent.clone();
        let mut rig = crate::rig::Rig::hosted(Session::default(), 1.0 / 60.0, move |mut app| {
            app.attach_midi_output(Box::new(ports));
            app
        });
        rig.run("options.set", json!({"midi_output_port": "A"}));
        rig.run("options.midiSync", json!({"on": true}));
        let play = |rig: &mut crate::rig::Rig| {
            rig.h.state_mut().session.with_renderer(|r| r.render(&mut [0.0; 48_000]));
            rig.frames(1);
        };
        rig.h.state_mut().session.execute("transport.play", &json!({})).unwrap();
        play(&mut rig);
        rig.run("options.set", json!({"midi_output_port": "B"}));
        play(&mut rig);
        let sent = sent.borrow();
        let on = |port: &str| sent.iter().filter(|(p, _)| p == port).map(|(_, m)| m[0]).collect::<Vec<_>>();
        let (a, b) = (on("A"), on("B"));
        assert!(a.first() == Some(&0xFA) && a.contains(&0xF8) && a.last() == Some(&0xFC), "started and stopped: {a:02X?}");
        assert_eq!(b.get(..3), Some(&[0xF2, 0xFB, 0xF8][..]), "the position, continue, then the clock: {b:02X?}");
    }

    #[test]
    fn a_patch_sent_to_another_port_leaves_the_time_code_on_the_playback_port() {
        let ports = Ports::new();
        let sent = ports.sent.clone();
        let mut rig = crate::rig::Rig::hosted(Session::default(), 1.0 / 60.0, move |mut app| {
            app.attach_midi_output(Box::new(ports));
            app
        });
        rig.run("options.set", json!({"midi_output_port": "A"}));
        rig.run("options.midiTimecode", json!({"fps": 25}));
        rig.run("transport.play", json!({}));
        assert!(sent.borrow().iter().any(|(port, m)| port == "A" && m[0] == 0xF0), "a full frame");
        sent.borrow_mut().clear();
        let script = "options.set {\"midi_output_port\":\"B\"}\nmidi.programChange {\"program\":19}\noptions.set {\"midi_output_port\":\"A\"}";
        rig.run("script.run", json!({"text": script}));
        // (A quarter frame falls due as the patch is sent, and goes to the playback port.)
        let sent: Vec<_> = sent.borrow().iter().map(|(port, m)| (port.clone(), m[0])).collect();
        assert_eq!(sent, [("A".into(), 0xF1), ("B".into(), 0xC0)]);
    }

    #[test]
    fn a_bridged_program_change_reaches_the_host_while_minimized() {
        let sent = Sent::default();
        let host = sent.clone();
        let mut rig = crate::rig::Rig::hosted(Session::default(), 1.0 / 60.0, move |mut app| {
            app.attach_midi_output(Box::new(host));
            app
        });
        rig.run("options.set", json!({"midi_output_port": "Synth"}));
        let reply = rig.post("engine.execute", json!({"command":"midi.programChange","params":{"program":19}}));
        // A minimized window runs logic without a UI pass.
        let _ = rig.h.ctx.clone().run_logic(&egui::RawInput::default(), |ctx| {
            eframe::App::logic(rig.h.state_mut(), ctx, &mut eframe::Frame::_new_kittest());
        });
        assert_eq!(reply.try_recv().unwrap()["ok"], true);
        assert_eq!(*sent.0.borrow(), [vec![0xC0, 19]]);
    }

    #[test]
    fn an_external_clock_starts_the_transport_and_sets_the_tempo() {
        let mut app = LoopcraftApp::new(Session::default());
        let clock = |app: &mut LoopcraftApp, from: u64, n: u64| {
            for i in 0..n {
                clocked(app, SyncMessage::Clock, from + i * 1_000_000 / 56);
            }
        };
        // Switched off: not followed.
        clocked(&mut app, SyncMessage::Start, 0);
        clock(&mut app, 0, 48);
        assert!(!app.session.with_renderer(|r| r.playing) && app.session.project.tempo != 140.0);

        app.exec("options.midiClockIn", json!({}));
        clocked(&mut app, SyncMessage::Start, 0);
        clock(&mut app, 0, 48);
        assert!(app.session.with_renderer(|r| r.playing));
        assert_eq!((app.session.project.tempo, app.session.controllers.clock_in), (140.0, Some(140.0)));
        clocked(&mut app, SyncMessage::Stop, 1_000_000);
        clocked(&mut app, SyncMessage::Position(16), 1_000_000);
        assert_eq!(app.session.with_renderer(|r| (r.playing, r.pos_ticks())), (false, 384.0));
    }

    #[test]
    fn a_held_press_slides_from_a_pad_across_white_and_black_keys_and_off() {
        let mut rig = Rig::with(Session::default(), 1.0 / 60.0);
        rig.run("view.touchController", json!({}));
        rig.frames(3);
        let bank = rig.rect("touch.pads");
        let white_key = rig.rect("touch.key60");
        assert!((white_key.top() - bank.top()).abs() <= 1.0 && (white_key.bottom() - bank.bottom()).abs() <= 1.0, "{white_key:?} beside {bank:?}");
        let strike = |rig: &Rig, note| {
            let held: Vec<_> = rig.app().held_keys(0).collect();
            assert_eq!(held.len(), 1);
            assert_eq!(held[0].0, note);
            held[0].1.unwrap()
        };
        rig.send("ui.click", json!({"id": "touch.pads.pad2", "fy": 0.97, "hold": true}));
        let pad = strike(&rig, ROOT_KEY + 2);
        rig.send("ui.move", json!({"id": "touch.key60", "fy": 0.9}));
        let white = strike(&rig, ROOT_KEY);
        rig.send("ui.move", json!({"id": "touch.key61", "fy": 0.12}));
        let black = strike(&rig, ROOT_KEY + 1);
        assert!(pad > white && white > black);
        let top = bank.center_top();
        rig.send("ui.move", json!({"x": top.x, "y": top.y - 8.0}));
        assert!(rig.app().controllers.touch.is_none() && rig.app().held.is_empty());
        rig.send("ui.release", json!({}));
    }

    #[test]
    fn the_touch_controller_plays_and_records_through_the_selected_channel() {
        let mut session = Session::default();
        session.view.browser = false;
        let mut rig = Rig::with(session, 1.0 / 60.0);
        rig.run("view.touchController", json!({}));
        rig.frames(3);
        let voices = |rig: &Rig| rig.app().session.with_renderer(|r| r.voice_count());

        // A pad sounds while it is held, harder the lower it is pressed; step edit writes it down.
        rig.run("options.stepEdit", json!({}));
        rig.run("transport.record", json!({}));
        rig.frames(2);
        assert!(rig.has("touch.pads.pad2") && rig.has("touch.key61"));
        rig.send("ui.click", json!({"id": "touch.pads.pad2", "fy": 0.97, "hold": true}));
        assert_eq!((rig.app().controllers.touch, voices(&rig)), (Some(ROOT_KEY + 2), 1));
        rig.send("ui.release", json!({}));
        assert!(rig.app().controllers.touch.is_none() && rig.app().held.is_empty());
        // A key plays its note, softer at its back edge than the pad was struck near its foot.
        rig.send("ui.click", json!({"id": "touch.key61"}));
        let notes: Vec<(u8, f32)> = rig.app().session.project.patterns[0].notes.values().flatten().map(|n| (n.key, n.vel)).collect();
        assert_eq!(notes.iter().map(|n| n.0).collect::<Vec<_>>(), [ROOT_KEY + 2, ROOT_KEY + 1]);
        assert!(notes[0].1 > notes[1].1, "{notes:?}");

        // Closing the window while a note is held lets it go.
        rig.send("ui.click", json!({"id": "touch.key60", "hold": true}));
        assert_eq!(rig.app().controllers.touch, Some(ROOT_KEY));
        rig.run("view.touchController", json!({}));
        rig.frames(2);
        assert!(rig.app().controllers.touch.is_none() && rig.app().held.is_empty());
        rig.send("ui.release", json!({}));
    }

    #[test]
    fn a_remote_link_can_be_shaped_and_removed() {
        let mut rig = Rig::with(Session::default(), 1.0 / 60.0);
        rig.run("controller.link", json!({"cc": 1, "target": {"type": "tempo"}}));
        rig.run("view.remoteControl", json!({}));
        rig.frames(3);
        assert!(rig.rect("remote.0").width() > 0.0);
        rig.click("remote.0.1.Tempo.mapping");
        rig.click("remote.0.1.Tempo.mapping.1");
        assert_eq!(rig.app().session.project.controllers[0].mapping, Mapping::Inverted);
        // Moving the link between scopes preserves its shape, and the global row owns its own picker.
        rig.click("remote.0.global");
        assert!(rig.app().session.project.controllers.is_empty());
        assert_eq!(prefs::global_links().iter().map(|l| l.link.mapping).collect::<Vec<_>>(), [Mapping::Inverted]);
        assert!(rig.rect("remote.global.0").width() > 0.0);
        rig.click("remote.global.0.1.Tempo.mapping");
        rig.click("remote.global.0.1.Tempo.mapping.2");
        assert_eq!(prefs::global_links()[0].link.mapping, Mapping::Log);
        rig.click("remote.global.0.global");
        assert!(prefs::global_links().is_empty());
        assert_eq!(rig.app().session.project.controllers.iter().map(|l| l.mapping).collect::<Vec<_>>(), [Mapping::Log]);
        rig.click("remote.0.remove");
        assert!(rig.app().session.project.controllers.is_empty());
    }

    #[test]
    fn removing_a_global_link_leaves_the_project_override_for_the_same_source() {
        let mut rig = Rig::with(Session::default(), 1.0 / 60.0);
        for global in [true, false] {
            rig.run("controller.link", json!({"cc": 1, "target": {"type": "tempo"}, "global": global}));
        }
        rig.run("view.remoteControl", json!({}));
        rig.frames(3);
        assert!(rig.rect("remote.0").bottom() < rig.rect("remote.global.0").top());
        rig.click("remote.global.0.remove");
        assert!(prefs::global_links().is_empty());
        assert_eq!(rig.app().session.project.controllers.len(), 1);
        assert!(rig.has("remote.0.1.Tempo.mapping"));
    }

    #[test]
    fn a_pitch_wheel_learned_as_a_global_link_moves_its_parameter_and_bends_nothing() {
        let feed = Feed::default();
        let mut app = LoopcraftApp::new(Session::default());
        app.attach_midi_input(Box::new(feed.clone()));
        let turn = |app: &mut LoopcraftApp, messages: &[[u8; 3]]| {
            feed.0.borrow_mut().extend_from_slice(messages);
            app.midi_input();
        };
        app.exec("controller.learn", json!({"target": {"type": "channel-pan", "channel": 1}, "global": true}));
        announce(&mut app);
        assert!(app.notice.ends_with("link it to Kick pan in every project"), "{}", app.notice);
        turn(&mut app, &[[0x90, 60, 100], [0xE0, 0x7F, 0x7F]]);
        assert_eq!(
            prefs::global_links(),
            [GlobalLink::new(
                &app.session.project,
                ControllerLink { channel: 0, cc: PITCH_BEND, target: Target::ChannelPan { channel: 1 }, mapping: Mapping::Default }
            )]
        );
        assert!(app.session.project.controllers.is_empty() && app.bent.is_none(), "taken by the link, the wheel bends nothing");
        announce(&mut app);
        assert_eq!(app.notice, "Pitch wheel (ch 1) now moves Kick pan");

        // In a new project too.
        app.exec("file.new", json!({}));
        app.exec("options.midiRemote", json!({"on": true}));
        turn(&mut app, &[[0xE0, 0, 0]]);
        assert!(app.session.project.channels[0].pan < 0.0 && app.bent.is_none());
    }

    #[test]
    fn relearning_a_source_closes_its_mapping_picker() {
        let mut rig = crate::rig::Rig::with(Session::default(), 1.0 / 60.0);
        rig.run("view.remoteControl", json!({}));
        for (cc, channel) in [(7, 1), (8, 2)] {
            rig.run("controller.link", json!({"cc": cc, "target": {"type": "channel-volume", "channel": channel}}));
        }
        rig.run("controller.learn", json!({"target": {"type": "tempo"}}));
        rig.click("remote.0.7.ChannelVolume { channel: 1 }.mapping");
        assert!(rig.has("remote.0.7.ChannelVolume { channel: 1 }.mapping.1"));
        rig.run("controller.input", json!({"cc": 7, "value": 0.25}));
        assert!(!rig.keys("").iter().any(|id| id.ends_with(".mapping.1")));
        let links = &rig.app().session.project.controllers;
        assert_eq!((links[0].cc, links[0].mapping), (8, Mapping::Default));
        assert_eq!((links[1].cc, &links[1].target), (7, &Target::Tempo));
    }
}
