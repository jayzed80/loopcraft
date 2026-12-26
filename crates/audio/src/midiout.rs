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

/// One message for the MIDI output, `at` frames into the last render call (0 for one from between
/// calls, or from an earlier call nothing drained): status byte first, `len` bytes of `bytes`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Outgoing {
    pub at: u32,
    pub bytes: [u8; 3],
    pub len: u8,
    /// The note it starts or ends (the same number for both); 0 for everything else.
    note: u64,
}

impl Outgoing {
    /// The message as it goes on the wire.
    pub fn message(&self) -> &[u8] {
        &self.bytes[..usize::from(self.len.min(3))]
    }
}

/// A note started and not ended yet: its MIDI channel, key and velocity, the frames it starts and
/// ends at, from the start of the block being rendered, and whether its note on went out. A note
/// on goes out with the block its frame falls in, so one a stop cancels first is never sent.
#[derive(Clone, Copy, Debug)]
struct Held {
    /// Which note it is, counted from 1 as the renderer starts them: of two at one frame, the
    /// later ends the earlier.
    seq: u64,
    /// The performance lane that started it (0 for the song's own): a lane that stops ends it.
    lane: usize,
    /// The [`loopcraft_project::Channel::id`] of the channel that plays it, wherever it moves in
    /// the rack; `channel` is the MIDI channel it goes out on.
    id: u32,
    channel: u8,
    key: u8,
    vel: u8,
    on: f64,
    /// Where its gate ends, which a tempo change moves.
    off: f64,
    /// Where something else ends it before that (a choke, the next note), which one does not;
    /// infinite for nothing.
    cut: f64,
    sent: bool,
}

impl Held {
    /// Where it ends: its gate, or what cuts it off before.
    fn until(&self) -> f64 {
        self.off.min(self.cut)
    }

    /// The frame its note off goes at: the renderer holds a voice through the frame its gate ends
    /// inside, and lets it go on the next; never before the frame after its note on.
    fn end(&self) -> f64 {
        (self.until() - 1e-6).ceil().max(self.on.floor() + 1.0)
    }

    /// Whether it sounds at frame `at`, for a note that cuts it off there: one that starts at that
    /// frame does too, unless it is the `newest`, the one that cuts.
    fn sounds(&self, at: f64, newest: u64) -> bool {
        self.until() > at && (self.on < at || (self.on == at && self.seq != newest))
    }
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
    /// The [`Held::seq`] of the note noted last, while it is started; 0 for one that is not sent.
    newest: u64,
    /// Frames into the render call the block being rendered starts at; 0 between calls.
    pub base: usize,
    /// A render call is under way.
    pub rendering: bool,
    /// Messages at the front of the list from before the render call under way: they go first.
    kept: usize,
    /// The devices that follow were started (or continued) and not stopped since.
    rolling: bool,
    /// Started moving, the song tick at which the continue (or start) goes out: the next sixteenth.
    waiting: Option<f64>,
    /// Stopped: the sixteenth the devices that follow were last told the song is at.
    parked: Option<u16>,
    /// Frames of the render calls to come in which nothing is handed over ([`MidiOut::drain`]):
    /// a patch for the port is still to go before it.
    pub hold: usize,
    /// Ticks played since the last clock, while the clock goes out.
    since: f64,
    /// The song tick the last stretch played up to: one that starts before it moved back (a wrap).
    reached: f64,
    /// Ticks to the quarter note.
    ppq: f64,
    /// The frame of the block where the song stops or moves, while a marker acts there; 0 else.
    pub now: f64,
    /// How many times a host draining after each render took the messages ([`crate::Renderer::drain_midi`]).
    pub drains: u64,
    /// [`MidiOut::drains`] as it was when last looked at for the messages no audio callback took.
    pub seen: u64,
    /// The time (the looker's clock, in seconds) [`MidiOut::drains`] was last seen to change.
    pub seen_at: f64,
    /// Frames of the last [`crate::Renderer::render`] call.
    pub call: usize,
    /// The frame, from the start of the next render call, the last message handed over is due
    /// at: nothing handed over after it goes before it ([`MidiOut::drain`]).
    tail: u32,
}

impl MidiOut {
    pub fn new(ppq: u32) -> MidiOut {
        MidiOut {
            notes: false,
            sync: false,
            out: Vec::with_capacity(MAX_OUTGOING),
            held: Vec::with_capacity(MAX_HELD),
            newest: 0,
            base: 0,
            rendering: false,
            kept: 0,
            rolling: false,
            waiting: None,
            parked: None,
            hold: 0,
            since: 0.0,
            reached: 0.0,
            ppq: f64::from(ppq.max(1)),
            now: 0.0,
            drains: 0,
            seen: 0,
            seen_at: f64::NEG_INFINITY,
            call: 0,
            tail: 0,
        }
    }

    /// A render call of `frames` starts. What no host drained since the calls before is late by
    /// now: it is due at once, and ahead of all this call notes.
    pub fn begin(&mut self, frames: usize) {
        self.call = frames;
        self.hold = self.hold.saturating_sub(frames);
        self.kept = self.out.len();
        self.out.iter_mut().for_each(|o| o.at = 0);
    }

    /// Notes `message` at frame `at` of the block, after what is already noted at or before it.
    /// Dropped when the list is full, or (`room`) has less than its spare room left.
    fn push(&mut self, at: f64, message: &[u8], room: usize) -> bool {
        self.place(at, message, room, false, 0)
    }

    /// The note on of `held`, at the frame it starts at: only kept with `room` left.
    fn start_key(&mut self, held: &Held, room: usize) -> bool {
        self.place(held.on, &[0x90 | held.channel, held.key, held.vel], room, false, held.seq)
    }

    /// The note off of `held`, at frame `at`: before what else is noted at that frame, so a key struck again
    /// there is let go first.
    fn release_key(&mut self, at: f64, held: &Held) {
        self.place(at, &[0x80 | held.channel, held.key, 0], 0, true, held.seq);
    }

    fn place(&mut self, at: f64, message: &[u8], room: usize, first: bool, note: u64) -> bool {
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
        // (Between calls nothing goes before what is still to be drained.)
        let first = first && self.rendering;
        let kept = if self.rendering { self.kept.min(self.out.len()) } else { 0 };
        let place = kept + self.out[kept..].partition_point(|o| o.at < at || (o.at == at && !first));
        self.out.insert(place, Outgoing { at, bytes, len: len as u8, note });
        true
    }

    /// A note the song starts at frame `at` of the block, held for `gate` frames: on MIDI channel
    /// `channel` (its place in the rack, round 16), velocity 0..1.
    #[cfg(test)]
    pub fn note(&mut self, channel: usize, key: u8, vel: f32, at: usize, gate: f64) {
        let seq = self.held.iter().map(|h| h.seq).fold(self.newest, u64::max) + 1;
        self.note_in(seq, 0, channel, channel as u32, key, vel, at, gate);
    }

    /// [`MidiOut::note`], the renderer's note number `seq` (each higher than the last, from 1),
    /// started by performance lane `lane` (0 for the song's own).
    pub fn note_in(&mut self, seq: u64, lane: usize, channel: usize, id: u32, key: u8, vel: f32, at: usize, gate: f64) {
        self.newest = 0;
        if !self.notes || self.held.len() >= MAX_HELD {
            return;
        }
        self.newest = seq;
        let (channel, key) = ((channel % 16) as u8, key.min(127));
        let vel = if vel.is_finite() { (vel * 127.0).round().clamp(1.0, 127.0) as u8 } else { 100 };
        let gate = if gate.is_finite() { gate.max(0.0) } else { f64::INFINITY };
        let on = at as f64;
        let mut new = Held { seq, lane, id, channel, key, vel, on, off: on + gate, cut: f64::INFINITY, sent: false };
        // A gate that ends inside the frame the same key starts again in, or on the frame after it
        // (the next note's frame worked out from a playhead a hair short), is let go there, first.
        for held in self.held.iter_mut().filter(|h| h.channel == channel && h.key == key) {
            let (first, next) = if held.on < on { (held, on) } else { (&mut new, held.on) };
            if first.until() <= next + 1.0 + 1e-6 && first.end() > next {
                first.cut = next;
            }
        }
        self.held.push(new);
    }

    /// The note being started is not one of the song's (a player holds it): there is no newest.
    pub fn not_sent(&mut self) {
        self.newest = 0;
    }

    /// The note of the channel with id `id` and `key` that sounds at frame `at` is cut off there:
    /// the renderer choked its voice (a cut group, the polyphony limit).
    pub fn cut(&mut self, id: u32, key: u8, at: f64) {
        let newest = self.newest;
        let sounding = self.held.iter().enumerate().filter(|(_, h)| h.id == id && h.key == key && h.sounds(at, newest));
        if let Some((i, _)) = sounding.min_by(|(_, a), (_, b)| a.on.total_cmp(&b.on).then(a.seq.cmp(&b.seq))) {
            self.end_at(i, at);
        }
    }

    /// Every note of the channel with id `id` that sounds at frame `at` is cut off there: a mono
    /// voice went on, legato, to the next note, which ends the note it played.
    pub fn cut_channel(&mut self, id: u32, at: f64) {
        let newest = self.newest;
        for i in (0..self.held.len()).rev() {
            if self.held.get(i).is_some_and(|h| h.id == id && h.sounds(at, newest)) {
                self.end_at(i, at);
            }
        }
    }

    /// The renderer's note number `seq`, if it is still held, ends at frame `at`: its voice was
    /// taken away there.
    pub fn end_note(&mut self, seq: u64, at: f64) {
        if let Some(i) = self.held.iter().position(|h| h.seq == seq) {
            self.end_at(i, at);
        }
    }

    /// Held note `i` ends at frame `at`, if it has not ended before. One that starts at that very
    /// frame is never heard, and never sent.
    fn end_at(&mut self, i: usize, at: f64) {
        let Some(held) = self.held.get_mut(i) else { return };
        if held.sent || held.on < at {
            held.cut = held.cut.min(at);
        } else {
            self.held.swap_remove(i);
        }
    }

    /// Performance lane `lane` stops or switches at frame `at`: what it was still to start is
    /// never sent, and (`active`, the lane played a clip there) what it sounds ends there, as its
    /// voices and gates do. From then the notes are the song's own.
    pub fn end_lane(&mut self, lane: usize, at: f64, active: bool) {
        self.held.retain_mut(|held| {
            if held.lane != lane {
                return true;
            }
            if !held.sent && held.on >= at {
                return false;
            }
            if active {
                held.cut = held.cut.min(at);
            }
            held.lane = 0;
            true
        });
    }

    /// Hands what is noted to `send`, each as late as `late` frames, and clears the list. Never
    /// one due before the last handed over: a look-ahead that shrinks between two calls (an
    /// effect switched off) would otherwise send a note off or stop ahead of the note on or start
    /// still waiting to go out. [`MidiOut::call`] is the frames of the render call the list is from.
    /// (This counts the calls as one after another. The times a device gives them are not exactly
    /// so: who sends the messages at those times keeps them in the order they are handed over.)
    ///
    /// `send` answers whether it took the message. The end of a note whose start it had no room
    /// for is not handed over: it could end another note of that key. A start (or a continue, or
    /// the position before it) it had no room for goes again, at the next sixteenth played.
    pub fn drain(&mut self, late: u32, mut send: impl FnMut(&Outgoing) -> bool) {
        let call = u32::try_from(self.call).unwrap_or(u32::MAX);
        if self.hold > 0 {
            self.tail = self.tail.saturating_sub(call);
            return;
        }
        let floor = self.tail;
        let mut last = floor;
        // The devices that follow were not told to start: nothing for them until they are.
        let mut lost = false;
        for i in 0..self.out.len() {
            let Some(&o) = self.out.get(i) else { break };
            if o.len == 0 || (lost && matches!(o.bytes[0], CLOCK | CONTINUE)) {
                continue;
            }
            let at = o.at.saturating_add(late).max(floor);
            last = last.max(at);
            let taken = send(&Outgoing { at, ..o });
            match o.bytes[0] {
                START | CONTINUE | SONG_POSITION => lost = !taken,
                STOP => lost = false,
                _ if !taken && o.note != 0 => self.refused(o.note, i + 1),
                _ => {}
            }
        }
        if lost {
            self.parked = None;
            if std::mem::take(&mut self.rolling) {
                self.waiting = None;
            }
        }
        self.out.clear();
        self.tail = last.saturating_sub(call);
    }

    /// Note `note` was not let in: its end, still to come or in the list from place `from`, never goes.
    fn refused(&mut self, note: u64, from: usize) {
        if let Some(i) = self.held.iter().position(|h| h.seq == note) {
            self.held.swap_remove(i);
        } else if let Some(end) = self.out.iter_mut().skip(from).find(|o| o.note == note) {
            end.len = 0;
        }
    }

    /// The notes that start inside a block of `frames` go out, and those that end inside it; the
    /// rest are moved on by it. At a frame where one note ends and another starts, the end goes first.
    pub fn ended(&mut self, frames: usize) {
        let block = frames as f64;
        let mut i = 0;
        while let Some(&held) = self.held.get(i) {
            if held.sent && held.end() < block {
                self.release_key(held.end(), &held);
                self.held.swap_remove(i);
            } else {
                i += 1;
            }
        }
        let mut sent = self.held.iter().filter(|h| h.sent).count();
        let mut i = 0;
        while let Some(&held) = self.held.get(i) {
            if !held.sent && held.on < block {
                // A note on is only sent with room kept for its note off.
                if !self.start_key(&held, SPARE + sent) {
                    self.held.swap_remove(i);
                    continue;
                }
                if held.end() < block {
                    self.release_key(held.end(), &held);
                    self.held.swap_remove(i);
                    continue;
                }
                self.held[i].sent = true;
                sent += 1;
            }
            i += 1;
        }
        for held in &mut self.held {
            held.on -= block;
            held.off -= block;
            held.cut -= block;
        }
    }

    /// A tempo change: what is left of each note's gate is as many ticks as before (`by` the old
    /// ticks a frame over the new). What cuts one off keeps its frame, as the voice's choke does.
    pub fn stretch(&mut self, by: f64) {
        for held in self.held.iter_mut().filter(|h| h.off.is_finite()) {
            let from = held.on.max(0.0);
            held.off = from + (held.off - from).max(0.0) * by;
        }
    }

    /// Every note ends now, and the devices that follow stop: the song stopped, or jumped.
    pub fn release(&mut self, at: f64) {
        self.silence(at);
        self.halt(at);
    }

    /// Every note ends at frame `at`, or where its gate ends if that is before: one that started
    /// before it in this block goes out first; one still to start is never sent.
    pub fn silence(&mut self, at: f64) {
        while let Some(held) = self.held.pop() {
            if !held.sent && held.on < at && self.rendering {
                if !self.start_key(&held, SPARE + self.held.len()) {
                    continue;
                }
            } else if !held.sent {
                continue;
            }
            self.release_key(held.end().min(at).max(held.on.floor() + 1.0).max(0.0), &held);
        }
    }

    /// The devices that follow stop, if they were started.
    pub fn halt(&mut self, at: f64) {
        if std::mem::take(&mut self.rolling) {
            self.push(at, &[STOP], 0);
        }
        self.waiting = None;
    }

    /// Another port takes over, which was told nothing: the devices on the old one stop, and those
    /// on the new one are told where the song is and start from there, as if it just began to play.
    pub fn restart(&mut self) {
        self.halt(0.0);
        self.parked = None;
    }

    /// The playhead was put on song tick `pos` with the song stopped: the devices that follow are
    /// told the sixteenth at or after it, where a continue would find them. Moved again before
    /// that is handed over, only the last place goes.
    pub fn located(&mut self, pos: f64) {
        if !self.sync || !pos.is_finite() {
            return;
        }
        let sixteenths = (pos / (self.ppq / 4.0) - 1e-6).ceil().clamp(0.0, 16383.0) as u16;
        if self.parked == Some(sixteenths) {
            return;
        }
        let message = song_position(sixteenths);
        // (One with the song playing has its continue after it.)
        let told = match self.out.last_mut().filter(|o| o.bytes[0] == SONG_POSITION) {
            Some(last) => {
                last.bytes = message;
                true
            }
            None => self.push(self.now, &message, SPARE),
        };
        self.parked = told.then_some(sixteenths);
    }

    /// The song moves through `n` frames from frame `frame` of the block, from song tick `pos`,
    /// `tps` ticks a frame. Starting to move, the devices that follow are told where it is and
    /// continue at the next sixteenth (start, from the top of the song); then the clock goes every
    /// 24th of a quarter note played, through loops and all. Both only before song tick `until`,
    /// where the stretch ends though its last frame may run a hair past it: a clock on it goes
    /// where a loop comes round, and not at all if the song stops or jumps there.
    pub fn moved(&mut self, frame: usize, n: usize, pos: f64, tps: f64, until: f64) {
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
        let moved_back = pos < self.reached - 1e-6;
        self.reached = pos + ticks;
        let mut from = 0.0;
        if let Some(at) = self.waiting {
            // A song that wrapped (or was moved past it) before reaching it goes on from where it landed.
            let at = if at < pos - 1e-6 || moved_back { (pos / sixteenth - 1e-6).ceil().max(0.0) * sixteenth } else { at };
            if at - pos >= ticks || at >= until - 1e-9 {
                self.waiting = Some(at);
                return;
            }
            let frames = (at - pos) / tps;
            let sixteenths = (at / sixteenth).round().clamp(0.0, 16383.0) as u16;
            let status = if sixteenths == 0 {
                START
            } else {
                // Only with room for the continue as well: a position alone would move a device and leave it standing.
                if !self.push(frame as f64 + frames, &song_position(sixteenths), SPARE + 1) {
                    return;
                }
                CONTINUE
            };
            if !self.push(frame as f64 + frames, &[status], SPARE) {
                return;
            }
            (self.rolling, self.waiting, self.parked, from) = (true, None, None, at - pos);
            // The first clock goes with the start.
            self.since = self.ppq / 24.0;
        }
        let every = self.ppq / 24.0;
        let mut due = from + (every - self.since).max(0.0);
        // Room stays for the note offs of the notes that sound, as for a note on.
        let sent = self.held.iter().filter(|h| h.sent).count();
        let last = ticks.min(until - pos);
        while due < last - 1e-9 {
            self.push(frame as f64 + due / tps, &[CLOCK], SPARE + sent);
            due += every;
        }
        self.since = every - (due - ticks);
    }
}

/// The song position message for `sixteenths` from the top: 14 bits, the low seven first.
fn song_position(sixteenths: u16) -> [u8; 3] {
    [SONG_POSITION, (sixteenths & 0x7F) as u8, (sixteenths >> 7 & 0x7F) as u8]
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
        assert_eq!(sent, [(2, vec![0x90, 127, 100])]);
        // The other starts and ends in the next block, 2 and 7 frames into it; the held one only at the stop.
        m.out.clear();
        m.base = 100;
        m.ended(8);
        m.release(3.0);
        let sent: Vec<_> = m.out.iter().map(|o| (o.at, o.message().to_vec())).collect();
        assert_eq!(sent, [(102, vec![0x91, 60, 127]), (103, vec![0x80, 127, 0]), (107, vec![0x81, 60, 0])]);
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
    fn a_note_goes_out_with_the_block_it_starts_in_and_ends_on_the_frame_after_its_gate() {
        let mut m = MidiOut::new(96);
        m.rendering = true;
        m.notes = true;
        // An echo three blocks ahead: nothing goes out until its block, and a stop before it sends nothing.
        m.note(0, 60, 1.0, 1000, 100.0);
        m.ended(256);
        m.release(0.0);
        m.ended(256);
        assert!(m.out.is_empty(), "{:?}", m.out);
        // Held 10.5 frames, its voice sounds through frame 10: the note off goes at 11.
        m.note(0, 62, 1.0, 0, 10.5);
        m.ended(256);
        assert_eq!(m.out.iter().map(|o| o.at).collect::<Vec<_>>(), [0, 11]);
    }

    #[test]
    fn the_clock_starts_after_a_wrap_where_the_loop_comes_round() {
        let mut m = MidiOut::new(96);
        m.rendering = true;
        m.sync = true;
        // Played from tick 90 in a loop of 0..96: the next sixteenth is the loop's end, never reached.
        m.moved(0, 60, 90.0, 0.1, 96.0);
        assert!(m.out.is_empty());
        m.moved(60, 100, 0.0, 0.1, 96.0);
        assert_eq!(m.out.first().map(|o| (o.at, o.bytes[0])), Some((60, START)));
        // A stretch that runs a hair past the loop's end (the frame that crosses it): still not there.
        let mut m = MidiOut::new(96);
        (m.rendering, m.sync) = (true, true);
        m.moved(0, 61, 90.0, 0.1, 96.0);
        assert!(m.out.is_empty(), "{:?}", m.out);
        m.moved(61, 100, 0.0, 0.1, 96.0);
        assert_eq!(m.out.first().map(|o| (o.at, o.bytes[0])), Some((61, START)));
    }

    #[test]
    fn a_key_let_go_inside_the_frame_it_is_struck_again_in_goes_first() {
        let mut m = MidiOut::new(96);
        (m.rendering, m.notes) = (true, true);
        // 5512.5 frames long, and the next of the same key starts on the frame the first ends inside.
        m.note(0, 60, 1.0, 0, 5512.5);
        m.note(0, 60, 1.0, 5512, 5512.5);
        m.ended(8192);
        let sent: Vec<_> = m.out.iter().map(|o| (o.at, o.bytes[0])).collect();
        assert_eq!(sent, [(0, 0x90), (5512, 0x80), (5512, 0x90)]);
    }

    #[test]
    fn a_shorter_look_ahead_never_sends_a_message_before_one_already_handed_over() {
        // 48 kHz, 128-frame calls, 5 ms of look-ahead: the start and the note go out at 240.
        let mut m = MidiOut::new(96);
        (m.rendering, m.notes, m.sync, m.call) = (true, true, true, 128);
        m.moved(0, 128, 0.0, 0.01, f64::INFINITY);
        m.note(0, 60, 1.0, 0, f64::INFINITY);
        m.ended(128);
        let mut due = Vec::new();
        m.drain(240, |o| {
            due.push((o.at, o.bytes[0]));
            true
        });
        assert_eq!(due[..2], [(240, 0xFA), (240, 0xF8)]);
        // The look-ahead is switched off and the song stops before the next call: the note off and
        // the stop are due no sooner than what went before, 240 frames from the first call's start.
        let first = due.len();
        m.rendering = false;
        m.release(0.0);
        m.rendering = true;
        m.ended(128);
        m.drain(0, |o| {
            due.push((o.at + 128, o.bytes[0]));
            true
        });
        let after: Vec<_> = due[first..].to_vec();
        assert!(after.iter().any(|m| m.1 == 0x80) && after.iter().any(|m| m.1 == STOP), "{due:?}");
        assert!(due.windows(2).all(|w| w[0].0 <= w[1].0), "out of order: {due:?}");
        // Later calls go back to the look-ahead they have.
        m.call = 128;
        m.note(0, 62, 1.0, 100, 1.0);
        m.ended(128);
        m.ended(128);
        let mut later = Vec::new();
        m.drain(0, |o| {
            later.push(o.at);
            true
        });
        assert_eq!(later, [100, 101]);
    }

    #[test]
    fn a_note_cut_off_on_the_frame_it_starts_is_never_sent() {
        // Two notes at one frame, the second ending the first there: legato on a mono channel, or
        // a choke of its key (the same key struck twice too). Only the second goes out.
        for key in [64, 60] {
            for legato in [false, true] {
                let mut m = MidiOut::new(96);
                (m.rendering, m.notes) = (true, true);
                m.note(0, 60, 1.0, 100, 1000.0);
                m.note(0, key, 0.5, 100, 500.0);
                if legato {
                    m.cut_channel(0, 100.0)
                } else {
                    m.cut(0, 60, 100.0)
                }
                m.ended(2048);
                let sent: Vec<_> = m.out.iter().map(|o| (o.at, o.bytes)).collect();
                assert_eq!(sent, [(100, [0x90, key, 64]), (600, [0x80, key, 0])], "{key} {legato}");
            }
        }
        // A key a player strikes over the song's note at its frame ends that note, and is not sent itself.
        let mut m = MidiOut::new(96);
        (m.rendering, m.notes) = (true, true);
        m.note(0, 60, 1.0, 100, 1000.0);
        m.not_sent();
        m.cut_channel(0, 100.0);
        m.ended(2048);
        assert!(m.out.is_empty(), "{:?}", m.out);
    }

    #[test]
    fn a_legato_cut_ends_only_its_own_rack_channels_notes() {
        // Rack channels 0 and 16 share MIDI channel 1: a legato on 0 leaves 16's note sounding.
        let mut m = MidiOut::new(96);
        (m.rendering, m.notes) = (true, true);
        m.note(0, 60, 1.0, 0, 1000.0);
        m.note(16, 64, 1.0, 0, 1000.0);
        m.cut_channel(0, 200.0);
        m.ended(2048);
        let offs: Vec<_> = m.out.iter().filter(|o| o.bytes[0] == 0x80).map(|o| (o.at, o.bytes[1])).collect();
        assert_eq!(offs, [(200, 60), (1000, 64)]);
    }

    #[test]
    fn a_cut_finds_its_channel_by_identity_wherever_it_has_moved_in_the_rack() {
        // Channel 7 plays at rack place 0, then moves; channel 9 now has place 0.
        let mut m = MidiOut::new(96);
        (m.rendering, m.notes) = (true, true);
        m.note_in(1, 0, 0, 7, 60, 1.0, 0, 1000.0);
        m.cut(9, 60, 100.0);
        m.cut_channel(9, 150.0);
        m.cut(7, 60, 200.0);
        m.ended(2048);
        let offs: Vec<_> = m.out.iter().filter(|o| o.bytes[0] == 0x80).map(|o| (o.at, o.bytes[1])).collect();
        assert_eq!(offs, [(200, 60)]);
    }

    #[test]
    fn clocks_leave_room_for_the_note_offs_of_the_notes_that_sound() {
        let mut m = MidiOut::new(96);
        (m.rendering, m.notes, m.sync) = (true, true, true);
        for key in 0..20 {
            m.note(0, key, 1.0, 0, 100.0);
        }
        m.ended(1);
        // Far more clocks than the list holds, in the same call.
        m.moved(1, 1_000_000, 0.0, 0.01, f64::INFINITY);
        m.ended(1000);
        let offs = m.out.iter().filter(|o| o.bytes[0] == 0x80).count();
        assert_eq!(offs, 20, "{} messages", m.out.len());
    }

    #[test]
    fn a_song_position_is_never_sent_without_its_continue() {
        // One ordinary slot left in the list: room for the position, not for the continue after it.
        let mut m = MidiOut::new(96);
        (m.rendering, m.sync) = (true, true);
        while m.push(0.0, &[CLOCK], SPARE + 1) {}
        assert_eq!(m.out.len(), MAX_OUTGOING - SPARE - 1);
        m.moved(0, 100, 24.0, 0.1, f64::INFINITY);
        assert!(m.out.iter().all(|o| o.bytes[0] == CLOCK), "{:?}", m.out.last());
        // Drained, the next stretch sends both, for the sixteenth it reaches (tick 48, the second).
        m.out.clear();
        m.moved(100, 200, 34.0, 0.1, f64::INFINITY);
        let sent: Vec<_> = m.out.iter().take(3).map(|o| (o.at, o.message().to_vec())).collect();
        assert_eq!(sent, [(240, vec![SONG_POSITION, 2, 0]), (240, vec![CONTINUE]), (240, vec![CLOCK])]);
    }

    #[test]
    fn a_tempo_change_moves_a_notes_gate_and_not_what_cuts_it_off() {
        let mut m = MidiOut::new(96);
        (m.rendering, m.notes) = (true, true);
        // One choked at frame 600, and one its gate ends at 1000; the tempo doubles at 256.
        m.note(0, 60, 1.0, 0, 1000.0);
        m.cut(0, 60, 600.0);
        m.note(0, 62, 1.0, 0, 1000.0);
        m.ended(256);
        m.base = 256;
        m.stretch(0.5);
        m.ended(2048);
        let offs = |m: &MidiOut| m.out.iter().filter(|o| o.bytes[0] == 0x80).map(|o| (o.at, o.bytes[1])).collect::<Vec<_>>();
        assert_eq!(offs(&m), [(600, 60), (256 + 372, 62)]);
        // At a tempo so fast that the gate ends before the choke, it ends there.
        let mut m = MidiOut::new(96);
        (m.rendering, m.notes) = (true, true);
        m.note(0, 60, 1.0, 0, 1000.0);
        m.cut(0, 60, 600.0);
        m.stretch(0.1);
        m.ended(2048);
        assert_eq!(offs(&m), [(100, 60)]);
    }

    /// Drains `m` into a port that turns down what `takes` does: what it took, as its bytes.
    fn taken(m: &mut MidiOut, mut takes: impl FnMut(&Outgoing) -> bool) -> Vec<Vec<u8>> {
        let mut out = Vec::new();
        m.drain(0, |o| {
            let took = takes(o);
            if took {
                out.push(o.message().to_vec());
            }
            took
        });
        out
    }

    #[test]
    fn the_end_of_a_note_that_was_not_let_in_never_ends_another_of_its_key() {
        // A long note, then a short one of its key that the port has no room for: it ends in the
        // same call, or in a later one.
        for short in [100.0, 2000.0] {
            let mut m = MidiOut::new(96);
            (m.rendering, m.notes) = (true, true);
            m.note(0, 60, 1.0, 0, 5000.0);
            m.note(0, 60, 0.5, 10, short);
            m.ended(1024);
            let mut sent = taken(&mut m, |o| o.bytes[2] != 64);
            for _ in 0..3 {
                m.ended(1024);
                sent.extend(taken(&mut m, |_| true));
            }
            assert_eq!(sent, [[0x90, 60, 127]], "{short}: the long note still sounds");
            m.ended(1024);
            assert_eq!(taken(&mut m, |_| true), [[0x80, 60, 0]], "{short}");
        }
    }

    #[test]
    fn a_start_that_was_not_let_in_goes_again_at_the_next_sixteenth() {
        // From the top, and from tick 24 (song position 1): the start, the continue or the position is turned down.
        for (pos, refused) in [(0.0, START), (24.0, CONTINUE), (24.0, SONG_POSITION)] {
            let mut m = MidiOut::new(96);
            (m.rendering, m.sync) = (true, true);
            m.moved(0, 100, pos, 0.1, f64::INFINITY);
            let sent = taken(&mut m, |o| o.bytes[0] != refused);
            assert!(!sent.iter().any(|m| [START, CONTINUE, CLOCK].contains(&m[0])), "{refused:x}: {sent:x?}");
            m.moved(0, 200, pos + 10.0, 0.1, f64::INFINITY);
            let next = (pos / 24.0) as u8 + 1;
            assert_eq!(taken(&mut m, |_| true)[..3], [vec![SONG_POSITION, next, 0], vec![CONTINUE], vec![CLOCK]], "{refused:x}");
        }
    }

    #[test]
    fn a_playhead_moved_while_stopped_tells_the_devices_its_last_place_once() {
        let mut m = MidiOut::new(96);
        m.located(48.0);
        assert!(m.out.is_empty(), "the sync is off");
        m.sync = true;
        // Dragged: only where it was let go, at the sixteenth from there on, and not again for the same place.
        for tick in [0.0, 50.0, 3096.0] {
            m.located(tick);
        }
        assert_eq!(taken(&mut m, |_| true), [[SONG_POSITION, 1, 1]]);
        m.located(3090.0);
        assert!(m.out.is_empty());
        // Played on and stopped, they stand elsewhere: the same place is told again.
        m.rendering = true;
        m.moved(0, 100, 0.0, 0.1, f64::INFINITY);
        m.now = 100.0;
        m.release(100.0);
        m.located(3096.0);
        assert_eq!(taken(&mut m, |_| true)[4..], [vec![STOP], vec![SONG_POSITION, 1, 1]]);
    }

    #[test]
    fn a_lane_that_stops_ends_its_notes_and_never_sends_those_still_to_start() {
        let mut m = MidiOut::new(96);
        (m.rendering, m.notes) = (true, true);
        m.note_in(1, 2, 0, 0, 60, 1.0, 10, 1000.0);
        m.note_in(2, 2, 0, 0, 62, 1.0, 600, 10.0);
        m.note(0, 64, 1.0, 10, 1000.0);
        m.end_lane(2, 300.0, true);
        m.ended(2048);
        let sent: Vec<_> = m.out.iter().map(|o| (o.at, o.bytes[0], o.bytes[1])).collect();
        assert_eq!(sent, [(10, 0x90, 60), (10, 0x90, 64), (300, 0x80, 60), (1010, 0x80, 64)]);
    }

    #[test]
    fn a_stop_after_a_note_has_ended_leaves_its_end_where_it_was() {
        let mut m = MidiOut::new(96);
        (m.rendering, m.notes) = (true, true);
        m.note(0, 60, 1.0, 0, 250.0);
        m.release(750.0);
        let offs: Vec<_> = m.out.iter().filter(|o| o.bytes[0] == 0x80).map(|o| o.at).collect();
        assert_eq!(offs, [250]);
    }

    #[test]
    fn the_clock_starts_at_the_next_sixteenth_and_goes_every_four_ticks() {
        let mut m = MidiOut::new(96);
        m.rendering = true;
        m.sync = true;
        // From the top: start and the first clock at frame 0, then one every 4 ticks (40 frames at 0.1 a frame).
        m.moved(0, 100, 0.0, 0.1, f64::INFINITY);
        let sent: Vec<_> = m.out.iter().map(|o| (o.at, o.bytes[0])).collect();
        assert_eq!(sent, [(0, START), (0, CLOCK), (40, CLOCK), (80, CLOCK)]);
        m.out.clear();
        m.moved(100, 50, 10.0, 0.1, f64::INFINITY);
        assert_eq!(m.out.iter().map(|o| (o.at, o.bytes[0])).collect::<Vec<_>>(), [(120, CLOCK)]);
        // Moved by hand: stop, then the song position of the next sixteenth (tick 48 = 2) and continue there.
        m.out.clear();
        m.release(0.0);
        m.moved(0, 300, 30.0, 0.1, f64::INFINITY);
        let sent: Vec<_> = m.out.iter().map(|o| (o.at, o.message().to_vec())).collect();
        assert_eq!(sent[..4], [(0, vec![STOP]), (180, vec![SONG_POSITION, 2, 0]), (180, vec![CONTINUE]), (180, vec![CLOCK])]);
        assert_eq!(sent[4], (220, vec![CLOCK]));
        // Sync switched off while rolling: stop, once.
        m.out.clear();
        m.sync = false;
        m.moved(0, 10, 60.0, 0.1, f64::INFINITY);
        m.moved(10, 10, 61.0, 0.1, f64::INFINITY);
        assert_eq!(m.out.iter().map(|o| o.bytes[0]).collect::<Vec<_>>(), [STOP]);
        // Nonsense in, nothing out and no crash.
        m.sync = true;
        m.out.clear();
        m.moved(0, 10, f64::NAN, f64::INFINITY, f64::NAN);
        assert!(m.out.is_empty());
    }
}
