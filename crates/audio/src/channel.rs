//! The channel functions every instrument shares ([`loopcraft_project::ChannelSettings`]): one
//! note a channel is given becomes the notes its instrument plays. Written and live notes use
//! the same layer traversal and instrument expansion. Which sounding notes a new one ends
//! (mono, cut groups, the polyphony limit) is decided
//! as its voice starts ([`cuts`]).

use loopcraft_project::{Channel, Note, STEP, Tick, division};

/// The most notes one note becomes: steps of an arpeggio times echoes, over all layered channels.
pub const MAX_EVENTS: usize = 128;
/// How deep layers nest.
pub(crate) const MAX_DEPTH: usize = 8;

/// A note as its channel is given it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Played {
    pub key: u8,
    pub vel: f32,
    pub pan: f32,
    /// Semitones off the key.
    pub fine: f32,
    /// What the note adds to its instrument's filter cutoff and resonance ([`loopcraft_project::Note::cutoff`]).
    pub cutoff: f32,
    pub resonance: f32,
    /// How long it takes to let go ([`loopcraft_project::Note::release`]).
    pub release: f32,
    /// Ticks; infinite for a key that is held down.
    pub len: f64,
    /// What a random arpeggio is drawn from: the same note makes the same arpeggio every time.
    pub seed: u32,
    /// A portamento note: it glides in from the pitch its channel played before it
    /// ([`loopcraft_project::Note::porta`]).
    pub porta: bool,
}

/// A key of the chord an arpeggio runs over, with the filter shifts of the note written on it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Tone {
    pub key: u8,
    pub cutoff: f32,
    pub resonance: f32,
    /// The release of the note written on it ([`Played::release`]).
    pub release: f32,
    /// Whether the note written on it is a portamento note ([`Played::porta`]).
    pub porta: bool,
    /// Ticks of the arpeggio it is held for: a key let go leaves it ([`written`]); infinite for
    /// a key held as long as the chord.
    pub held: f64,
}

impl Tone {
    /// `key` with its filter left as the instrument has it, not a portamento note.
    pub fn of(key: u8) -> Tone {
        Tone { key, cutoff: 0.0, resonance: 0.0, release: 0.0, porta: false, held: f64::INFINITY }
    }

    /// Puts `chord` in order, lowest key first, one tone a key: of two notes on one key, the
    /// one with the lower cutoff, then resonance, held as long as the longer. Sorted in place, so
    /// nothing is allocated.
    pub fn order(chord: &mut Vec<Tone>) {
        chord.sort_unstable_by(|a, b| a.key.cmp(&b.key).then(a.cutoff.total_cmp(&b.cutoff)).then(a.resonance.total_cmp(&b.resonance)));
        chord.dedup_by(|later, kept| {
            let same = later.key == kept.key;
            if same {
                kept.held = kept.held.max(later.held);
            }
            same
        });
    }
}

/// A note for an instrument to play.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Event {
    /// The index of the channel that plays it.
    pub channel: usize,
    /// Ticks after the start of the note it comes from.
    pub at: f64,
    pub key: u8,
    pub vel: f32,
    pub pan: f32,
    pub fine: f32,
    pub cutoff: f32,
    pub resonance: f32,
    pub release: f32,
    pub len: f64,
    /// It glides in from the pitch its channel played before it ([`Played::porta`]).
    pub porta: bool,
}

/// Where a note written at `start` plays on its channel, in ticks: late by the channel's share of
/// `swing` (ticks) on every second sixteenth, and shifted by its offset (`ms` ticks a millisecond).
pub fn start(ch: &Channel, start: Tick, swing: f64, ms: f64) -> f64 {
    let s = &ch.settings;
    let swung = if (start / STEP) % 2 == 1 && start.is_multiple_of(STEP) { swing * f64::from(s.swing()) } else { 0.0 };
    (f64::from(start) + swung + f64::from(s.offset()) * ms).max(0.0)
}

/// Swing and early notes belong where they sound. A positive channel delay can
/// ring out past the end of the piece the note was written in.
pub fn placement_tick(ch: &Channel, written: Tick, onset: f64) -> f64 {
    if ch.settings.offset() > 0.0 { f64::from(written).min(onset) } else { onset }
}

/// The written starts a note of `ch` can have to play in `[a, b)` ticks or ring out past `b`: a
/// range that leaves out no such note (it is wider by a tick each way than the swing and the
/// offset make it), for telling the notes far from a block without working out where each plays.
pub fn near(ch: &Channel, a: f64, b: f64, swing: f64, ms: f64) -> std::ops::RangeInclusive<Tick> {
    let s = &ch.settings;
    let (late, shift) = ((swing * f64::from(s.swing())).abs(), f64::from(s.offset()) * ms);
    if !(late.is_finite() && shift.is_finite() && a.is_finite() && b.is_finite()) {
        return 0..=Tick::MAX;
    }
    // A note that would play before the song starts plays at its start: from there, any early note is near.
    let from = if a <= 0.0 { 0.0 } else { (a - shift - late - 1.0).floor().max(0.0) };
    let to = (b - shift.min(0.0) + late + 1.0).ceil().max(0.0);
    // (The casts saturate: a bound past the last tick is the last tick.)
    from as Tick..=to as Tick
}

/// Whether a note starting on channel `by` ends the notes sounding on channel `of`: its own on a
/// mono channel, and those of the channels its cut group cuts.
pub fn cuts(channels: &[Channel], by: usize, of: usize) -> bool {
    let (Some(a), Some(b)) = (channels.get(by), channels.get(of)) else { return false };
    (by == of && a.settings.mono()) || (a.settings.cut() != 0 && a.settings.cut() == b.settings.cut_by())
}

/// Adds to `out` (up to [`MAX_EVENTS`] in all) what `note` becomes on `channel`: transposed,
/// arpeggiated over `chord` (the keys played together with it, lowest first, each with the filter
/// shifts of the note written on it; empty for the note alone) and echoed as the channel's settings say, and the same again on every channel layered
/// under it. Nothing is allocated while `out` has room for [`MAX_EVENTS`].
pub fn expand(channels: &[Channel], channel: usize, note: &Played, chord: &[Tone], out: &mut Vec<Event>) {
    let mut room = Room::of(channels, channel, note.key, |ch| in_range(ch, note.key));
    layers(channels, channel, |index, ch| {
        let room = room.next(ch, note.key, in_range(ch, note.key));
        own_within(ch, index, note, chord, note.len * f64::from(ch.settings.gate()), out, room);
    });
}

/// How the [`MAX_EVENTS`] a note can become are shared by the instruments it reaches: each leaves
/// room for the first strike (the note and its echoes) of every instrument after it that plays
/// the note (`plays`), so one that arpeggiates or echoes past the limit cannot keep the others
/// from playing it at all, and one that stays silent keeps no room from them. Only the echoes
/// that land on a key are kept room for: an echo pitched past the last key plays nothing.
struct Room {
    /// The events kept for the instruments not yet visited.
    kept: usize,
}

impl Room {
    fn of(channels: &[Channel], channel: usize, key: u8, plays: impl Fn(&Channel) -> bool) -> Room {
        let mut kept = 0usize;
        layers(channels, channel, |_, ch| {
            if plays(ch) {
                kept = kept.saturating_add(Room::strike(ch, key));
            }
        });
        Room { kept }
    }

    /// The events the first strike of `key` becomes on `ch`: the note and each echo that lands on
    /// a key, as [`own_within`] places them. An arpeggio's first step may be another key of the
    /// chord, an octave or more up, so on an instrument that arpeggiates it is the most echoes
    /// that land on a key from any first key.
    fn strike(ch: &Channel, key: u8) -> usize {
        let s = &ch.settings;
        let echoes = i32::from(s.echoes());
        if s.arp() != 0 {
            let all = 1 + echoes as usize;
            return match i32::from(s.echo_pitch()).unsigned_abs() as usize {
                0 => all,
                pitch => all.min(127 / pitch + 1),
            };
        }
        let first = i32::from(key) + i32::from(s.coarse());
        (0..=echoes).filter(|e| (0..128).contains(&(first + e * i32::from(s.echo_pitch())))).count()
    }

    /// The most events the buffer may hold once `ch`, the next instrument, has played `key`
    /// (`plays` as [`Room::of`] had it).
    fn next(&mut self, ch: &Channel, key: u8, plays: bool) -> usize {
        if plays {
            self.kept = self.kept.saturating_sub(Room::strike(ch, key));
        }
        MAX_EVENTS.saturating_sub(self.kept)
    }
}

/// Whether `ch`'s key range holds `key`.
fn in_range(ch: &Channel, key: u8) -> bool {
    (ch.settings.key_low()..=ch.settings.key_high()).contains(&key)
}

/// Each pattern's notes by start, per channel: the indices of a channel's notes in order of start
/// (in the order written within one), so a written note's chord is looked up among the notes
/// that start with it ([`Onsets::with`]) rather than in all of the channel's. Made as a project is
/// staged, off the audio thread.
#[derive(Debug, Default)]
pub struct Onsets(Vec<std::collections::BTreeMap<u32, Vec<u32>>>);

impl Onsets {
    pub fn of(project: &loopcraft_project::Project) -> Onsets {
        let by_start = |notes: &Vec<Note>| {
            let mut order: Vec<u32> = (0..notes.len()).filter_map(|i| u32::try_from(i).ok()).collect();
            order.sort_by_key(|i| notes.get(*i as usize).map(|n| n.start));
            order
        };
        Onsets(project.patterns.iter().map(|p| p.notes.iter().map(|(id, notes)| (*id, by_start(notes))).collect()).collect())
    }

    /// The notes of `notes` (those of channel `id` in pattern `pattern`) that start with `n`, one
    /// of them; all of `notes` when they are not the ones this was made from.
    pub fn with<'a>(&'a self, pattern: usize, id: u32, notes: &'a [Note], n: &Note) -> Together<'a> {
        let order = self.0.get(pattern).and_then(|p| p.get(&id)).filter(|order| order.len() == notes.len());
        let Some(order) = order else { return Together { notes, at: [].iter(), scan: notes.iter() } };
        let start = |i: &u32| notes.get(*i as usize).map_or(Tick::MAX, |m| m.start);
        let (from, to) = (order.partition_point(|i| start(i) < n.start), order.partition_point(|i| start(i) <= n.start));
        Together { notes, at: order.get(from..to).unwrap_or_default().iter(), scan: [].iter() }
    }
}

/// The notes that start with a written note ([`Onsets::with`]).
#[derive(Clone, Debug)]
pub struct Together<'a> {
    notes: &'a [Note],
    at: std::slice::Iter<'a, u32>,
    scan: std::slice::Iter<'a, Note>,
}

impl<'a> Iterator for Together<'a> {
    type Item = &'a Note;

    fn next(&mut self) -> Option<&'a Note> {
        for i in self.at.by_ref() {
            if let Some(n) = self.notes.get(*i as usize) {
                return Some(n);
            }
        }
        self.scan.next()
    }
}

/// Visits each instrument on `channel` (itself and its layers) that still plays the written note
/// `n` of `notes` (the channel's notes, or any of them that hold every one starting with `n`:
/// [`Onsets::with`]) `into` ticks after it starts, with the chord it arpeggiates and the ticks of its
/// own gate-scaled length it has left. On an arpeggiating instrument (by its own setting, not the
/// channel's it is layered under) the chord (built in `chord`, each key as `tone` has it) is the
/// keys written with `n` in its key range that the instrument still holds, led by the first of
/// them, and lasts until the last of them ends, each key leaving it as it is let go
/// ([`Tone::held`]): an instrument for which `n` does not lead it is not visited. The last
/// argument of `visit` is the most events the note's buffer may hold once the instrument has
/// played ([`own_within`]), which keeps room for the instruments after it. Nothing is allocated
/// while `chord` has room for the 16 tones a chord is cut to.
pub fn written<'a>(
    channels: &[Channel],
    channel: usize,
    (notes, n): (impl Iterator<Item = &'a Note> + Clone, &Note),
    into: f64,
    chord: &mut Vec<Tone>,
    tone: impl Fn(&Note) -> Tone,
    mut visit: impl FnMut(usize, &Channel, &[Tone], f64, usize),
) {
    // Whether the instrument plays something of `n`: it leads the chord on one that arpeggiates.
    let plays = |ch: &Channel| {
        in_range(ch, n.key)
            && left(ch, n, into) > 0.0
            && (ch.settings.arp() == 0 || held(notes.clone(), n.start, ch, into).next().is_some_and(|m| std::ptr::eq(m, n)))
    };
    let mut room = Room::of(channels, channel, n.key, plays);
    layers(channels, channel, |index, instrument| {
        let room = room.next(instrument, n.key, plays(instrument));
        let s = &instrument.settings;
        let left = |m: &Note| left(instrument, m, into);
        let mut remaining = left(n);
        if remaining <= 0.0 {
            return;
        }
        chord.clear();
        if s.arp() != 0 {
            // In one pass: the first held key leads the arpeggio, which lasts as long as the last of them.
            let mut led = false;
            for m in held(notes.clone(), n.start, instrument, into) {
                led |= std::ptr::eq(m, n);
                if !led {
                    return;
                }
                remaining = remaining.max(left(m));
                // A key written more than once is one tone, held as long as the longest, with the
                // filter shifts [`Tone::order`] keeps: it takes no room from another key.
                let next = Tone { held: left(m), ..tone(m) };
                if let Some(same) = chord.iter_mut().find(|t| t.key == next.key) {
                    let held = same.held.max(next.held);
                    if next.cutoff.total_cmp(&same.cutoff).then(next.resonance.total_cmp(&same.resonance)).is_lt() {
                        *same = next;
                    }
                    same.held = held;
                } else if chord.len() < crate::MAX_CHORD {
                    chord.push(next);
                }
            }
            if !led {
                return;
            }
            Tone::order(chord);
        }
        visit(index, instrument, chord, remaining, room);
    });
}

/// The ticks of `m`'s gate-scaled length on `ch` left `into` ticks after it starts.
fn left(ch: &Channel, m: &Note, into: f64) -> f64 {
    f64::from(m.len.max(1)) * f64::from(ch.settings.gate()) - into
}

/// The keys of `notes` starting at `start` that `ch`, arpeggiating, plays (in its key range) and
/// still holds `into` ticks after they start.
fn held<'a>(notes: impl Iterator<Item = &'a Note>, start: Tick, ch: &Channel, into: f64) -> impl Iterator<Item = &'a Note> {
    notes.filter(move |m| !m.muted && !m.slide && m.start == start && in_range(ch, m.key) && left(ch, m, into) > 0.0)
}

/// The most ticks after its start that a written note of `channel` no longer than `longest` ticks
/// still plays something, on any instrument it reaches, arpeggio steps and echoes included: a
/// note that started further back than this has gone quiet.
pub fn reach(channels: &[Channel], channel: usize, longest: Tick) -> f64 {
    let mut most = 0.0f64;
    layers(channels, channel, |_, ch| {
        let s = &ch.settings;
        let echoes = f64::from(s.echoes()) * f64::from(division(s.echo_time()));
        most = most.max(f64::from(longest.max(1)) * f64::from(s.gate()) + echoes);
    });
    most
}

/// Visits the channel itself, then the instruments layered under it in playback order.
pub(super) fn layers(channels: &[Channel], channel: usize, mut visit: impl FnMut(usize, &Channel)) {
    walk(channels, channel, &mut visit, &mut [usize::MAX; MAX_DEPTH], 0);
}

fn walk(channels: &[Channel], channel: usize, visit: &mut impl FnMut(usize, &Channel), path: &mut [usize; MAX_DEPTH], depth: usize) {
    let Some(ch) = channels.get(channel) else { return };
    // A channel layered under itself (only a hand-edited file has one) plays once.
    if path.iter().take(depth).any(|c| *c == channel) {
        return;
    }
    let Some(slot) = path.get_mut(depth) else { return };
    *slot = channel;
    visit(channel, ch);
    for id in &ch.settings.layer {
        // A muted child stays silent; solo is the parent's business.
        if let Some(child) = channels.iter().position(|c| c.id == *id && !c.muted) {
            walk(channels, child, visit, path, depth + 1);
        }
    }
}

/// A well-mixed number from `x` (the finalizer of MurmurHash3, public domain).
fn hash(mut x: u32) -> u32 {
    x ^= x >> 16;
    x = x.wrapping_mul(0x85eb_ca6b);
    x ^= x >> 13;
    x = x.wrapping_mul(0xc2b2_ae35);
    x ^ (x >> 16)
}

/// What the channel's own instrument plays of `note` for the given effective length in ticks.
pub fn own(ch: &Channel, channel: usize, note: &Played, chord: &[Tone], len: f64, out: &mut Vec<Event>) {
    own_within(ch, channel, note, chord, len, out, MAX_EVENTS);
}

/// [`own`], filling `out` up to `room` events (at most [`MAX_EVENTS`]).
pub fn own_within(ch: &Channel, channel: usize, note: &Played, chord: &[Tone], len: f64, out: &mut Vec<Event>, room: usize) {
    let room = room.min(MAX_EVENTS);
    let s = &ch.settings;
    if note.key < s.key_low() || note.key > s.key_high() {
        return;
    }
    let vel = if s.fixed_vel() > 0.0 { s.fixed_vel() } else { note.vel };
    let vel = 1.0 - s.vel_amount() + s.vel_amount() * vel;
    let fine = note.fine + s.fine() / 100.0;
    let (echoes, echo_time) = (i32::from(s.echoes()), f64::from(division(s.echo_time())));
    // The note at `at` and its echoes, each softer, further up or down and on the other side.
    let mut emit = |at: f64, key: i32, len: f64, (cutoff, resonance, release): (f32, f32, f32), porta: bool| {
        for e in 0..=echoes {
            let key = u8::try_from(key + i32::from(s.coarse()) + e * i32::from(s.echo_pitch())).ok().filter(|key| *key < 128);
            let (Some(key), true) = (key, out.len() < room) else { continue };
            let side = if e == 0 { 0.0 } else { s.echo_pan() * if e % 2 == 1 { 1.0 } else { -1.0 } };
            out.push(Event {
                channel,
                at: at + f64::from(e) * echo_time,
                key,
                vel: vel * s.echo_feedback().powi(e),
                pan: (note.pan + side).clamp(-1.0, 1.0),
                fine,
                cutoff,
                resonance,
                release,
                len,
                porta,
            });
        }
    };
    let mode = s.arp();
    if mode == 0 {
        return emit(0.0, i32::from(note.key), len, (note.cutoff, note.resonance, note.release), note.porta);
    }
    let alone = [Tone { key: note.key, cutoff: note.cutoff, resonance: note.resonance, release: note.release, porta: note.porta, held: f64::INFINITY }];
    let keys = if chord.is_empty() { &alone[..] } else { chord };
    let (rate, repeat) = (f64::from(division(s.arp_rate())), usize::from(s.arp_repeat()));
    // A held key has no length yet: its arpeggio is cut short when the key comes up.
    let span = if len.is_finite() { len } else { rate * MAX_EVENTS as f64 };
    for i in 0..((span / rate).ceil() as usize).min(MAX_EVENTS) {
        let at = i as f64 * rate;
        // The tones: the keys still held, octave after octave.
        let still = || keys.iter().filter(|key| key.held > at);
        let count = still().count();
        if count == 0 {
            continue;
        }
        let tones = count * usize::from(s.arp_range());
        let turn = i / repeat;
        let tone = match mode {
            1 => turn % tones,
            2 => tones - 1 - turn % tones,
            3 => {
                // Up and back down, the ends played once.
                let period = (2 * tones).saturating_sub(2).max(1);
                let at = turn % period;
                if at < tones { at } else { period - at }
            }
            _ => hash(note.seed ^ hash(turn as u32)) as usize % tones,
        };
        let Some(played) = still().nth(tone % count) else { continue };
        let len = (rate * f64::from(s.arp_gate())).min(span - at);
        emit(at, i32::from(played.key) + 12 * (tone / count) as i32, len, (played.cutoff, played.resonance, played.release), played.porta);
    }
}
