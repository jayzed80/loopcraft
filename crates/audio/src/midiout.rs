//! What goes to a MIDI output port, at the frame it falls on: the notes the song starts and ends,
//! and with sync on the clock (24 to the quarter note), start, continue, stop and the song
//! position, from the MIDI 1.0 specification's channel voice, System Real Time and System Common
//! message tables. The renderer notes each message as it renders the frame it belongs to
//! ([`Outgoing::at`], frames from the start of the [`crate::Renderer::render`] call), so a host
//! that drains them after each call ([`crate::Renderer::drain_midi`]) knows exactly when each one
//! is due: the block's own time plus `at` frames.
//!
//! The list is bounded and kept in order of `at`; it is never grown on the audio thread. What
//! does not fit is dropped (a note on is never kept without room for its note off).

/// MIDI 1.0 System Real Time and System Common status bytes.
const CLOCK: u8 = 0xF8;
const START: u8 = 0xFA;
const CONTINUE: u8 = 0xFB;
const STOP: u8 = 0xFC;
const SONG_POSITION: u8 = 0xF2;

/// Messages kept between drains: a few blocks' worth of a busy song.
pub const MAX_OUTGOING: usize = 1024;
/// Notes kept sounding at once; a note past this is not sent.
const MAX_HELD: usize = 256;
/// Room kept free in the list for the note offs of the notes that sound.
const SPARE: usize = 16;

/// One message for the MIDI output, `at` frames into the render call it came from (between calls,
/// at 0 of the next one): status byte first, `len` bytes of `bytes`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Outgoing {
    pub at: u32,
    pub bytes: [u8; 3],
    pub len: u8,
}

impl Outgoing {
    /// The message as it goes on the wire.
    pub fn message(&self) -> &[u8] {
        &self.bytes[..usize::from(self.len.min(3))]
    }
}

/// A note sent and not ended yet: its MIDI channel and key, and the frame it ends at, from the
/// start of the block being rendered.
#[derive(Clone, Copy, Debug)]
struct Held {
    channel: u8,
    key: u8,
    off: f64,
}

/// The renderer's MIDI output: what is switched on, what sounds, and where the sync is.
#[derive(Debug)]
pub(crate) struct MidiOut {
    /// Send the notes.
    pub notes: bool,
    /// Send the clock, start, continue, stop and the song position.
    pub sync: bool,
    pub out: Vec<Outgoing>,
    held: Vec<Held>,
    /// Frames into the render call the block being rendered starts at; 0 between calls.
    pub base: usize,
    /// A render call is under way.
    pub rendering: bool,
    /// The devices that follow were started (or continued) and not stopped since.
    rolling: bool,
    /// Started moving, the song tick at which the continue (or start) goes out: the next sixteenth.
    waiting: Option<f64>,
    /// Ticks played since the last clock, while the clock goes out.
    since: f64,
    /// Ticks to the quarter note.
    ppq: f64,
}

impl MidiOut {
    pub fn new(ppq: u32) -> MidiOut {
        MidiOut {
            notes: false,
            sync: false,
            out: Vec::with_capacity(MAX_OUTGOING),
            held: Vec::with_capacity(MAX_HELD),
            base: 0,
            rendering: false,
            rolling: false,
            waiting: None,
            since: 0.0,
            ppq: f64::from(ppq.max(1)),
        }
    }

    /// Notes `message` at frame `at` of the block, after what is already noted at or before it.
    /// Dropped when the list is full, or (`room`) has less than its spare room left.
    fn push(&mut self, at: f64, message: &[u8], room: usize) -> bool {
        if self.out.len() + room >= MAX_OUTGOING || message.is_empty() {
            return false;
        }
        // (A frame worked out from ticks may land a hair before the frame it is: it is that frame.)
        let at = (self.base as f64 + if at.is_finite() { at.max(0.0) + 1e-6 } else { 0.0 }).min(f64::from(u32::MAX)) as u32;
        // Between render calls, after all that is still to be drained.
        let at = if self.rendering { at } else { self.out.last().map_or(at, |o| o.at.max(at)) };
        let mut bytes = [0; 3];
        let len = message.len().min(3);
        bytes[..len].copy_from_slice(&message[..len]);
        let place = self.out.partition_point(|o| o.at <= at);
        self.out.insert(place, Outgoing { at, bytes, len: len as u8 });
        true
    }

    /// A note the song starts at frame `at` of the block, held for `gate` frames: on MIDI channel
    /// `channel` (its place in the rack, round 16), velocity 0..1.
    pub fn note(&mut self, channel: usize, key: u8, vel: f32, at: usize, gate: f64) {
        if !self.notes || self.held.len() >= MAX_HELD {
            return;
        }
        let (channel, key) = ((channel % 16) as u8, key.min(127));
        let vel = if vel.is_finite() { (vel * 127.0).round().clamp(1.0, 127.0) as u8 } else { 100 };
        if self.push(at as f64, &[0x90 | channel, key, vel], SPARE + self.held.len()) {
            let gate = if gate.is_finite() { gate.max(0.0) } else { f64::INFINITY };
            self.held.push(Held { channel, key, off: at as f64 + gate });
        }
    }

    /// The notes that end inside a block of `frames` go; the rest are moved on by it.
    pub fn ended(&mut self, frames: usize) {
        let block = frames as f64;
        let mut i = 0;
        while let Some(&held) = self.held.get(i) {
            if held.off < block {
                self.push(held.off, &[0x80 | held.channel, held.key, 0], 0);
                self.held.swap_remove(i);
            } else {
                self.held[i].off -= block;
                i += 1;
            }
        }
    }

    /// A tempo change: what is left of each note is as many ticks as before (`by` the old ticks a
    /// frame over the new).
    pub fn stretch(&mut self, by: f64) {
        for held in self.held.iter_mut().filter(|h| h.off.is_finite() && h.off > 0.0) {
            held.off *= by;
        }
    }

    /// Every note ends now, and the devices that follow stop: the song stopped, or jumped.
    pub fn release(&mut self, at: f64) {
        self.silence(at);
        self.halt(at);
    }

    /// Every note ends now.
    pub fn silence(&mut self, at: f64) {
        while let Some(held) = self.held.pop() {
            self.push(at, &[0x80 | held.channel, held.key, 0], 0);
        }
    }

    /// The devices that follow stop, if they were started.
    pub fn halt(&mut self, at: f64) {
        if std::mem::take(&mut self.rolling) {
            self.push(at, &[STOP], 0);
        }
        self.waiting = None;
    }

    /// The song moves through `n` frames from frame `frame` of the block, from song tick `pos`,
    /// `tps` ticks a frame. Starting to move, the devices that follow are told where it is and
    /// continue at the next sixteenth (start, from the top of the song); then the clock goes every
    /// 24th of a quarter note played, through loops and all.
    pub fn moved(&mut self, frame: usize, n: usize, pos: f64, tps: f64) {
        if !self.sync {
            self.halt(frame as f64);
            return;
        }
        if !(tps.is_finite() && tps > 0.0 && pos.is_finite()) {
            return;
        }
        let sixteenth = self.ppq / 4.0;
        if !self.rolling && self.waiting.is_none() {
            self.waiting = Some((pos / sixteenth - 1e-6).ceil().max(0.0) * sixteenth);
        }
        let ticks = n as f64 * tps;
        let mut from = 0.0;
        if let Some(at) = self.waiting {
            // A song that wrapped before reaching it goes on from where it landed.
            let at = if at < pos - 1e-6 { (pos / sixteenth - 1e-6).ceil().max(0.0) * sixteenth } else { at };
            if at - pos >= ticks {
                self.waiting = Some(at);
                return;
            }
            let frames = (at - pos) / tps;
            let sixteenths = (at / sixteenth).round().clamp(0.0, 16383.0) as u16;
            let status = if sixteenths == 0 {
                START
            } else {
                self.push(frame as f64 + frames, &[SONG_POSITION, (sixteenths & 0x7F) as u8, (sixteenths >> 7) as u8], SPARE);
                CONTINUE
            };
            if !self.push(frame as f64 + frames, &[status], SPARE) {
                return;
            }
            (self.rolling, self.waiting, from) = (true, None, at - pos);
            // The first clock goes with the start.
            self.since = self.ppq / 24.0;
        }
        let every = self.ppq / 24.0;
        let mut due = from + (every - self.since).max(0.0);
        while due < ticks - 1e-9 {
            self.push(frame as f64 + due / tps, &[CLOCK], SPARE);
            due += every;
        }
        self.since = every - (due - ticks);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn messages_keep_their_frame_and_order_and_the_list_never_grows() {
        let mut m = MidiOut::new(96);
        m.rendering = true;
        m.notes = true;
        m.note(17, 60, 1.0, 10, 5.0);
        m.note(0, 200, f32::NAN, 2, f64::INFINITY);
        m.ended(8);
        let sent: Vec<_> = m.out.iter().map(|o| (o.at, o.message().to_vec())).collect();
        assert_eq!(sent, [(2, vec![0x90, 127, 100]), (10, vec![0x91, 60, 127])]);
        // Ended in the next block, 7 frames into it; the held one only at the stop.
        m.out.clear();
        m.base = 100;
        m.ended(8);
        m.release(3.0);
        let sent: Vec<_> = m.out.iter().map(|o| (o.at, o.message().to_vec())).collect();
        assert_eq!(sent, [(103, vec![0x80, 127, 0]), (107, vec![0x81, 60, 0])]);
        // Bounded: a song too busy to drain drops notes, never a note's end.
        m.out.clear();
        for i in 0..3000 {
            m.note(0, (i % 128) as u8, 1.0, 0, 1.0);
            m.ended(1);
        }
        m.ended(1);
        assert!(m.out.len() <= MAX_OUTGOING && m.out.capacity() == MAX_OUTGOING);
        let ons = m.out.iter().filter(|o| o.bytes[0] == 0x90).count();
        let offs = m.out.iter().filter(|o| o.bytes[0] == 0x80).count();
        assert_eq!((ons, offs, m.held.len()), (offs, ons, 0));
    }

    #[test]
    fn the_clock_starts_at_the_next_sixteenth_and_goes_every_four_ticks() {
        let mut m = MidiOut::new(96);
        m.rendering = true;
        m.sync = true;
        // From the top: start and the first clock at frame 0, then one every 4 ticks (40 frames at 0.1 a frame).
        m.moved(0, 100, 0.0, 0.1);
        let sent: Vec<_> = m.out.iter().map(|o| (o.at, o.bytes[0])).collect();
        assert_eq!(sent, [(0, START), (0, CLOCK), (40, CLOCK), (80, CLOCK)]);
        m.out.clear();
        m.moved(100, 50, 10.0, 0.1);
        assert_eq!(m.out.iter().map(|o| (o.at, o.bytes[0])).collect::<Vec<_>>(), [(120, CLOCK)]);
        // Moved by hand: stop, then the song position of the next sixteenth (tick 48 = 2) and continue there.
        m.out.clear();
        m.release(0.0);
        m.moved(0, 300, 30.0, 0.1);
        let sent: Vec<_> = m.out.iter().map(|o| (o.at, o.message().to_vec())).collect();
        assert_eq!(sent[..4], [(0, vec![STOP]), (180, vec![SONG_POSITION, 2, 0]), (180, vec![CONTINUE]), (180, vec![CLOCK])]);
        assert_eq!(sent[4], (220, vec![CLOCK]));
        // Sync switched off while rolling: stop, once.
        m.out.clear();
        m.sync = false;
        m.moved(0, 10, 60.0, 0.1);
        m.moved(10, 10, 61.0, 0.1);
        assert_eq!(m.out.iter().map(|o| o.bytes[0]).collect::<Vec<_>>(), [STOP]);
        // Nonsense in, nothing out and no crash.
        m.sync = true;
        m.out.clear();
        m.moved(0, 10, f64::NAN, f64::INFINITY);
        assert!(m.out.is_empty());
    }
}
