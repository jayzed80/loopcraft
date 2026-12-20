//! Controllers: the Remote control window (which hardware controller moves which parameter), the
//! Touch controller window (an on-screen keyboard and pads), what the MIDI inputs' controllers and
//! clock do, and what goes to the MIDI output port.
//!
//! What is linked, what waits for a controller and which switches are on is the engine's to say
//! (`loopcraft_engine::controllers`, `controllers` in `engine.inspect`); here is only what the
//! frontend has to remember from one frame to the next.

use egui::{Align2, Rect, Sense, Ui, pos2, vec2};
use loopcraft_engine::controllers::{Controllers, Switches, relink, source_name, target_name};
use loopcraft_midi::sync::{Cue, Follower, Rate, SyncMessage};
use loopcraft_project::{ClipSource, ControllerLink, Project, ROOT_KEY};
use serde_json::json;

use crate::midi::MidiControl;
use crate::theme as t;
use crate::widgets::{self, LINE};
use crate::{LoopcraftApp, piano};

const PAD: f32 = 12.0;
const REMOTE: egui::Vec2 = vec2(400.0, 270.0);
/// The touch controller: a 4×4 grid of pads beside two octaves of keys, both from C5 up.
const PAD_SIZE: f32 = 44.0;
const GAP: f32 = 6.0;
const WHITE_W: f32 = 28.0;
const OCTAVES: u8 = 2;
/// The softest a key or pad plays, pressed at its very top; its foot plays full.
const SOFTEST: f32 = 0.3;

/// A note of what plays, in ticks of the transport.
struct Span {
    start: f64,
    end: f64,
    /// The MIDI channel: the channel's place in the rack, wrapped into the sixteen there are.
    channel: u8,
    key: u8,
    vel: u8,
}

#[derive(Default)]
pub(crate) struct State {
    /// The transport as MIDI output last saw it: whether the song moved, and where it was.
    transport: (bool, f64),
    /// The notes of what plays, and the (project revision, song mode, pattern) they were read at.
    notes: (Option<(u64, bool, usize)>, Vec<Span>),
    /// Notes sent and not yet ended: MIDI channel, key, and the tick each ends at.
    sounding: Vec<(u8, u8, f64)>,
    /// The key or pad the pointer holds on the touch controller.
    touch: Option<u8>,
    /// How many parameters waited for a controller last frame.
    waiting: usize,
    /// The tempo of an external clock, from when its clocks came.
    follower: Follower,
}

/// The notes `project` plays in song mode or as `pattern`: what is muted, and the slides that
/// only bend other notes, are left out.
fn spans(project: &Project, song: bool, pattern: usize) -> Vec<Span> {
    let mut out = Vec::new();
    // The notes of a pattern laid down at `at` that start inside `from..to`.
    let mut lay = |pattern: usize, at: f64, (from, to): (f64, f64)| {
        let Some(pattern) = project.patterns.get(pattern) else { return };
        for (index, channel) in project.channels.iter().enumerate().filter(|(index, _)| project.channel_audible(*index)) {
            for note in pattern.notes.get(&channel.id).into_iter().flatten().filter(|n| !n.muted && !n.slide) {
                let start = at + f64::from(note.start);
                if (from..to).contains(&start) {
                    let vel = ((note.vel * 127.0).round() as u8).clamp(1, 127);
                    out.push(Span { start, end: (start + f64::from(note.len)).min(to), channel: (index % 16) as u8, key: note.key.min(127), vel });
                }
            }
        }
    };
    if song {
        for clip in project.clips.iter().filter(|c| !c.muted && project.track_audible(c.track)) {
            if let ClipSource::Pattern { index } = clip.source {
                lay(index, f64::from(clip.start) - f64::from(clip.offset), (f64::from(clip.start), f64::from(clip.end())));
            }
        }
    } else {
        lay(pattern, 0.0, (0.0, f64::from(project.pattern_len(pattern))));
    }
    out
}

impl LoopcraftApp {
    /// MIDI output, once a frame: with Options ▸ Enable MIDI output the notes that the playing
    /// pattern or song starts and ends go to the output port, each channel on the MIDI channel of
    /// its place in the rack. The output host is told where the transport is ([`Cue`]) and times
    /// the sync on a clock of its own: with Enable MIDI master sync start, continue, stop, the
    /// song position and the clock, 24 to the quarter note; with Send MIDI time code the time code.
    ///
    /// shortcut: the notes are read off the transport on the UI thread, so one leaves up to a
    /// frame late (16 ms at 60 Hz). Swing is not applied, notes played live are not sent, and the
    /// sync goes at the project's tempo, not a tempo clip's. Have the renderer collect the events
    /// into a bounded queue (it knows the sample each falls on) when a device needs better.
    pub(crate) fn midi_output(&mut self) {
        let Switches { midi_output, midi_sync, midi_timecode, timecode_fps, .. } = self.session.controllers.switches;
        let queued = self.session.controllers.take_midi_out();
        let (rolling, tick) = (self.rolling(), self.transport.tick);
        let (was, last) = std::mem::replace(&mut self.controllers.transport, (rolling, tick));
        let (settings, state, session) = (&mut self.settings, &mut self.controllers, &self.session);
        let project = &session.project;
        // As the renderer loops: the loop region in song mode when one is set, else the whole pattern or song.
        let whole = if session.song_mode { project.song_len() } else { project.pattern_len(session.pattern) };
        let (start, end) = session.loop_range.filter(|(start, end)| session.song_mode && end > start).unwrap_or((0, whole));
        let (start, end) = (f64::from(start), f64::from(end));
        let timecode = midi_timecode.then(|| Rate::of(timecode_fps));
        settings.midi_cue(Cue { clock: midi_sync, timecode, rolling, tick, bpm: f64::from(project.tempo), wrap: Some((start, end)) });
        if midi_output {
            for message in queued {
                settings.midi_send(&message);
            }
        }
        if !midi_output && state.sounding.is_empty() {
            return;
        }
        let mut send = |message: &[u8]| settings.midi_send(message);
        // What was played since the last frame, as `from..to` stretches in ticks: one, or two
        // when the loop came round. None when nothing moves, or the playhead was moved by hand
        // (further than a beat in a frame is taken for that).
        let reach = f64::from(project.beat_ticks());
        let from = if was { last } else { last.min(tick) };
        // The renderer turns back at the first block that begins at or past the end, so the
        // playhead may be seen a little beyond it.
        let wrap = (tick < from && tick >= start && from < end + reach).then_some((start, end));
        let from = if wrap.is_some() { from.min(end) } else { from };
        let played = match wrap {
            _ if !rolling => Vec::new(),
            Some((start, end)) if end - from + tick - start <= reach => vec![(from, end), (start, tick)],
            None if (0.0..=reach).contains(&(tick - from)) => vec![(from, tick.min(end))],
            _ => Vec::new(),
        };
        if midi_output && !played.is_empty() {
            let read_at = (session.revision, session.song_mode, session.pattern);
            if state.notes.0 != Some(read_at) {
                state.notes = (Some(read_at), spans(project, session.song_mode, session.pattern));
            }
        }
        for (lap, &(from, to)) in played.iter().enumerate() {
            if let (1, Some((start, end))) = (lap, wrap) {
                // On the new lap, what still sounds ends a loop's length earlier.
                state.sounding.iter_mut().for_each(|held| held.2 -= end - start);
            }
            for note in state.notes.1.iter().filter(|note| midi_output && (from..to).contains(&note.start)) {
                send(&[0x90 | note.channel, note.key, note.vel]);
                state.sounding.push((note.channel, note.key, note.end));
            }
        }
        // Nothing is left hanging: a note ends when it is over, and all of them when the song
        // stops, jumps, or the output is switched off.
        let all = played.is_empty() || !midi_output;
        state.sounding.retain(|&(channel, key, end)| {
            let over = all || end <= tick;
            if over {
                send(&[0x80 | channel, key, 0]);
            }
            !over
        });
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
    /// How many parameters the poll has learned so far: the links only change when it grows.
    pub(crate) learned: usize,
}

/// What `controller.input` does with one message, as [`Routing::route`] works it out.
pub(crate) struct Route {
    /// It goes to the engine: it moves a link, or a parameter waiting for a controller is learned
    /// from it (even one that is then not linked).
    pub(crate) sent: bool,
    /// It moves a link, and so neither bends nor holds.
    pub(crate) linked: bool,
}

impl Routing {
    pub(crate) fn new(app: &LoopcraftApp) -> Self {
        Routing { controllers: app.session.controllers.clone(), links: app.session.project.controllers.clone(), learned: 0 }
    }

    /// What `controller.input` does with `control`, after the messages routed before it.
    pub(crate) fn route(&mut self, project: &Project, control: &MidiControl) -> Route {
        let source = (control.channel, control.cc);
        if !self.controllers.switches.midi_remote {
            return Route { sent: false, linked: false };
        }
        let waiting = self.controllers.learning.len();
        if let Some(link) = self.controllers.learn(project, source) {
            // A link the engine refuses (too many) is refused here too.
            let _ = relink(&mut self.links, link);
        }
        let learned = waiting != self.controllers.learning.len();
        self.learned += usize::from(learned);
        let linked = self.links.iter().any(|l| (l.channel, l.cc) == source);
        Route { sent: learned || linked, linked }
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
        app.notice = format!("Move a knob or slider on your controller to link it to {}", target_name(session, next));
    } else if waiting < before
        && let Some(link) = session.project.controllers.last()
    {
        app.notice = format!("{} now moves {}", source_name(link), target_name(session, &link.target));
    }
}

/// A tool window as the others are: a fixed size, a title bar with a close button, somewhere to start.
fn window(
    app: &mut LoopcraftApp,
    ctx: &egui::Context,
    title: &str,
    at: egui::Pos2,
    workspace: Rect,
    frame: egui::Frame,
    body: impl FnOnce(&mut LoopcraftApp, &mut Ui),
) -> bool {
    widgets::window(app, ctx, egui::Id::unique(("controllers", title)), title, at, workspace, frame, body)
}

pub fn show(app: &mut LoopcraftApp, ctx: &egui::Context, workspace: Rect, frame: egui::Frame) {
    announce(app);
    if app.session.view.remote_control && !window(app, ctx, "Remote control", workspace.min + vec2(60.0, 60.0), workspace, frame, remote) {
        app.session.view.remote_control = false;
    }
    let mut pressed = None;
    if app.session.view.touch_controller {
        let at = pos2(workspace.center().x - 320.0, workspace.bottom() - 300.0);
        app.session.view.touch_controller = window(app, ctx, "Touch controller", at, workspace, frame, |app, ui| pressed = touch(app, ui));
    }
    // One pointer, one note: it sounds until the pointer lets go, slides off, or the window closes.
    let now = pressed.map(|(note, _)| note);
    if now != app.controllers.touch {
        if let Some(old) = std::mem::replace(&mut app.controllers.touch, now) {
            app.play(old, false, None);
        }
        if let Some((note, vel)) = pressed {
            app.play(note, true, Some(vel));
        }
    }
    if now.is_some() {
        ctx.request_repaint();
    }
}

/// The body of a tool window: its ground, and a well set into it.
fn well(ui: &mut Ui, size: egui::Vec2) -> Rect {
    let (rect, _) = ui.allocate_exact_size(size, Sense::hover());
    let p = ui.painter();
    p.rect_filled(rect, egui::CornerRadius { nw: 0, ne: 0, sw: 4, se: 4 }, t::RACK());
    let panel = rect.shrink(PAD);
    widgets::sunken(p, panel, 4.0, t::INSET());
    panel.shrink(8.0)
}

/// The links, each with the controller, what it moves and a button to remove it; above them the
/// two switches and what is waiting for a controller.
fn remote(app: &mut LoopcraftApp, ui: &mut Ui) {
    let area = well(ui, REMOTE);
    let (switches, rest) = area.split_top_bottom_at_y(area.top() + LINE);
    let (state, list) = rest.split_top_bottom_at_y(rest.top() + LINE + 4.0);
    let c = &app.session.controllers;
    let (remote_on, multilink) = (c.switches.midi_remote, c.multilink);
    for (n, (id, command, caption, on, hint)) in [
        ("remote.enabled", "options.midiRemote", "Remote control", remote_on, "Linked controllers move their parameters"),
        (
            "remote.multilink",
            "options.multilink",
            "Multilink",
            multilink,
            "While on, every control you tweak waits for a controller: move one for each, in the same order",
        ),
    ]
    .into_iter()
    .enumerate()
    {
        let cell = Rect::from_min_size(switches.min + vec2(switches.width() / 2.0 * n as f32, 0.0), vec2(switches.width() / 2.0, LINE));
        if widgets::led(app, ui, id, Rect::from_min_size(cell.min, vec2(LINE, LINE)), on, hint).clicked() {
            app.exec(command, json!({}));
        }
        widgets::label(ui.painter(), cell.with_min_x(cell.left() + LINE + 4.0), caption, 12.0, t::TEXT());
    }

    let session = &app.session;
    let links: Vec<(String, String)> = session.project.controllers.iter().map(|link| (source_name(link), target_name(session, &link.target))).collect();
    let waiting = session.controllers.learning.len();
    let (text, cancel) = state.split_left_right_at_x(state.right() - 70.0);
    let (line, color) = match session.controllers.learning.front() {
        Some(next) if waiting > 1 => (format!("Waiting for a controller: {} (and {} more)", target_name(session, next), waiting - 1), t::ACCENT()),
        Some(next) => (format!("Waiting for a controller: {}", target_name(session, next)), t::ACCENT()),
        None if links.is_empty() => ("Right-click a knob or fader and choose Link to controller…".to_string(), t::TEXT_DIM()),
        None if !remote_on => ("Remote control is off: the links below are not heard".to_string(), t::TEXT_DIM()),
        None => (format!("{} linked", if links.len() == 1 { "1 controller".to_string() } else { format!("{} controllers", links.len()) }), t::TEXT_DIM()),
    };
    widgets::label(ui.painter(), text, &line, 12.0, color);
    if waiting > 0 && widgets::text_button(app, ui, "remote.cancel", cancel.shrink2(vec2(0.0, 3.0)), "Cancel", false, "Stop waiting for a controller") {
        app.exec("controller.learn", json!({"cancel": true}));
    }

    widgets::list(app, ui, "remote.list", list, links.len(), |app, ui, n, line| {
        let Some((source, target)) = links.get(n) else { return };
        let (text, remove) = line.split_left_right_at_x(line.right() - 64.0);
        let (from, to) = text.shrink2(vec2(4.0, 0.0)).split_left_right_at_fraction(0.4);
        app.register(&format!("remote.{n}"), text);
        widgets::label(ui.painter(), from, source, 12.0, t::TEXT_DIM());
        widgets::label(ui.painter(), to, target, 12.0, t::TEXT());
        if widgets::text_button(app, ui, &format!("remote.{n}.remove"), remove.shrink2(vec2(0.0, 2.0)), "Remove", false, "Remove this link") {
            app.exec("controller.unlink", json!({"link": n}));
        }
    });
}

/// How hard a press at `at` plays the key or pad in `rect`: harder the lower it lands.
fn force(rect: Rect, at: Option<egui::Pos2>) -> f32 {
    let depth = at.map_or(1.0, |at| ((at.y - rect.top()) / rect.height().max(1.0)).clamp(0.0, 1.0));
    SOFTEST + (1.0 - SOFTEST) * depth
}

/// The pads and the keys. Returns the note the pointer holds and how hard it was pressed.
fn touch(app: &mut LoopcraftApp, ui: &mut Ui) -> Option<(u8, f32)> {
    let side = 4.0 * PAD_SIZE + 3.0 * GAP;
    let white_keys = f32::from(OCTAVES) * 7.0;
    let area = well(ui, vec2(side + white_keys * WHITE_W + PAD + 2.0 * (PAD + 8.0), side + 2.0 * (PAD + 8.0)));
    let p = ui.painter().clone();
    let mut pressed = None;
    // A key or pad: registered, and noted when the pointer is on it. A click that came and went
    // within one frame still plays.
    let mut key = |app: &mut LoopcraftApp, id: String, rect: Rect, note: u8| {
        let hint = format!("{}: plays the selected channel, harder the lower you press", piano::key_name(note));
        let resp = widgets::hit(app, ui, &id, rect, Sense::click(), &hint);
        if resp.is_pointer_button_down_on() || resp.clicked() {
            pressed = Some((note, force(rect, resp.interact_pointer_pos())));
        }
        (resp, app.controllers.touch == Some(note) || app.held.iter().any(|held| held.0 == note))
    };

    // The pads: the lowest note bottom left, as on hardware.
    for n in 0..16u8 {
        let (column, row) = (f32::from(n % 4), f32::from(3 - n / 4));
        let rect = Rect::from_min_size(area.min + vec2(column, row) * (PAD_SIZE + GAP), vec2(PAD_SIZE, PAD_SIZE));
        let note = ROOT_KEY + n;
        let (resp, sounding) = key(app, format!("touch.pad{n}"), rect, note);
        widgets::button_face(&p, rect, &resp, t::RACK_BUTTON(), sounding);
        p.text(rect.center(), Align2::CENTER_CENTER, piano::key_name(note), t::font(10.0), if sounding { t::TEXT_DARK() } else { t::TEXT() });
    }

    // The keys, drawn as the piano roll draws its own: white ones side by side, the black ones
    // shorter and on top, so they are laid out (and hit) after them.
    let keys = Rect::from_min_max(pos2(area.left() + side + PAD, area.top()), area.max);
    widgets::sunken(&p, keys.expand(2.0), 2.0, t::BORDER());
    let notes = (0..OCTAVES * 12).map(|n| (n, matches!(n % 12, 1 | 3 | 6 | 8 | 10)));
    let mut white = 0.0;
    let mut black_keys = Vec::new();
    for (n, black) in notes {
        let left = keys.left() + white * WHITE_W;
        if black {
            black_keys.push((n, Rect::from_min_size(pos2(left - WHITE_W * 0.31, keys.top()), vec2(WHITE_W * 0.62, keys.height() * 0.62))));
            continue;
        }
        white += 1.0;
        let rect = Rect::from_min_size(pos2(left, keys.top()), vec2(WHITE_W, keys.height())).shrink2(vec2(0.5, 0.0));
        let (_, sounding) = key(app, format!("touch.key{}", ROOT_KEY + n), rect, ROOT_KEY + n);
        p.rect_filled(rect, egui::CornerRadius { nw: 0, ne: 0, sw: 2, se: 2 }, if sounding { t::ACCENT() } else { t::KEY_WHITE() });
        p.rect_filled(Rect::from_min_max(pos2(rect.left(), rect.bottom() - 3.0), rect.max), 0.0, egui::Color32::from_black_alpha(40));
        if n % 12 == 0 {
            p.text(rect.center_bottom() - vec2(0.0, 6.0), Align2::CENTER_BOTTOM, piano::key_name(ROOT_KEY + n), t::font(9.0), t::TEXT_DARK());
        }
    }
    for (n, rect) in black_keys {
        let (_, sounding) = key(app, format!("touch.key{}", ROOT_KEY + n), rect, ROOT_KEY + n);
        widgets::raised(&p, rect, 1.0, if sounding { t::ACCENT() } else { t::KEY_BLACK() }, false);
    }
    pressed
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::collections::BTreeSet;
    use std::rc::Rc;

    use loopcraft_engine::Session;
    use loopcraft_project::{ControllerLink, PITCH_BEND, PPQ, Target};
    use serde_json::Value;

    use loopcraft_midi::sync::{CLOCK, CONTINUE, Master, START, STOP};

    use super::*;
    use crate::Transport;
    use crate::midi::{MidiEvent, MidiInputHost, MidiOutputHost};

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
        let mut app = LoopcraftApp::new(Session::default()).with_midi_input(Box::new(feed.clone()));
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
        assert_eq!(app.session.project.controllers, [ControllerLink { channel: 0, cc: 7, target: Target::ChannelVolume { channel: 1 } }]);
        assert_eq!((volume(&app), app.session.revision), (1.0, revision + 1), "one command for the frame's sweep");
        announce(&mut app);
        assert_eq!(app.notice, "CC 7 (ch 1) now moves Kick volume");
        turn(&mut app, &[[0xB0, 7, 0]]);
        assert_eq!(volume(&app), 0.0);
        assert!(!app.session.can_undo(), "controller moves are not undo steps");

        // The pitch wheel and other MIDI channels are controllers of their own.
        app.exec("controller.learn", json!({"target": {"type": "tempo"}}));
        turn(&mut app, &[[0xE2, 0x7F, 0x7F]]);
        assert_eq!(app.session.project.controllers[1], ControllerLink { channel: 2, cc: PITCH_BEND, target: Target::Tempo });
        assert_eq!(app.session.project.tempo, loopcraft_project::TEMPO_RANGE.1);
        turn(&mut app, &[[0xB1, 7, 127]]);
        assert_eq!(volume(&app), 0.0, "controller 7 on another MIDI channel is not the linked one");

        // Switched off, the links stay and nothing follows them.
        app.exec("options.midiRemote", json!({"on": false}));
        turn(&mut app, &[[0xB0, 7, 127]]);
        assert_eq!((volume(&app), app.session.project.controllers.len()), (0.0, 2));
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
        app.midi_output();
    }

    #[test]
    fn the_midi_output_leaves_out_a_muted_groups_tracks_as_a_muted_tracks() {
        let mut s = Session::default();
        s.execute("channel.step", &json!({"channel": 0, "step": 0})).unwrap();
        s.execute("playlist.addClip", &json!({"track": 2, "start": 0})).unwrap();
        s.execute("playlist.groupTracks", &json!({"from": 1, "to": 2})).unwrap();
        assert!(!super::spans(&s.project, true, 0).is_empty());
        s.execute("playlist.trackGroup", &json!({"group": 1, "muted": true})).unwrap();
        assert!(super::spans(&s.project, true, 0).is_empty());
    }

    #[test]
    fn the_midi_output_gets_the_clock_and_each_note_of_the_playing_pattern_once() {
        let sent = Sent::default();
        let mut app = LoopcraftApp::new(Session::default()).with_midi_output(Box::new(sent.clone()));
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

        // Sync: start, then 24 clocks to the quarter note, timed by the output. Just short of a
        // second (the 49th clock is due at the second itself) is two quarter notes: 48.
        run(&mut app, "options.midiSync", json!({}));
        run(&mut app, "options.midiOutput", json!({}));
        run(&mut app, "transport.play", json!({}));
        for _ in 0..10 {
            advance(&mut app, &sent, 4790);
        }
        assert_eq!(sent.0.borrow()[0], [START]);
        assert_eq!(sent.take([START, CLOCK, CONTINUE, STOP]), [1, 48, 0, 0]);

        // The rest of the bar and the first quarter of the next lap: by then every note has
        // started and ended once, and the first one a second time, each on its channel's MIDI channel.
        run(&mut app, "transport.stop", json!({}));
        advance(&mut app, &sent, 0);
        assert_eq!(sent.take([STOP]), [1]);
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

        // A muted channel sends nothing; stopping mid-note ends the note; Play from there continues,
        // from the song position at the next sixteenth.
        run(&mut app, "transport.stop", json!({}));
        run(&mut app, "channel.set", json!({"channel": 0, "muted": true}));
        run(&mut app, "transport.seek", json!({"tick": 90}));
        advance(&mut app, &sent, 0);
        assert_eq!(sent.0.borrow().last(), Some(&vec![0xF2, 4, 0]), "a seek is a song position");
        sent.take([]);
        run(&mut app, "transport.play", json!({}));
        advance(&mut app, &sent, 2400);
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
    fn the_touch_controller_plays_and_records_through_the_selected_channel() {
        let mut session = Session::default();
        session.view.browser = false;
        let mut h = egui_kittest::Harness::builder().with_size(vec2(1400.0, 860.0)).build_eframe(|_| LoopcraftApp::new(session));
        h.run_steps(3);
        h.state_mut().exec("view.touchController", json!({}));
        h.state_mut().exec("view.remoteControl", json!({}));
        h.state_mut().exec("controller.link", json!({"target": {"type": "tempo"}, "cc": 1}));
        h.run_steps(3);
        let place = |h: &egui_kittest::Harness<'_, LoopcraftApp>, id: &str| {
            h.state().widgets.iter().rev().find(|(w, _)| w == id).unwrap_or_else(|| panic!("no control '{id}' on screen")).1
        };
        let button = |h: &mut egui_kittest::Harness<'_, LoopcraftApp>, at: egui::Pos2, pressed: bool| {
            h.event(egui::Event::PointerMoved(at));
            h.event(egui::Event::PointerButton { pos: at, button: egui::PointerButton::Primary, pressed, modifiers: egui::Modifiers::NONE });
            h.run_steps(3);
        };
        let voices = |h: &egui_kittest::Harness<'_, LoopcraftApp>| h.state().session.with_renderer(|r| r.voice_count());

        // A pad sounds while it is held, harder the lower it is pressed; step edit writes it down.
        h.state_mut().exec("options.stepEdit", json!({}));
        h.state_mut().exec("transport.record", json!({}));
        h.run_steps(2);
        let pad = place(&h, "touch.pad2");
        button(&mut h, pad.center_bottom() - vec2(0.0, 1.0), true);
        assert_eq!((h.state().controllers.touch, voices(&h)), (Some(ROOT_KEY + 2), 1));
        button(&mut h, pad.center_bottom() - vec2(0.0, 1.0), false);
        assert!(h.state().controllers.touch.is_none() && h.state().held.is_empty());
        // A black key lies over the white ones beside it.
        let key = place(&h, "touch.key61");
        button(&mut h, key.center_top() + vec2(0.0, 1.0), true);
        button(&mut h, key.center_top() + vec2(0.0, 1.0), false);
        let project = h.state().session.project.clone();
        let notes: Vec<(u8, f32)> = project.patterns[0].notes.values().flatten().map(|n| (n.key, n.vel)).collect();
        assert_eq!(notes.iter().map(|n| n.0).collect::<Vec<_>>(), [ROOT_KEY + 2, ROOT_KEY + 1]);
        assert!(notes[0].1 > 0.95 && notes[1].1 < SOFTEST + 0.05, "{notes:?}");

        // The Remote control window lists the link and removes it.
        assert!(place(&h, "remote.0").width() > 0.0);
        // A click is whole within one frame: the harness's frames are long, and a slow press is no click.
        let remove = place(&h, "remote.0.remove").center();
        h.event(egui::Event::PointerMoved(remove));
        for pressed in [true, false] {
            h.event(egui::Event::PointerButton { pos: remove, button: egui::PointerButton::Primary, pressed, modifiers: egui::Modifiers::NONE });
        }
        h.run_steps(3);
        assert!(h.state().session.project.controllers.is_empty());
    }

    #[test]
    fn program_change_messages_are_sent_to_the_midi_output_host() {
        let sent = Sent::default();
        let mut app = LoopcraftApp::new(Session::default()).with_midi_output(Box::new(sent.clone()));
        let run = |app: &mut LoopcraftApp, id: &str, p: Value| app.session.execute(id, &p).unwrap();

        run(&mut app, "options.midiOutput", json!({"on": true}));
        run(&mut app, "midi.programChange", json!({"channel": 4, "bank_msb": 0, "program": 19}));
        app.midi_output();
        assert_eq!(*sent.0.borrow(), vec![vec![0xB4, 0, 0], vec![0xC4, 19]]);
        sent.0.borrow_mut().clear();

        // Calling midi_output a second time does not replay drained messages.
        app.midi_output();
        assert!(sent.0.borrow().is_empty());

        // If MIDI output is switched off before the frame drains, queued messages are discarded.
        run(&mut app, "midi.programChange", json!({"channel": 4, "program": 6}));
        run(&mut app, "options.midiOutput", json!({"on": false}));
        app.midi_output();
        assert!(sent.0.borrow().is_empty());
    }
}
