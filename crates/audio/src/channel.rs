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
}

impl Tone {
    /// `key` with its filter left as the instrument has it, not a portamento note.
    pub fn of(key: u8) -> Tone {
        Tone { key, cutoff: 0.0, resonance: 0.0, release: 0.0, porta: false }
    }

    /// Puts `chord` in order, lowest key first, one tone a key: of two notes on one key, the
    /// one with the lower cutoff, then resonance. Sorted in place, so nothing is allocated.
    pub fn order(chord: &mut Vec<Tone>) {
        chord.sort_unstable_by(|a, b| a.key.cmp(&b.key).then(a.cutoff.total_cmp(&b.cutoff)).then(a.resonance.total_cmp(&b.resonance)));
        chord.dedup_by_key(|tone| tone.key);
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
    layers(channels, channel, |index, ch| own(ch, index, note, chord, note.len * f64::from(ch.settings.gate()), out));
}

/// Visits each instrument on `channel` (itself and its layers) that still plays the written note
/// `n` of `notes` `into` ticks after it starts, with the chord it arpeggiates and the ticks of its
/// own gate-scaled length it has left. On an arpeggiating channel the chord (built in `chord`,
/// each key as `tone` has it) is the keys written with `n` that the instrument still holds, led by
/// the first of them: an instrument for which `n` does not lead it is not visited. Nothing is
/// allocated while `chord` has room for the 16 tones a chord is cut to.
pub fn written(
    channels: &[Channel],
    channel: usize,
    (notes, n): (&[Note], &Note),
    into: f64,
    chord: &mut Vec<Tone>,
    tone: impl Fn(&Note) -> Tone,
    mut visit: impl FnMut(usize, &Channel, &[Tone], f64),
) {
    let grouped = channels.get(channel).is_some_and(|ch| ch.settings.arp() != 0);
    layers(channels, channel, |index, instrument| {
        let gate = f64::from(instrument.settings.gate());
        let remaining = f64::from(n.len.max(1)) * gate - into;
        if remaining <= 0.0 {
            return;
        }
        chord.clear();
        if grouped {
            let mut held = notes.iter().filter(|m| !m.muted && !m.slide && m.start == n.start && f64::from(m.len.max(1)) * gate > into);
            if held.next().is_some_and(|first| !std::ptr::eq(first, n)) {
                return;
            }
            chord.extend(std::iter::once(n).chain(held).take(crate::MAX_CHORD).map(&tone));
            Tone::order(chord);
        }
        visit(index, instrument, chord, remaining);
    });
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
            let (Some(key), true) = (key, out.len() < MAX_EVENTS) else { continue };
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
    let alone = [Tone { key: note.key, cutoff: note.cutoff, resonance: note.resonance, release: note.release, porta: note.porta }];
    let keys = if chord.is_empty() { &alone[..] } else { chord };
    // The tones: the chord, octave after octave.
    let tones = keys.len() * usize::from(s.arp_range());
    let (rate, repeat) = (f64::from(division(s.arp_rate())), usize::from(s.arp_repeat()));
    // A held key has no length yet: its arpeggio is cut short when the key comes up.
    let span = if len.is_finite() { len } else { rate * MAX_EVENTS as f64 };
    for i in 0..((span / rate).ceil() as usize).min(MAX_EVENTS) {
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
        let Some(played) = keys.get(tone % keys.len()) else { continue };
        let at = i as f64 * rate;
        let len = (rate * f64::from(s.arp_gate())).min(span - at);
        emit(at, i32::from(played.key) + 12 * (tone / keys.len()) as i32, len, (played.cutoff, played.resonance, played.release), played.porta);
    }
}
