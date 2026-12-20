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

use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender, SyncSender, TryRecvError};
use std::sync::{Arc, Mutex, OnceLock, PoisonError};
use std::time::{Duration, Instant};

use loopcraft_audio::midiout::MAX_OUTGOING;

/// A message from the audio callback and the moment it is due.
struct Timed {
    due: Instant,
    bytes: [u8; 3],
    len: usize,
}

/// To the thread that sends what the audio callback hands over; set by the first output made.
static LANE: OnceLock<SyncSender<Timed>> = OnceLock::new();

/// From the audio callback: `message` (three bytes at most) goes out at `due`. Never waits: with
/// no output made, or the lane full, it is dropped.
pub fn timed(due: Instant, message: &[u8]) {
    let mut bytes = [0; 3];
    let len = message.len().min(3);
    bytes[..len].copy_from_slice(&message[..len]);
    if let Some(lane) = LANE.get() {
        let _ = lane.try_send(Timed { due, bytes, len });
    }
}

/// Most messages kept waiting for their moment; more are dropped.
const MAX_WAITING: usize = 4 * MAX_OUTGOING;

/// The thread that holds each message until it is due, then sends it: in the order they are due,
/// and those due at once in the order they came.
fn lane(port: &Port, timed: &Receiver<Timed>) {
    let mut waiting: Vec<Timed> = Vec::new();
    loop {
        let now = Instant::now();
        waiting.sort_by_key(|t| t.due);
        let due = waiting.partition_point(|t| t.due <= now);
        for t in waiting.drain(..due) {
            send(port, &t.bytes[..t.len]);
        }
        let next = match waiting.first() {
            Some(first) => timed.recv_timeout(first.due.saturating_duration_since(now)),
            None => timed.recv().map_err(|_| RecvTimeoutError::Disconnected),
        };
        match next {
            Ok(t) if waiting.len() < MAX_WAITING => waiting.push(t),
            Ok(_) | Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => return,
        }
    }
}

use loopcraft_midi::sync::{Cue, Master};
use loopcraft_project::PPQ;
use loopcraft_ui_egui::midi::MidiOutputHost;
use midir::{MidiOutput, MidiOutputConnection};

/// The open port, shared with the sync thread; dropping the connection closes it.
type Port = Arc<Mutex<Option<MidiOutputConnection>>>;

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
        if LANE.get().is_none() {
            let (tx, rx) = mpsc::sync_channel(MAX_OUTGOING);
            let shared = port.clone();
            if std::thread::Builder::new().name("midi-out".into()).spawn(move || lane(&shared, &rx)).is_ok() {
                let _ = LANE.set(tx);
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
    // A port that was unplugged mid-song drops what is sent to it: the song plays on.
    if let Some(port) = port.lock().unwrap_or_else(PoisonError::into_inner).as_mut() {
        let _ = port.send(message);
    }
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

impl MidiOutputHost for MidirOut {
    fn ports(&self) -> Vec<String> {
        client().map(|c| c.ports().iter().filter_map(|port| c.port_name(port).ok()).collect()).unwrap_or_default()
    }

    fn open(&mut self, name: &str) -> Result<(), String> {
        let mut open = self.port.lock().unwrap_or_else(PoisonError::into_inner);
        *open = None;
        if name.is_empty() {
            return Ok(());
        }
        let client = client()?;
        let Some(port) = client.ports().into_iter().find(|port| client.port_name(port).is_ok_and(|n| n == name)) else { return Ok(()) };
        *open = Some(client.connect(&port, "loopcraft-out").map_err(|e| format!("{name}: {e}"))?);
        Ok(())
    }

    fn send(&mut self, message: &[u8]) {
        send(&self.port, message);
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
