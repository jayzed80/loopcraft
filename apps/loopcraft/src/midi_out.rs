//! MIDI output through midir: the port chosen in the settings window.
//!
//! The notes and the clock (with start, continue, stop and the song position) are the renderer's:
//! it notes each at the frame it falls on (`loopcraft_audio::midiout`), and the audio callback
//! hands each one here with the moment that frame is heard ([`timed`]: cpal's playback timestamp
//! for the block, plus the frames into it). midir sends at once and takes no timestamp on any
//! system, so a thread of ours ([`lane`]) holds each message until it is due and sends it then:
//! as close to its frame as the system's timers wake it (well under a millisecond on Linux and
//! macOS, about a millisecond on Windows). The time code has a thread of its own: told where the
//! transport is once a frame, it times it itself (`loopcraft_midi::sync::Master`).
//!
//! Each message is for the port open when it was handed over: one still waiting when another
//! port is chosen is not sent to the new one, and the old one is sent a note off for each note it
//! still sounds, and a stop if it was started, before it is closed. A full queue turns down note
//! ons and the clock, never a note's end; the renderer is told ([`timed`]). What no audio callback
//! takes comes from the interface ([`MidirOut::send`]) once the lane is empty ([`Lane::busy`]).

use std::sync::atomic::{AtomicU16, AtomicU64, AtomicUsize, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender, SyncSender, TryRecvError};
use std::sync::{Arc, Mutex, OnceLock, PoisonError};
use std::time::{Duration, Instant};

use loopcraft_audio::midiout::MAX_OUTGOING;

/// A message from the audio callback, the moment it is due, and the port it is for ([`OPENED`]).
struct Timed {
    due: Instant,
    bytes: [u8; 3],
    len: usize,
    port: u64,
}

impl Timed {
    fn message(&self) -> &[u8] {
        &self.bytes[..self.len.min(3)]
    }
}

/// The way from the audio callback to the thread that sends what it hands over.
struct Lane {
    /// To the thread; set by the first output made.
    to: OnceLock<SyncSender<Timed>>,
    /// Messages handed over and not yet sent (or dropped) by the thread, waiting ones included.
    queued: AtomicUsize,
    /// What the lane owes.
    ledger: Ledger,
}

static LANE: Lane = Lane::new();
/// How many ports have been opened: the one open now is the last.
static OPENED: AtomicU64 = AtomicU64::new(0);

/// The note offs still owed: one for each note on let in (or sent past the lane,
/// [`Lane::direct`]) whose note off has not come,
/// by MIDI channel and key. A note on (or the clock) is only let in with room left for all of
/// them and a stop, and a stop only with room left for all of them, so a note off always finds
/// room, and so does the stop after anything that starts a device; a note off whose note on was
/// never let in is not let in either.
struct Ledger {
    owed: [AtomicU16; 16 * 128],
    owing: AtomicUsize,
}

impl Ledger {
    const fn new() -> Ledger {
        Ledger { owed: [const { AtomicU16::new(0) }; 16 * 128], owing: AtomicUsize::new(0) }
    }

    /// Whether `message` is let in where `queued` are queued of `cap`. (One thread at a time:
    /// what comes from the renderer is handed over under its lock.)
    fn admit(&self, queued: usize, cap: usize, message: &[u8]) -> bool {
        let owing = self.owing.load(Ordering::Acquire);
        let owed = |status: u8, key: u8| self.owed.get(usize::from(status & 0x0F) * 128 + usize::from(key & 0x7F));
        match *message {
            [status, key, vel] if status & 0xF0 == 0x90 && vel > 0 => {
                // Room for it, its note off, every note off owed and a stop.
                let Some(owed) = owed(status, key).filter(|o| o.load(Ordering::Acquire) < u16::MAX) else { return false };
                if queued.saturating_add(owing).saturating_add(3) > cap {
                    return false;
                }
                owed.fetch_add(1, Ordering::AcqRel);
                self.owing.fetch_add(1, Ordering::AcqRel);
                true
            }
            [status, key, _] if matches!(status & 0xF0, 0x80 | 0x90) => {
                let Some(owed) = owed(status, key).filter(|o| o.load(Ordering::Acquire) > 0) else { return false };
                owed.fetch_sub(1, Ordering::AcqRel);
                self.owing.fetch_sub(1, Ordering::AcqRel);
                queued < cap
            }
            // (One refused has one let in before it and nothing that starts a device since.)
            [0xFC] => queued.saturating_add(owing).saturating_add(1) <= cap,
            _ => queued.saturating_add(owing).saturating_add(2) <= cap,
        }
    }
}

impl Lane {
    const fn new() -> Lane {
        Lane { to: OnceLock::new(), queued: AtomicUsize::new(0), ledger: Ledger::new() }
    }

    /// Hands `message` over, to go out at `due`: whether there was room for it. With no output
    /// made it goes nowhere, and there is nothing to make up for.
    fn hand(&self, due: Instant, message: &[u8]) -> bool {
        let mut bytes = [0; 3];
        let len = message.len().min(3);
        bytes[..len].copy_from_slice(&message[..len]);
        let Some(to) = self.to.get() else { return true };
        let taken = self.ledger.admit(self.queued.fetch_add(1, Ordering::AcqRel), MAX_WAITING, message)
            && to.try_send(Timed { due, bytes, len, port: OPENED.load(Ordering::Acquire) }).is_ok();
        if !taken {
            self.queued.fetch_sub(1, Ordering::AcqRel);
        }
        taken
    }

    /// Whether something handed over has still to be sent.
    fn busy(&self) -> bool {
        self.queued.load(Ordering::Acquire) > 0
    }

    /// Sends `message` at once, past the lane: nothing of the renderer's while the lane is
    /// [`Lane::busy`]. The lane lets in the end of a note started here, and owes none for one ended here.
    fn direct(&self, port: &Port, message: &[u8]) {
        if matches!(message, [status, _, _] if matches!(status & 0xF0, 0x80 | 0x90)) {
            self.ledger.admit(0, usize::MAX, message);
        }
        send(port, message);
    }

    /// Sends what of `waiting` is due by `now`, and answers when the next one is.
    fn deliver(&self, port: &Port, waiting: &mut Waiting, now: Instant) -> Option<Instant> {
        waiting.send(now, |t| {
            send_to(port, Some(t.port), t.message());
            // (Counted before it was handed over, so this never goes below 0.)
            self.queued.fetch_sub(1, Ordering::AcqRel);
        })
    }
}

/// From the audio callback: `message` (three bytes at most) goes out at `due`. Never waits:
/// answers whether the lane had room for it (it always has for a note's end, or stop).
pub fn timed(due: Instant, message: &[u8]) -> bool {
    LANE.hand(due, message)
}

/// Most messages handed to the lane and not yet sent ([`Lane::queued`]); more are not let in ([`Ledger`]).
const MAX_WAITING: usize = 4 * MAX_OUTGOING;

/// What the lane holds until it is due: no more than [`MAX_WAITING`], as the lane lets in. Messages
/// come in the order the renderer noted them and go out in it. Each audio callback works out when
/// its block is heard for itself, and a later block's may come out a little early: a message is
/// due no sooner than the one before it, or a note off or stop could pass the note on or start it
/// is for. That holds for one port: what waits for a port closed since holds nothing up.
#[derive(Default)]
struct Waiting {
    held: std::collections::VecDeque<Timed>,
    /// When the last message taken is due, and the port it is for.
    last: Option<(Instant, u64)>,
}

impl Waiting {
    fn take(&mut self, mut t: Timed) {
        t.due = self.last.filter(|(_, port)| *port == t.port).map_or(t.due, |(last, _)| last.max(t.due));
        self.last = Some((t.due, t.port));
        self.held.push_back(t);
    }

    /// Sends what is due by `now`, in the order it came, and at once what is for a port before the
    /// last one taken for: that port is closed, and [`send_to`] drops it. Answers when the next
    /// one is due.
    fn send(&mut self, now: Instant, mut send: impl FnMut(&Timed)) -> Option<Instant> {
        let newest = self.last.map(|(_, port)| port);
        while let Some(t) = self.held.pop_front_if(|t| t.due <= now || Some(t.port) != newest) {
            send(&t);
        }
        self.held.front().map(|t| t.due)
    }
}

/// The thread that holds each message until it is due, then sends it to the port it is for.
fn lane(port: &Port, timed: &Receiver<Timed>) {
    let mut waiting = Waiting::default();
    loop {
        let next = LANE.deliver(port, &mut waiting, Instant::now());
        // Sending takes time: the wait is from after it.
        let next = match next {
            Some(due) => timed.recv_timeout(due.saturating_duration_since(Instant::now())),
            None => timed.recv().map_err(|_| RecvTimeoutError::Disconnected),
        };
        match next {
            Ok(t) => waiting.take(t),
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => return,
        }
    }
}

use loopcraft_midi::sync::{Cue, Master};
use loopcraft_project::PPQ;
use loopcraft_ui_egui::midi::MidiOutputHost;
use midir::{MidiOutput, MidiOutputConnection};

/// Where the messages go: a port, or a test's stand-in.
trait Sink: Send {
    fn send(&mut self, message: &[u8]);
}

impl Sink for MidiOutputConnection {
    fn send(&mut self, message: &[u8]) {
        // A port that was unplugged mid-song drops what is sent to it: the song plays on.
        let _ = MidiOutputConnection::send(self, message);
    }
}

/// The open port: which one it is ([`OPENED`]), whether what follows its clock was started (or
/// continued) and not stopped since, and the notes it sounds (how many note ons of each key are
/// not let go yet, by channel: a device may play each on a voice of its own).
struct Open {
    sink: Box<dyn Sink>,
    number: u64,
    rolling: bool,
    sounding: [[u16; 128]; 16],
}

/// The open port, shared with the sync thread and the lane; dropping the connection closes it.
type Port = Arc<Mutex<Option<Open>>>;

pub struct MidirOut {
    port: Port,
    /// To the sync thread: each cue and when it was given; `None` when the thread would not start.
    sync: Option<Sender<(Cue, Instant)>>,
    /// Whether the last cue had anything to send: while nothing is, the thread is not woken.
    syncing: bool,
}

impl Default for MidirOut {
    fn default() -> Self {
        let port = Port::default();
        let (tx, rx) = mpsc::channel();
        let (shared, epoch) = (port.clone(), Instant::now());
        let started = std::thread::Builder::new().name("midi-sync".into()).spawn(move || sync(&shared, &rx, epoch));
        // The renderer's messages: one lane, for the first output made (the app makes one).
        if LANE.to.get().is_none() {
            let (tx, rx) = mpsc::sync_channel(MAX_WAITING);
            let shared = port.clone();
            if std::thread::Builder::new().name("midi-out".into()).spawn(move || lane(&shared, &rx)).is_ok() {
                let _ = LANE.to.set(tx);
            }
        }
        MidirOut { port, sync: started.is_ok().then_some(tx), syncing: false }
    }
}

/// A fresh client: midir gives one away with every connection it makes.
fn client() -> Result<MidiOutput, String> {
    MidiOutput::new("LoopCraft").map_err(|e| e.to_string())
}

fn send(port: &Port, message: &[u8]) {
    send_to(port, None, message);
}

/// Sends `message` to the open port if it is port `number` (any, for `None`), and notes what it
/// sounds. The end of a note the port does not sound is not sent: it is for a note of the port
/// before, which was let go as that closed, and could cut off a key the device plays for another.
fn send_to(port: &Port, number: Option<u64>, message: &[u8]) {
    let mut open = port.lock().unwrap_or_else(PoisonError::into_inner);
    let Some(open) = open.as_mut().filter(|open| number.is_none_or(|n| n == open.number)) else { return };
    if let [status, key, vel] = *message
        && matches!(status & 0xF0, 0x80 | 0x90)
        && let Some(count) = open.sounding.get_mut(usize::from(status & 0x0F)).and_then(|keys| keys.get_mut(usize::from(key & 0x7F)))
    {
        let starts = status & 0xF0 == 0x90 && vel > 0;
        if !starts && *count == 0 {
            return;
        }
        *count = if starts { count.saturating_add(1) } else { count.saturating_sub(1) };
    }
    match *message {
        [0xFA | 0xFB] => open.rolling = true,
        [0xFC] => open.rolling = false,
        _ => {}
    }
    open.sink.send(message);
}

/// Closes the open port, after a note off for each note it still sounds and a stop if it was
/// started (its own may still wait in the lane, which no longer sends it), and opens `sink` (none
/// for no port) in its place: what was handed over for the old one is not sent to it.
fn switch(port: &Port, sink: Option<Box<dyn Sink>>) {
    let mut open = port.lock().unwrap_or_else(PoisonError::into_inner);
    if let Some(mut old) = open.take() {
        for (channel, keys) in (0u8..).zip(old.sounding) {
            for (key, count) in (0u8..).zip(keys) {
                for _ in 0..count {
                    old.sink.send(&[0x80 | channel, key, 0]);
                }
            }
        }
        if old.rolling {
            old.sink.send(&[0xFC]);
        }
    }
    let number = OPENED.fetch_add(1, Ordering::AcqRel).wrapping_add(1);
    *open = sink.map(|sink| Open { sink, number, rolling: false, sounding: [[0; 128]; 16] });
}

/// The sync thread: asleep until a cue says there is something to time, then awake every
/// millisecond for what is due, until the app lets go of it.
fn sync(port: &Port, cues: &Receiver<(Cue, Instant)>, epoch: Instant) {
    let secs = |at: Instant| at.saturating_duration_since(epoch).as_secs_f64();
    let mut master = Master::new(PPQ);
    let mut out = |message: &[u8]| send(port, message);
    loop {
        let next = if master.next_due().is_some() { cues.try_recv() } else { cues.recv().map_err(|_| TryRecvError::Disconnected) };
        match next {
            Ok((cue, at)) => master.cue(cue, secs(at), &mut out),
            Err(TryRecvError::Disconnected) => return,
            Err(TryRecvError::Empty) => {
                let now = secs(Instant::now());
                master.due(now, &mut out);
                // A millisecond at most, so a cue that comes meanwhile waits no longer.
                let wait = master.next_due().map_or(0.0, |next| next - now).clamp(0.0, 0.001);
                std::thread::sleep(Duration::try_from_secs_f64(wait).unwrap_or(Duration::ZERO));
            }
        }
    }
}

fn send_patch(name: &str, messages: &[Vec<u8>], mut send: impl FnMut(&[u8]) -> Result<(), midir::SendError>) -> Result<(), String> {
    for message in messages {
        send(message).map_err(|e| format!("{name}: {e}"))?;
    }
    Ok(())
}

impl MidiOutputHost for MidirOut {
    fn ports(&self) -> Vec<String> {
        client().map(|c| c.ports().iter().filter_map(|port| c.port_name(port).ok()).collect()).unwrap_or_default()
    }

    fn open(&mut self, name: &str) -> Result<(), String> {
        switch(&self.port, None);
        if name.is_empty() {
            return Ok(());
        }
        let client = client()?;
        let Some(port) = client.ports().into_iter().find(|port| client.port_name(port).is_ok_and(|n| n == name)) else { return Ok(()) };
        let connection = client.connect(&port, "loopcraft-out").map_err(|e| format!("{name}: {e}"))?;
        switch(&self.port, Some(Box::new(connection)));
        Ok(())
    }

    fn send(&mut self, message: &[u8]) {
        LANE.direct(&self.port, message);
    }

    fn waiting(&self) -> bool {
        LANE.busy()
    }

    fn send_to(&mut self, name: &str, messages: &[Vec<u8>]) -> Result<(), String> {
        let client = client()?;
        let Some(port) = client.ports().into_iter().find(|port| client.port_name(port).is_ok_and(|n| n == name)) else { return Ok(()) };
        // A connection of its own, closed when dropped: the sync thread keeps the playback port.
        let mut out = client.connect(&port, "loopcraft-out").map_err(|e| format!("{name}: {e}"))?;
        send_patch(name, messages, |message| out.send(message))
    }

    fn cue(&mut self, cue: Cue) {
        // The last cue with nothing to send still goes: it is what stops the devices that follow.
        let syncing = cue.clock || cue.timecode.is_some();
        if let Some(tx) = self.sync.as_ref().filter(|_| syncing || self.syncing) {
            let _ = tx.send((cue, Instant::now()));
        }
        self.syncing = syncing;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A device that keeps what it is sent.
    struct Fake(Arc<Mutex<Vec<Vec<u8>>>>);

    impl Sink for Fake {
        fn send(&mut self, message: &[u8]) {
            self.0.lock().unwrap().push(message.to_vec());
        }
    }

    #[test]
    fn a_full_queue_still_takes_the_end_of_every_note_and_stop() {
        // The lane fills with note ons (and the clock) that nothing drains: as many as it lets in.
        let (ledger, cap) = (Ledger::new(), MAX_OUTGOING);
        let mut queued = 0;
        for i in 0..2 * cap {
            let message = if i % 2 == 0 { vec![0x90 | (i % 16) as u8, (i / 16 % 128) as u8, 100] } else { vec![0xF8] };
            queued += usize::from(ledger.admit(queued, cap, &message));
        }
        let ons = ledger.owing.load(Ordering::Acquire);
        assert!(ons > 256 && queued < cap, "{ons} {queued}");
        // Stopped again and again, with a restart refused between: the stops never take the room
        // the note offs need.
        for _ in 0..3 {
            queued += usize::from(ledger.admit(queued, cap, &[0xFC]));
            queued += usize::from(ledger.admit(queued, cap, &[0xFB]));
        }
        // Each of them still gets its note off; a note off with no note on let in does not.
        assert!(!ledger.admit(queued, cap, &[0x8F, 127, 0]));
        for i in (0..2 * cap).step_by(2).take(ons) {
            assert!(ledger.admit(queued, cap, &[0x80 | (i % 16) as u8, (i / 16 % 128) as u8, 0]), "note off {i}");
            queued += 1;
        }
        // Never more let in than the lane holds (what waits for its time is counted until sent).
        assert!(queued <= cap, "{queued}");
    }

    #[test]
    fn a_device_started_since_the_last_stop_can_always_be_stopped() {
        let (ledger, cap) = (Ledger::new(), 8);
        let mut queued = 0;
        queued += usize::from(ledger.admit(queued, cap, &[0x90, 60, 100]));
        while ledger.admit(queued, cap, &[0xF8]) {
            queued += 1;
        }
        assert!(ledger.admit(queued, cap, &[0xFC]));
        queued += 1;
        // Nothing started since: a second stop is not needed, and the note off still fits.
        assert!(!ledger.admit(queued, cap, &[0xFC]));
        assert!(ledger.admit(queued, cap, &[0x80, 60, 0]));
        assert!(queued < cap);
    }

    #[test]
    fn a_block_said_to_be_heard_early_sends_nothing_before_the_block_ahead_of_it() {
        // 128-frame blocks at 48 kHz. The first is heard with 240 frames of look-ahead (5 ms), its
        // note on and start due then; the look-ahead goes, and the second callback, 2.6 ms on (not
        // 2.667), notes a note off and a stop due 112 frames (2.333 ms) into its block: at 4.933 ms.
        let start = Instant::now();
        let at = |ms: f64| start + Duration::from_secs_f64(ms / 1000.0);
        let timed = |due, message: [u8; 3], len| Timed { due, bytes: message, len, port: 0 };
        let mut waiting = Waiting::default();
        waiting.take(timed(at(5.0), [0xFA, 0, 0], 1));
        waiting.take(timed(at(5.0), [0x90, 60, 100], 3));
        waiting.take(timed(at(2.6 + 112.0 / 48.0), [0x80, 60, 0], 3));
        waiting.take(timed(at(2.6 + 112.0 / 48.0), [0xFC, 0, 0], 1));
        let mut sent = Vec::new();
        assert_eq!(waiting.send(at(4.95), |t| sent.push(t.bytes[0])), Some(at(5.0)));
        assert!(sent.is_empty(), "{sent:x?}");
        assert_eq!(waiting.send(at(5.0), |t| sent.push(t.bytes[0])), None);
        assert_eq!(sent, [0xFA, 0x90, 0x80, 0xFC]);
        // What comes later is due when it says.
        waiting.take(timed(at(9.0), [0xF8, 0, 0], 1));
        assert_eq!(waiting.send(at(8.9), |_| panic!("early")), Some(at(9.0)));
    }

    #[test]
    fn what_comes_past_the_lane_goes_after_what_waits_in_it() {
        let start = Instant::now();
        let at = |ms: u64| start + Duration::from_millis(ms);
        let (lane, waiting) = (Lane::new(), &mut Waiting::default());
        let (tx, rx) = mpsc::sync_channel(MAX_WAITING);
        lane.to.set(tx).unwrap();
        let (device, port) = (Arc::new(Mutex::new(Vec::new())), Port::default());
        // (Not [`switch`]: the number of the port open last is every test's.)
        *port.lock().unwrap() = Some(Open { sink: Box::new(Fake(device.clone())), number: 7, rolling: false, sounding: [[0; 128]; 16] });
        let take = |waiting: &mut Waiting| rx.try_iter().for_each(|t| waiting.take(Timed { port: 7, ..t }));
        // The last callback before the audio stops hands over a start and a note on, due in 200 ms.
        assert!(!lane.busy(), "empty: what comes past it goes at once");
        assert!(lane.hand(at(200), &[0xFA]) && lane.hand(at(200), &[0x90, 60, 100]));
        assert!(lane.busy(), "handed over and not yet taken by the thread");
        take(waiting);
        // Due or overdue, it is busy until they are sent: the interface keeps the note off and stop.
        assert_eq!(lane.deliver(&port, waiting, at(150)), Some(at(200)));
        assert!(lane.busy() && device.lock().unwrap().is_empty());
        assert_eq!(lane.deliver(&port, waiting, at(500)), None);
        assert!(!lane.busy());
        lane.direct(&port, &[0x80, 60, 0]);
        lane.direct(&port, &[0xFC]);
        assert_eq!(*device.lock().unwrap(), [vec![0xFA], vec![0x90, 60, 100], vec![0x80, 60, 0], vec![0xFC]]);
        // The lane owes no note off for the one ended past it; it takes that of one started past it.
        assert_eq!(lane.ledger.owing.load(Ordering::Acquire), 0);
        lane.direct(&port, &[0x90, 62, 100]);
        assert!(lane.hand(at(600), &[0x80, 62, 0]));
        take(waiting);
        lane.deliver(&port, waiting, at(600));
        assert_eq!(device.lock().unwrap()[4..], [vec![0x90, 62, 100], vec![0x80, 62, 0]]);
    }

    #[test]
    fn a_port_that_was_started_is_stopped_as_it_closes() {
        let device = Arc::new(Mutex::new(Vec::new()));
        for (messages, stops) in [(&[0xFA][..], 1), (&[0xFB, 0xF8], 1), (&[0xFA, 0xFC], 1), (&[0xF8], 0)] {
            let port = Port::default();
            *port.lock().unwrap() = Some(Open { sink: Box::new(Fake(device.clone())), number: 7, rolling: false, sounding: [[0; 128]; 16] });
            for message in messages {
                send_to(&port, None, &[*message]);
            }
            // (A stop still in the lane would be for this port, and is dropped once it is closed.)
            switch(&port, None);
            let sent = std::mem::take(&mut *device.lock().unwrap());
            assert_eq!(sent.iter().filter(|m| **m == [0xFC]).count(), stops, "{messages:x?}: {sent:x?}");
        }
    }

    #[test]
    fn a_message_goes_only_to_the_port_it_was_for_and_the_old_one_is_let_go() {
        let (a, b) = (Arc::new(Mutex::new(Vec::new())), Arc::new(Mutex::new(Vec::new())));
        let port = Port::default();
        switch(&port, Some(Box::new(Fake(a.clone()))));
        let first = port.lock().unwrap().as_ref().map(|open| open.number).unwrap();
        send_to(&port, Some(first), &[0x91, 60, 100]);
        switch(&port, Some(Box::new(Fake(b.clone()))));
        // Still waiting for the old port when the new one opened: its end and a later note go nowhere new.
        send_to(&port, Some(first), &[0x81, 60, 0]);
        send_to(&port, Some(first), &[0x91, 62, 100]);
        assert_eq!(*a.lock().unwrap(), [vec![0x91, 60, 100], vec![0x81, 60, 0]]);
        assert!(b.lock().unwrap().is_empty());
        // A key struck twice and let go once: the old port is let go of the other one as it closes.
        let second = port.lock().unwrap().as_ref().map(|open| open.number).unwrap();
        send_to(&port, Some(second), &[0x92, 64, 100]);
        send_to(&port, Some(second), &[0x92, 64, 100]);
        send_to(&port, Some(second), &[0x82, 64, 0]);
        switch(&port, None);
        let offs = b.lock().unwrap().iter().filter(|m| **m == [0x82, 64, 0]).count();
        assert_eq!(offs, 2);
    }

    #[test]
    fn the_end_of_a_note_of_the_port_before_is_not_sent_to_the_next() {
        let (a, b) = (Arc::new(Mutex::new(Vec::new())), Arc::new(Mutex::new(Vec::new())));
        let port = Port::default();
        switch(&port, Some(Box::new(Fake(a.clone()))));
        send_to(&port, None, &[0x90, 60, 100]);
        switch(&port, Some(Box::new(Fake(b.clone()))));
        // The renderer ended the note before the switch, and the first callback after it hands the
        // note off over: for the new port by then, by its number, or sent at once.
        let number = port.lock().unwrap().as_ref().map(|open| open.number);
        send_to(&port, number, &[0x80, 60, 0]);
        send_to(&port, None, &[0x90, 60, 0]);
        assert_eq!(*a.lock().unwrap(), [vec![0x90, 60, 100], vec![0x80, 60, 0]]);
        assert!(b.lock().unwrap().is_empty());
        // Its own notes still end there.
        send_to(&port, number, &[0x90, 60, 100]);
        send_to(&port, number, &[0x80, 60, 0]);
        assert_eq!(*b.lock().unwrap(), [vec![0x90, 60, 100], vec![0x80, 60, 0]]);
    }

    #[test]
    fn what_waits_for_a_closed_port_does_not_hold_up_the_next() {
        let start = Instant::now();
        let at = |ms: u64| start + Duration::from_millis(ms);
        let timed = |due, message: [u8; 3], port| Timed { due, bytes: message, len: 3, port };
        let mut waiting = Waiting::default();
        waiting.take(timed(at(200), [0x90, 60, 100], 1));
        let mut sent = Vec::new();
        assert_eq!(waiting.send(at(0), |t| sent.push((t.port, t.bytes[1]))), Some(at(200)));
        assert!(sent.is_empty(), "{sent:?}");
        // Another port opens, and its first note is due before that: the old one is given up at
        // once (counted out of the lane, and dropped as it is sent), the new one goes when it is due.
        waiting.take(timed(at(10), [0x90, 64, 100], 2));
        assert_eq!(waiting.send(at(5), |t| sent.push((t.port, t.bytes[1]))), Some(at(10)));
        assert_eq!(sent, [(1, 60)]);
        assert_eq!(waiting.send(at(10), |t| sent.push((t.port, t.bytes[1]))), None);
        assert_eq!(sent, [(1, 60), (2, 64)]);
    }

    #[test]
    fn a_failed_bank_select_stops_the_patch_and_names_the_port() {
        let patch = [vec![0xB0, 0, 4], vec![0xB0, 32, 3], vec![0xC0, 19]];
        let mut attempted = Vec::new();
        let error = send_patch("Synth B", &patch, |message| {
            attempted.push(message.to_vec());
            if message == patch[1] { Err(midir::SendError::Other("disconnected")) } else { Ok(()) }
        })
        .unwrap_err();
        assert_eq!(attempted, patch[..2]);
        assert!(error.contains("Synth B") && error.contains("disconnected"), "{error}");
    }
}
