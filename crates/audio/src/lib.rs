//! The LoopCraft audio engine: turns a [`Project`] into samples. One [`Renderer`] serves both the
//! real-time output (the app calls [`Renderer::render`] from the audio callback) and offline export
//! ([`render_offline`]); they share every code path, so what you hear is what you export.
//! [`realtime`] is how the callback gets its block without waiting or allocating.
#![deny(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::unimplemented, clippy::todo, clippy::unreachable)]

use std::collections::HashMap;
use std::sync::Arc;

use loopcraft_dsp::{AudioBuffer, Onset, SoundFont, db_to_gain, note_hz, pan_gains};
use loopcraft_project::{
    AutomationClip, Bars, Channel, Clip, ClipSource, Insert, MarkerKind, PPQ, PluginKind, Project, STEP, Section, Target, Tick, envelope_controller as ev,
};

use channel::{Event, MAX_EVENTS, Played, Tone};

mod additive;
mod analyser;
pub mod channel;
mod cost;
mod fx;
mod granular;
pub mod hosted;
mod impulse;
mod lofi;
mod meter;
pub mod midiout;
mod monitor;
mod more;
mod offline;
mod pdc;
pub mod perform;
pub mod realtime;
mod rounds;
mod sculpt;
mod slicer;
mod stretch;
mod strings;
mod timefx;
mod vocoder;
mod voice;
mod wavetable;

use fx::FxChain;
pub use hosted::Hosts;
use hosted::Place;
use hosted::{Note, Touch};
pub use impulse::{IMPULSE_RATES, Impulses, impulse_rate_problem, unplayable_impulse};
pub use monitor::{MonitorRing, RING_FRAMES};
pub use offline::{FxRender, Offline};
use pdc::{Hold, Pdc};
pub use realtime::{Basis, Callback, Snapshot, Staged};

/// How many levels a spectrum analyser reports ([`Renderer::spectrum`], [`Snapshot::spectra`]).
pub const SPECTRUM_BINS: usize = analyser::SIZE / 2;
use realtime::{Live, Scratch};
pub use sculpt::pitch_moves;
pub use slicer::{SLICE_KEYS, slices};
pub use stretch::{Reading, Stretched};
use voice::{Spare, Voice};
pub use voice::{clip_scatter, crossfade, loop_of};

/// What the files named by [`loopcraft_project::Plugin::sample`] hold, by that path: decoded
/// audio (the bank is used as that map), parsed SoundFonts, and the transients and the markers
/// (frames, in order, each once) of the audio the Slicer cuts at. `prints` tells the bytes of the
/// file each was read from or written to (their length and a hash), where they are known.
#[derive(Clone, Default)]
pub struct SampleBank {
    audio: HashMap<String, Arc<AudioBuffer>>,
    pub fonts: HashMap<String, Arc<SoundFont>>,
    pub onsets: HashMap<String, Arc<[Onset]>>,
    pub markers: HashMap<String, Arc<[usize]>>,
    pub prints: HashMap<String, (u64, u64)>,
}

impl SampleBank {
    pub fn new() -> Self {
        Self::default()
    }
}

impl std::ops::Deref for SampleBank {
    type Target = HashMap<String, Arc<AudioBuffer>>;

    fn deref(&self) -> &Self::Target {
        &self.audio
    }
}

impl std::ops::DerefMut for SampleBank {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.audio
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PlayMode {
    /// Loop one pattern.
    Pattern(usize),
    /// Play the playlist.
    Song,
}

/// What stands between Play and the song moving (recording's count-in and start on input).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum LeadIn {
    #[default]
    None,
    /// [`Renderer::count_bars`] bars of metronome clicks at the tempo.
    Count,
    /// Whatever the player does first: see [`Renderer::go`].
    Input,
}

/// The sound of the metronome and the count-in: each is synthesized, and higher on the first beat of a bar.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ClickSound {
    /// A plain decaying sine.
    #[default]
    Beep,
    /// A short hollow knock with an inharmonic overtone.
    Wood,
    /// Two rounded square tones a fifth-ish apart, ringing a little longer.
    Cowbell,
    /// A bright, very short tick.
    Tick,
}

impl ClickSound {
    pub const ALL: [ClickSound; 4] = [ClickSound::Beep, ClickSound::Wood, ClickSound::Cowbell, ClickSound::Tick];

    /// The click `t` seconds after it starts, pitched at `hz` (higher on the bar). Never louder than 0.45.
    fn sample(self, t: f32, hz: f32) -> f32 {
        let tone = |hz: f32| (t * hz * std::f32::consts::TAU).sin();
        match self {
            ClickSound::Beep => tone(hz) * (-t * 90.0).exp() * 0.35,
            ClickSound::Wood => (tone(hz * 0.75) + 0.5 * tone(hz * 0.75 * 2.76)) * (-t * 220.0).exp() * 0.3,
            ClickSound::Cowbell => ((tone(hz * 0.6) * 3.0).tanh() + (tone(hz * 0.6 * 1.48) * 3.0).tanh()) * (-t * 70.0).exp() * 0.15,
            ClickSound::Tick => tone(hz * 2.0) * (-t * 400.0).exp() * 0.35,
        }
    }
}

const MAX_VOICES: usize = 256;
/// The most keys of a chord an arpeggio runs over.
const MAX_CHORD: usize = 16;
/// The most legato notes' glides and filters and slide notes' glides that wait at once for the
/// voices they take over ([`Handoff`]): every note of a full renderer's worth ([`MAX_VOICES`])
/// with all it becomes ([`MAX_EVENTS`]). Only those due in the stretch wait there for what a
/// note becomes on a channel with portamento ([`Waiting`]); past the limit (no song a person
/// writes) the one due last makes way for an earlier one.
const MAX_HANDOFFS: usize = MAX_VOICES * MAX_EVENTS;
/// The most notes a note becomes that wait at once for their frames ([`Waiting`]): a full
/// renderer's worth ([`MAX_VOICES`]) of notes with all each becomes ([`MAX_EVENTS`]). Past
/// that, the one due last makes way for an earlier one and is not played, as a note past the
/// voice limit is not.
const MAX_WAITING: usize = MAX_VOICES * MAX_EVENTS;

/// A note, echo or arpeggio step waiting for its frame. A lane switch can cancel what a
/// launch left pending. For a channel with portamento, which held note it
/// glides into, and so whose filter it takes over, which note a portamento note glides in from,
/// and which notes the polyphony limit ends, is settled as it sounds, in the order of the
/// frames of all that waits and all that starts, whatever the size of the blocks. Its frame and
/// what it plays are fixed as its note starts; its channel goes by its id, so a rack edit in
/// between moves it along, and a removed channel's are let go.
#[derive(Clone, Copy)]
struct Waiting {
    /// The frame of the renderer's clock it starts at, and the order it was made in, for those
    /// at the same frame.
    frame: u64,
    order: u64,
    /// The [`Channel::id`] of the channel it plays on.
    channel: u32,
    /// What it plays; its length (`event.len`) stays in ticks until it starts, so it is held as
    /// long as the tempo then has it, as a sounding note is through a tempo change.
    event: Event,
    /// The ticks a frame when it was made, for one that starts with the song stopped.
    tps: f64,
    played: Option<LiveKey>,
    seed: u32,
    /// The performance lane its note came from ([`Gate::lane`]).
    lane: usize,
}

impl Waiting {
    fn due(&self) -> (u64, u64) {
        (self.frame, self.order)
    }
}

// Ordered the wrong way round, so that the heap they wait in gives the earliest first.
impl PartialEq for Waiting {
    fn eq(&self, other: &Self) -> bool {
        self.due() == other.due()
    }
}
impl Eq for Waiting {}
impl PartialOrd for Waiting {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}
impl Ord for Waiting {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        other.due().cmp(&self.due())
    }
}

/// Portamento and the polyphony limit both need the voices held at the actual onset.
/// A delayed note can be scheduled before another that will sound first.
fn waits(ch: &Channel) -> bool {
    ch.plugin.kind != PluginKind::HostedInstrument && (ch.settings.porta() > 0.0 || ch.settings.max_voices() > 0)
}

/// Fills `out` with, for each channel of `channels`, how many layers down the nearest channel
/// lies on which what a note of it becomes waits ([`waits`]): 0 for the channel itself, and
/// [`NEVER`] for one whose notes never wait. Layers are followed as [`channel::expand`] follows
/// them (into channels that are not muted, as deep as [`channel::MAX_DEPTH`]), each channel once
/// a pass, so a rack whose layers share channels costs no more than one where they do not.
/// Nothing is allocated while `out` has room for every channel.
fn deferring(channels: &[Channel], out: &mut Vec<u8>) {
    out.clear();
    out.extend(channels.iter().map(|ch| if waits(ch) { 0 } else { NEVER }));
    if out.iter().all(|d| *d == NEVER) {
        return;
    }
    // Each pass finds the channels one layer further up from one that waits.
    for depth in 1..channel::MAX_DEPTH as u8 {
        let mut found = false;
        for (index, ch) in channels.iter().enumerate() {
            if out.get(index).is_none_or(|d| *d < depth) {
                continue;
            }
            let child = |id: &u32| channels.iter().position(|c| c.id == *id && !c.muted);
            if ch.settings.layer.iter().filter_map(child).any(|c| out.get(c).is_some_and(|d| *d < depth)) {
                if let Some(d) = out.get_mut(index) {
                    *d = depth;
                }
                found = true;
            }
        }
        if !found {
            break;
        }
    }
}

/// What [`deferring`] has for a channel whose notes never wait.
const NEVER: u8 = u8::MAX;

/// The most notes of a stretch that may glide into what waits ([`Later`]): as many as can wait
/// at once, each becoming at least one thing that waits. Past it (no song a person writes) the
/// note that starts last makes way for an earlier one and is not played, as a note past the
/// voice limit is not.
const MAX_LATER: usize = MAX_WAITING;

/// A note of a stretch on a channel whose notes may wait ([`deferring`]), put off to be played in the order of the
/// stretch: its block frame, the order it was found in, and where it is written.
#[derive(Clone, Copy)]
struct Later {
    at: usize,
    order: u32,
    pattern: u32,
    id: u32,
    index: u32,
    channel: u32,
    /// The performance lane of its stretch ([`Gate::lane`]).
    lane: usize,
    /// A delayed start waits for the tempo or lane switch at its frame.
    defer: bool,
    /// A slice between the written and audible starts can pass on a hit but cannot start one.
    carry_only: bool,
    /// The ticks of it before the clip it plays in starts ([`Renderer::play_written`]).
    into: f64,
    /// Arrangement clip and upper bound on the local onset for matching a cut.
    clip: Option<(usize, f64)>,
}

/// A written note scheduled on an instrument from one placement of a pattern.
#[derive(Clone, Copy, PartialEq, Eq)]
struct Carried {
    pattern: u32,
    channel: u32,
    instrument: u32,
    start: Tick,
    key: Option<u8>,
    origin: i64,
}

/// The placement as it was when the note was scheduled.
struct Placement {
    track: usize,
    start: Tick,
    end: Tick,
}

impl Placement {
    /// Whether `clip` is what is left of this placement from a boundary inside it: the placement
    /// was sliced there, its left edge trimmed to it, or its left piece removed. A copy stacked
    /// over a placement that still plays on past the boundary starts notes of its own.
    ///
    /// `moved` looks for a placement whose track has been renumbered (a track moved): it is
    /// taken only where no sounding piece of it is left at its old track index (a muted copy
    /// that took that index does not count) and the piece before `clip` on `clip`'s track still
    /// sounds and ends at it.
    fn meets(&self, clip: &Clip, project: &Project, moved: bool) -> bool {
        if self.start >= clip.start || self.end < clip.start || moved == (clip.track == self.track) {
            return false;
        }
        // The placement's piece starting where it did, on `track`.
        let piece = |c: &Clip, track: usize| {
            c.track == track && c.start == self.start && c.source == clip.source && c.offset.checked_add(clip.start - self.start) == Some(clip.offset)
        };
        let sounds = |c: &Clip| !c.muted && project.track_audible(c.track);
        // Compared on the clip's track as it is now: moving the track renumbers both pieces.
        let same = |c: &Clip| piece(c, clip.track);
        // A sounding copy stacked over it plays on past the boundary; a muted one plays nothing.
        if project.clips.iter().any(|c| same(c) && c.end() > clip.start && sounds(c)) {
            return false;
        }
        !moved
            || (!project.clips.iter().any(|c| piece(c, self.track) && sounds(c)) && project.clips.iter().any(|c| same(c) && c.end() == clip.start && sounds(c)))
    }
}

impl Later {
    fn due(&self) -> (usize, u32) {
        (self.at, self.order)
    }
}

/// Adds `next` to `later`, which holds at most `room`: when it is full, the one that starts last
/// makes way for an earlier one. Nothing is allocated.
fn put_off(later: &mut Vec<Later>, room: usize, next: Later) {
    if later.len() < room {
        later.push(next);
    } else if let Some(last) = later.iter_mut().max_by_key(|l| l.due()).filter(|last| last.due() > next.due()) {
        *last = next;
    }
}

/// Adds `next` to `heap`, which holds at most `room` (and has room made for them). When it is
/// full, the eighth of it due last makes way for earlier ones and is let go, and so is all that
/// comes due at or after the first of those (`cut`) until the heap is half empty again: what is
/// let go is always later than what is kept. Nothing is allocated.
fn wait_for(heap: &mut std::collections::BinaryHeap<Waiting>, cut: &mut Option<(u64, u64)>, room: usize, next: Waiting) {
    if heap.len() < room / 2 {
        *cut = None;
    }
    if cut.is_some_and(|cut| next.due() >= cut) {
        return;
    }
    if heap.len() >= room {
        let mut all = std::mem::take(heap).into_vec();
        let keep = room - room / 8;
        if keep < all.len() {
            all.select_nth_unstable_by_key(keep, Waiting::due);
            *cut = all.get(keep..).and_then(|gone| gone.iter().map(Waiting::due).min());
            all.truncate(keep);
        }
        *heap = std::collections::BinaryHeap::from(all);
        if cut.is_some_and(|cut| next.due() >= cut) {
            return;
        }
    }
    heap.push(next);
}

/// Puts `handoff` into `queue` (earliest first, after those due by then), which holds at most
/// `room`: when it is full, the one due last makes way for an earlier one.
fn queue_handoff(queue: &mut Vec<Handoff>, room: usize, handoff: Handoff) {
    if queue.len() >= room {
        if queue.last().is_some_and(|last| last.at > handoff.at) {
            queue.pop();
        } else {
            return;
        }
    }
    let place = queue.partition_point(|h| h.at <= handoff.at);
    queue.insert(place, handoff);
}

/// What waits for the frame of the renderer's clock (`at`) at which it takes over a voice
/// (`voice`, its [`Voice::id`]): a legato note's filter shifts (cutoff, resonance) and its glide
/// (to a pitch, MIDI key and fine, over frames), or a slide note's glide. Each is made in the order
/// of the frames, however many fall in a block. `channel`: the [`Channel::id`] of the voice's
/// channel, whose held voices it goes to if this one is no longer held by then. `note`: the
/// glide is to a note the channel now plays ([`Struck`]), which starts a voice of its own there
/// if no voice of the channel is held by then. Each slide has a nonzero ID shared by all voices
/// it bends. A legato handoff has `slide` set to zero.
#[derive(Clone, Copy)]
struct Handoff {
    voice: u64,
    channel: u32,
    slide: u64,
    /// The slide's source lane, independent of the voice it bends. Zero outside a launch.
    slide_lane: usize,
    at: u64,
    shift: Option<(f32, f32)>,
    glide: Option<(f32, f64)>,
    note: Option<Again>,
}

/// A legato note as it would start on a voice of its own ([`Renderer::start`]): the note, the
/// [`Channel::id`] of its channel, its gate in frames, the step it plays, its seed and the
/// [`Gate::seq`] of its gate, and the frame of the renderer's clock a note of another channel
/// cuts the voice off at (`u64::MAX` for none), which cuts off one it starts too.
#[derive(Clone, Copy)]
struct Again {
    event: Event,
    channel: u32,
    gate: f64,
    played: Option<LiveKey>,
    seed: u32,
    cue: u64,
    cut: u64,
}

/// Notes on the legato notes waiting to take voice `voice` over before `frame` of the
/// renderer's clock that it is cut off there, so that a voice one of them plays on in its place
/// is cut off there too. (A voice that starts at the frame of a note that cuts is not cut off.)
fn cut_taken(handoffs: &mut [Handoff], voice: u64, frame: u64) {
    for again in handoffs.iter_mut().filter(|h| h.voice == voice && h.at < frame).filter_map(|h| h.note.as_mut()) {
        again.cut = again.cut.min(frame);
    }
}

/// Mono legato: held voice `v` plays the note of [`Gate::seq`] `cue` from block frame `at`, held
/// for `gate` frames, with the step it plays; the note it played ends there.
fn take_over(gates: &mut [Gate], v: &mut Voice, at: usize, (gate, played, cue): (f64, Option<LiveKey>, u64)) {
    v.legato(at, gate, played);
    hand_gate(gates, v, at, cue);
}

/// The MIDI note voice `v` plays ends at block frame `at`, where the voice is choked. A mono
/// voice may have gone on, legato, from the key it started with: on its channel, the note that
/// sounds there is the one it plays now.
fn end_midi(midi: &mut midiout::MidiOut, channels: &[Channel], v: &Voice, at: f64) {
    let Some(ch) = channels.get(v.channel) else { return };
    if ch.settings.mono() {
        midi.cut_channel(ch.id, at);
    } else {
        midi.cut(ch.id, v.key, at);
    }
}

/// At block frame `at`, held voice `v` goes on from the note it played to the note of
/// [`Gate::seq`] `cue`: the gate of the one ends there, and the voice plays the other's. Until
/// then a cut of the voice ends the gate it plays ([`cut_gate`]).
fn hand_gate(gates: &mut [Gate], v: &mut Voice, at: usize, cue: u64) {
    if v.cue == cue {
        return;
    }
    if let Some(g) = gates.iter_mut().find(|g| !g.hosted && v.cue != 0 && g.seq == v.cue) {
        g.cut = g.cut.min((at as f64).max(g.on));
        g.voiced = false;
    }
    v.cue = cue;
    // A cut already waiting for the voice ends the new note there too.
    voice_gate(gates, v);
}

/// What a channel last played, for a portamento note ([`loopcraft_project::Note::porta`]) to glide
/// in from: the channel's [`Channel::id`], the frame of the renderer's clock its last notes
/// started at, the [`Voice::id`] of the last of them and the pitch it was last heard at (while
/// the voice sounds, its own is: [`glided_from`]), and the pitch heard of the notes before that
/// frame as it came (NaN for none). A note is kept in mind as it sounds, at its first frame (a
/// legato note once its voice has played the frame its glide starts at), so what never sounds is
/// never glided from; the notes of a chord all glide in from the note before the chord.
#[derive(Clone, Copy)]
struct Struck {
    channel: u32,
    frame: u64,
    voice: u64,
    pitch: f32,
    before: f32,
}

/// The pitch (semitones) a portamento note of channel `channel` that starts at `frame` of the
/// renderer's clock glides in from, in `struck`: NaN for none. `sounding` is the pitch a voice
/// sounds at now, if it still does.
fn glided_from(struck: &[Struck], channel: u32, frame: u64, sounding: impl Fn(u64) -> Option<f32>) -> f32 {
    match struck.iter().find(|s| s.channel == channel) {
        Some(s) if s.frame < frame => sounding(s.voice).unwrap_or(s.pitch),
        Some(s) if s.frame == frame => s.before,
        _ => f32::NAN,
    }
}

/// The pitch the voice of an id among `voices` was last heard at, for [`glided_from`].
fn sounding(voices: &[Voice]) -> impl Fn(u64) -> Option<f32> + '_ {
    move |id| voices.iter().find(|v| v.id == id).map(Voice::heard_pitch)
}

/// `v` has ended: what is kept in mind of it is the pitch it was last heard at.
fn let_go(struck: &mut [Struck], v: &Voice) {
    if let Some(s) = struck.iter_mut().find(|s| s.voice == v.id) {
        s.pitch = v.heard_pitch();
    }
}

/// Keeps in mind in `struck` that channel `channel` plays from frame `frame` of the renderer's
/// clock on voice `voice`, at `pitch` (semitones, MIDI key and fine) for now. A note that started
/// before the last one kept in mind changes nothing. There is room for every channel of the rack,
/// made when a project is staged; past that the channel that played longest ago makes way.
/// `sounding` is as for [`glided_from`]. Nothing is allocated.
fn remember(struck: &mut Vec<Struck>, channel: u32, frame: u64, (voice, pitch): (u64, f32), sounding: impl Fn(u64) -> Option<f32>) {
    let fresh = Struck { channel, frame, voice, pitch, before: f32::NAN };
    let at = match struck.iter().position(|s| s.channel == channel) {
        Some(at) => at,
        None if struck.len() < struck.capacity() => return struck.push(fresh),
        None => match struck.iter().enumerate().min_by_key(|(_, s)| s.frame) {
            Some((at, _)) => at,
            None => return,
        },
    };
    let Some(s) = struck.get_mut(at) else { return };
    if s.channel != channel {
        *s = fresh;
    } else if frame >= s.frame {
        if frame > s.frame {
            (s.frame, s.before) = (frame, sounding(s.voice).unwrap_or(s.pitch));
        }
        (s.voice, s.pitch) = (voice, pitch);
    }
}

/// The most metronome clicks room is kept for: more than sound together at any tempo and block.
const MAX_CLICKS: usize = 64;
/// The points of [`Renderer::scope`].
const SCOPE: usize = 128;
pub use loopcraft_project::CLIP_GAIN_DB;
/// The mark, in the routing scratch, of an insert that already has its place in the render order.
const ROUTED: usize = usize::MAX;

/// Adds `src` into `dst` at `gain`: as it is, or as it was the length of `hold` ago (see [`pdc`]).
fn add_scaled(dst: &mut [Vec<f32>; 2], src: &[Vec<f32>; 2], gain: f32, hold: Option<&mut Hold>) {
    if let Some(hold) = hold {
        return hold.add(dst, src, gain);
    }
    for (d, s) in dst.iter_mut().zip(src) {
        for (d, s) in d.iter_mut().zip(s) {
            *d += s * gain;
        }
    }
}

/// Adds insert `from`'s block into insert `to`'s; stale or equal indexes do nothing.
fn mix_into(bufs: &mut [[Vec<f32>; 2]], from: usize, to: usize, gain: f32, hold: Option<&mut Hold>) {
    if let Ok([src, dst]) = bufs.get_disjoint_mut([from, to]) {
        add_scaled(dst, src, gain, hold);
    }
}

/// The most discontinuities kept between two looks ([`Renderer::take_recording_move`]): past it,
/// the last one takes the later landings.
pub const MAX_MOVES: usize = 8;

/// A discontinuity in armed playback, in song or pattern ticks: where the playhead left and
/// landed, and whether it went round (a wrap) rather than jumped (a seek).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Move {
    pub from: f64,
    pub to: f64,
    pub wrapped: bool,
    /// Only past a full list ([`MAX_MOVES`]), on a wrap: playback went on from where the wrap
    /// landed, left at the first tick and was sought to the second, where it goes on. What lies
    /// between the two was skipped (or is no longer known to have been played).
    pub then: Option<(f64, f64)>,
    /// Made in song mode (the renderer's, which follows a mode switch's seek): a take keeps only
    /// the moves of its own mode.
    pub song: bool,
}

impl Move {
    /// Where playback goes on after this move.
    pub fn lands(&self) -> f64 {
        self.then.map_or(self.to, |(_, to)| to)
    }
}

/// The discontinuities in armed playback since the last look, in the order they happened: a
/// wrap, a seek and a wrap again are three, each played interval between them kept.
#[derive(Clone, Copy, Debug, Default)]
pub struct RecordingMove {
    moves: [Move; MAX_MOVES],
    len: usize,
}

impl RecordingMove {
    /// The moves, oldest first.
    pub fn moves(&self) -> &[Move] {
        &self.moves[..self.len]
    }

    fn push(&mut self, mut next: Move) {
        if self.len == MAX_MOVES {
            // Full: two moves in a row of one mode are one, which makes room. Two seeks first;
            // failing that, the last kept and this one; failing that, the latest pair of one mode.
            let moves = &self.moves;
            let one_mode = |a: &Move, b: &Move| a.song == b.song;
            let pair = (0..MAX_MOVES - 1).find(|&i| !moves[i].wrapped && !moves[i + 1].wrapped && one_mode(&moves[i], &moves[i + 1])).or_else(|| {
                (!one_mode(&moves[MAX_MOVES - 1], &next)).then(|| (0..MAX_MOVES - 1).rev().find(|&i| one_mode(&moves[i], &moves[i + 1]))).flatten()
            });
            match pair {
                Some(i) => {
                    self.moves[i] = fold(self.moves[i], self.moves[i + 1]);
                    self.moves.copy_within(i + 2.., i + 1);
                }
                None => next = fold(self.moves[MAX_MOVES - 1], next),
            }
            self.len -= 1;
        }
        if let Some(free) = self.moves.get_mut(self.len) {
            *free = next;
            self.len += 1;
        }
    }
}

/// Two moves in a row as one. A wrap stays a wrap, and what came after it is a seek from where
/// playback was first seen to leave the lap it reached, so nothing skipped counts as played.
fn fold(first: Move, then: Move) -> Move {
    if first.wrapped {
        let left = first.then.map_or(then.from, |(left, _)| left);
        Move { then: Some((left, then.lands())), ..first }
    } else {
        Move { from: first.from, ..then }
    }
}

/// The whole play a reversed clip plays on with: the song tick it starts at and the ticks per
/// frame there, and in output frames how far it has got and how long it is, both from `first`: its
/// start, or the clip's where that comes first.
struct WholePlay {
    start: f64,
    first: f64,
    tps: f64,
    played: f64,
    len: f64,
}

/// How little before a frame a tick still counts as on it: rounding noise.
const FRAME_ROUNDING: f64 = 1e-6;

pub struct Renderer {
    project: Arc<Project>,
    /// The bar map of `project`, made when it is staged: what the metronome and the effects that
    /// keep time with the song go by in song mode.
    bars: Bars,
    bank: Arc<SampleBank>,
    stretched: Arc<Stretched>,
    impulses: Arc<Impulses>,
    sample_rate: f32,
    pub playing: bool,
    pub looping: bool,
    pub mode: PlayMode,
    /// Playhead in ticks.
    pos: f64,
    /// Ticks per frame of the last block played (0 before the first).
    tps: f64,
    /// Reconstruct playback at a new start, including delayed notes.
    seeked: bool,
    /// Restart overlapping audio clips without reconstructing scheduled notes.
    refresh_audio: bool,
    /// Scheduled notes with their placement's song range and latest possible local note-off.
    /// Bounded like the notes waiting to play, so even dense layers never grow it in the callback.
    carried: Vec<(Carried, Placement, f64)>,
    /// The song-mode loop region (start, end) in ticks.
    loop_range: Option<(f64, f64)>,
    /// Whether song playback does what its markers say (a render of a stretch of the song does
    /// not). A playback that loops is the transport's; one that does not plays the song through
    /// once, as an export does: it passes over pause and record markers, and each jump marker
    /// jumps once.
    pub markers: bool,
    /// Where song playback has reached each playlist marker, in frames rendered (fractional), when
    /// kept ([`Offline::keep_cues`]): a marker passed over has none, one reached twice two.
    cues: Option<Vec<f64>>,
    /// The jump markers that have jumped in a playback that does not loop, a bit each by place.
    /// shortcut: a jump marker past the 128th does not jump there; a wider set if songs need it.
    jumped: u128,
    /// A jump waiting for its line ([`Project::jumps`]): where it is made, and where it goes.
    jump: Option<(f64, f64)>,
    /// A record marker was passed since the interface last asked ([`Renderer::take_record`]).
    record: bool,
    voices: Vec<Voice>,
    /// The [`Voice::id`] the next voice gets.
    next_voice: u64,
    /// The legato notes' filters waiting for their frames, earliest first, with room for
    /// [`MAX_HANDOFFS`] made before the first block; and the frames rendered so far, their clock.
    handoffs: Vec<Handoff>,
    /// Scratch with the same room: the places in `handoffs` of the block's, by voice and then
    /// frame, so each voice finds its own at once.
    by_voice: Vec<usize>,
    elapsed: u64,
    /// What notes became that waits for its frame, earliest first, with room for [`MAX_WAITING`]
    /// made before the first block, and the order the next one is made in; and the frames of the
    /// block being rendered (0 between blocks).
    waiting: std::collections::BinaryHeap<Waiting>,
    made: u64,
    /// Since it was last full, what comes due at or after this is let go ([`wait_for`]).
    cut: Option<(u64, u64)>,
    horizon: usize,
    /// Scratch: the notes of the stretch being played that are put off to be played in order.
    later: Vec<Later>,
    /// What finished voices held on the heap, for the notes to come.
    spare: Spare,
    /// Note scratch: what the note being started becomes on its channel, and the keys of its chord.
    events: Vec<Event>,
    chord: Vec<Tone>,
    fx: Vec<FxChain>,
    /// The delays that keep the mixer's paths together where an effect looks ahead ([`pdc`]).
    pdc: Pdc,
    /// Selected mixer stem (zero is the master), or None for ordinary playback.
    output_insert: Option<usize>,
    /// The project as automation and its Peak Controllers have it; `None` for a project without either.
    live: Option<Live>,
    /// What automation sends installed plugins in the block being rendered ([`Live::sent`]).
    sent: hosted::Sent,
    /// What goes to a MIDI output port, at its frame ([`midiout`]).
    midi_out: midiout::MidiOut,
    /// Scratch for the channels of a reversed clip's voice in that block ([`Live::then`]).
    then: Option<Project>,
    /// What the controllers drive in that block ([`Live::driven`]).
    driven: Vec<Option<f32>>,
    /// The scratch of a block: a buffer and a sidechain bus per insert, the routing order (in
    /// `waiting`, [`ROUTED`] marks an insert that is in the order) and what the playhead passes.
    mix: Scratch,
    /// Post-fader block peak per mixer insert (left, right).
    pub peaks: Vec<[f32; 2]>,
    /// The highest of those since the interface last read them ([`Renderer::snapshot`]): a hit that
    /// falls between two frames still reaches the meters and their peak hold.
    held: Vec<[f32; 2]>,
    /// The last block of the master output, mono, thinned to about `SCOPE` points (for a scope).
    pub scope: Vec<f32>,
    /// Click on every beat while playing (higher on the bar).
    pub metronome: bool,
    /// The mixer track the clicks play through, its fader, mute and effects and all (zero is the
    /// master); `None`, or a track that is not there, plays them straight to the output.
    pub metronome_track: Option<usize>,
    /// What the metronome and the count-in sound like.
    pub click_sound: ClickSound,
    /// Plays at half the project's tempo, which stays as it is: to record a hard part slowly
    /// ([`Renderer::set_half_speed`]).
    half_speed: bool,
    /// Sounding clicks: frames until it starts, seconds elapsed, pitch.
    clicks: Vec<(usize, f32, f32)>,
    /// The lead-in [`Renderer::play`] starts with.
    pub lead_in: LeadIn,
    /// How many bars a count-in ([`LeadIn::Count`]) clicks; 0 counts as 1.
    pub count_bars: u32,
    /// The tick [`Renderer::stop`] goes back to outside a performance: 0 unless a start
    /// position is remembered.
    pub start: f64,
    /// Record is armed: the song plays on past its end, for a take to grow it.
    pub recording: bool,
    /// Position where armed playback began, before the first UI frame or lead-in.
    pub recording_start: Option<f64>,
    /// Position at punch-out, before unarmed playback can wrap or stop.
    pub recording_end: Option<f64>,
    /// Last playing position before Stop rewound the transport.
    pub stopped_at: Option<f64>,
    /// First departure and latest landing since the recording frontend read the playhead.
    recording_move: Option<RecordingMove>,
    /// The lead-in in progress: the ticks of the count bars still to come, infinite while waiting
    /// for [`Renderer::go`].
    lead: Option<f64>,
    /// A file being auditioned from the browser, and how far into it we are (in its frames).
    preview: Option<(Arc<AudioBuffer>, f64)>,
    /// How busy the audio thread is, as the host reports it (see [`Renderer::took`]).
    pub load: Load,
    /// The live audio input on its way to a mixer track ([`monitor`]).
    monitor: monitor::Monitor,
    /// The playlist as it is performed ([`perform`]).
    perform: perform::Perform,
    /// The lane (from 1) whose clip the notes being started come from; 0 for the song's.
    lane: usize,
    /// The lane (from 1) of the stretch of a pattern whose notes are being started, for what
    /// the Envelope Controllers hear of them ([`Gate::lane`]); 0 for the song's.
    note_lane: usize,
    /// The master pitch as a speed where the last block ended: a change glides there from it
    /// over the next block, so held notes bend without a step.
    pitch: f32,
    /// The loaded copies of the project's installed plugins ([`hosted`]).
    hosts: Arc<Hosts>,
    /// An offline render's account of the installed plugins that did not load where it would have
    /// heard them ([`Renderer::account_unloaded`]); `None` while playing live, which keeps none.
    unloaded: Option<Unloaded>,
    /// The notes of hosted instruments, from when they are started to when they end.
    pending: Vec<Pending>,
    /// Block scratch of the hosted instruments: one channel's notes and its sound.
    notes: Vec<Note>,
    hosted_out: [Vec<f32>; 2],
    /// Each channel's pitch wheel as a speed, where the last block ended and where it is going
    /// (see [`Renderer::bend`]); a channel past the end is not bent.
    bends: Vec<[f32; 2]>,
    /// The channels whose wheel is being written into their pitch curve (see
    /// [`Renderer::bend_written`]): until it is back at its middle their notes bend from the
    /// stored pitch, not from the curve's.
    written: Vec<bool>,
    /// Touches played live, for the hosted instruments of their channels at the next block.
    touches: Vec<(usize, Note)>,
    /// The notes started and not yet over, for the Envelope Controllers ([`Renderer::envelopes`]).
    gates: Vec<Gate>,
    /// How many gates have been started, the last one's [`Gate::seq`].
    gate_seq: u64,
    /// How many slides have been queued, the last one's [`Handoff::slide`].
    slide_seq: u64,
    /// The project has an Envelope Controller (as staged: [`realtime::Basis::stage`]). Without
    /// one, no gates are kept and [`Renderer::envelopes`] does nothing.
    enveloping: bool,
    /// The frames rendered so far: the clock a gate's start ([`Gate::on`], from the block's start)
    /// is read on when an Envelope Controller asks whether it heard that note start ([`Envelope::listen`]).
    clock: f64,
    /// What each channel last played, for portamento notes to glide in from ([`Struck`]).
    struck: Vec<Struck>,
    /// Steps written where a key was struck live, which sound already and are still to come where
    /// the playhead is going ([`Renderer::struck_live`]): the pattern, channel id, start and key of
    /// each, and whether it waits for the playhead to wrap first.
    live_strikes: Vec<(usize, u32, Tick, u8, bool)>,
    /// Where the time of a tick of the song is read off (as staged with the project: [`TempoMap`]).
    tempos: Arc<TempoMap>,
    /// The project's notes by start (as staged with the project: [`channel::Onsets`]), where a
    /// written note's chord is looked up.
    onsets: Arc<channel::Onsets>,
    /// The song's clock as the hosted plugins are told it: the seconds from the start of the song
    /// to the playhead at `clock_at` in `clock_mode` at half speed or not (`clock_half`). Read off
    /// [`TempoMap`] where the playhead lands (a seek, a wrap, a jump), where the speed changes, and
    /// while the song stands; moved on by the frames played from there.
    /// The same clock in frames at the render's rate (`clock_frames`), rounded where it is read off
    /// the map and moved on by whole frames, so a plugin counting samples sees each one played.
    secs: f64,
    clock_frames: i64,
    clock_at: f64,
    clock_mode: PlayMode,
    clock_half: bool,
    /// The block's tempo, for the transports [`Renderer::advance`] notes.
    block_tempo: f32,
    /// The tempo a song that ran to its end (it does not loop) last played at: hosted plugins are
    /// told it through the tail, not the tempo past the end (its last tempo clip has run out
    /// there), until the song is played or moved again.
    ended_tempo: Option<f32>,
    /// Block scratch of the hosted plugins: where the song is at the start of each part of the
    /// block ([`hosted::parts`]), by the frame the part starts at, as the plugins are told it, noted
    /// as the playhead passes it. A part is [`hosted::MAX_BLOCK`] frames, but for one cut short where
    /// the song stops playing in it ([`Renderer::parts`]).
    transports: Vec<(usize, hosted::Transport)>,
}

/// A note as an Envelope Controller hears it: the id of the channel that plays it (which stays
/// its own as the rack is edited), the key a player holds for it (as [`Voice::played`] has it: a
/// transposed or layered note, or an arpeggio's, is let go by the key that was pressed), the
/// performance lane whose clip it comes from (from 1; 0 for the song's), which ends it where the
/// lane is cut ([`perform`]), whether a hosted instrument plays it, the order it was started in
/// (`seq`, which its voice knows it by: [`Voice::cue`]), whether a built-in voice still plays it
/// (`voiced`; [`Renderer::keep_gate`]), and the frames it starts and ends at from the start of the
/// next block: where the note ends as written (`off`, infinite while a player holds it, which a
/// tempo change moves as it moves the note's length), and where its voice is cut off before that
/// (`cut`: a mono or cut group's note, a glide on to the next note, which keep their frame), so
/// that it ends at the earlier of the two ([`Gate::end`]).
#[derive(Clone, Copy)]
struct Gate {
    id: u32,
    played: Option<LiveKey>,
    lane: usize,
    hosted: bool,
    seq: u64,
    voiced: bool,
    on: f64,
    off: f64,
    cut: f64,
}

impl Gate {
    /// The frame it ends at.
    fn end(&self) -> f64 {
        self.off.min(self.cut)
    }
}

/// Most touches kept for the next block; more are dropped.
const MAX_TOUCHES: usize = 256;

/// Most live strikes kept at once ([`Renderer::struck_live`]); more are not kept.
const MAX_LIVE_STRIKES: usize = 64;

/// Most notes of built-in instruments kept for the Envelope Controllers ([`Renderer::keep_gate`]):
/// one a voice, and as many again that no voice plays any more but end in the block to come.
const MAX_BUILT_IN_GATES: usize = 2 * MAX_VOICES;

/// A note of a hosted instrument: where it starts and how long it is held, in frames from the
/// start of the next block (it started before that while `started`; a held note's gate is infinite),
/// the key a player holds for it, which lets it go ([`Renderer::note_off`]), and the performance
/// lane it comes from (as its [`Gate`] has it), which ends it where the lane is cut. It ends where
/// its gate does.
#[derive(Clone, Copy)]
struct Pending {
    note_id: i32,
    channel: u32,
    key: u8,
    played: Option<LiveKey>,
    lane: usize,
    vel: f32,
    on: f64,
    gate: f64,
    started: bool,
    ended: bool,
}

/// How hard the audio thread works: the time a block took to render over the time it plays for
/// (above 1 the output drops out). The engine has no clock, so the host measures. And the two
/// things that make an output glitch with load to spare, counted since the renderer was made.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Load {
    /// Smoothed over the last blocks.
    pub average: f32,
    /// The worst recent block; it falls back slowly.
    pub peak: f32,
    /// Frames in the last block.
    pub block: usize,
    /// Blocks the callback could not render because something else held the renderer: each was
    /// a short fade to silence instead ([`Callback`]).
    pub contended: u32,
    /// Allocations on the render path: scratch that had to grow, an effect chain that was not
    /// staged, a note with no finished voice's memory to reuse. A warm renderer makes none.
    pub allocations: u32,
    /// Blocks that took longer to render than they play for: each was heard as a gap.
    pub overruns: u32,
}

impl Load {
    /// The dropouts heard since the renderer was made: blocks not rendered, and blocks rendered late.
    pub fn dropouts(&self) -> u32 {
        self.contended.saturating_add(self.overruns)
    }
}

/// The original rack instrument and physical strike owning a live voice.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct LiveKey {
    channel: u32,
    key: u8,
    strike: u64,
}

impl Renderer {
    pub fn new(project: Arc<Project>, bank: Arc<SampleBank>, sample_rate: f32) -> Self {
        // Build the wavetables here, on the caller's thread, rather than on the first note in the audio callback.
        let _ = wavetable::level(0, 0.0);
        let stretched = Arc::new(Stretched::build(&project, &bank, &Stretched::default()));
        let sample_rate = sane_rate(sample_rate);
        // And the impulse responses of the convolution reverbs.
        let impulses = Arc::new(Impulses::build(&project, &bank, sample_rate, &Impulses::default()));
        let mut renderer = Renderer {
            project: project.clone(),
            bars: Bars::default(),
            bank,
            stretched,
            impulses,
            sample_rate,
            playing: false,
            looping: true,
            mode: PlayMode::Pattern(0),
            pos: 0.0,
            tps: 0.0,
            seeked: true,
            refresh_audio: false,
            carried: Vec::with_capacity(MAX_LATER),
            loop_range: None,
            markers: true,
            cues: None,
            jumped: 0,
            jump: None,
            record: false,
            voices: Vec::with_capacity(MAX_VOICES),
            next_voice: 1,
            handoffs: Vec::with_capacity(MAX_HANDOFFS),
            by_voice: Vec::with_capacity(MAX_HANDOFFS),
            elapsed: 0,
            waiting: std::collections::BinaryHeap::with_capacity(MAX_WAITING),
            made: 0,
            cut: None,
            later: Vec::with_capacity(MAX_LATER),
            horizon: 0,
            spare: Spare::new(MAX_VOICES),
            events: Vec::with_capacity(MAX_EVENTS),
            chord: Vec::with_capacity(MAX_CHORD),
            fx: Vec::new(),
            pdc: Pdc::default(),
            output_insert: None,
            live: None,
            then: None,
            driven: Vec::new(),
            sent: hosted::Sent::default(),
            midi_out: midiout::MidiOut::new(loopcraft_project::PPQ),
            mix: Scratch::default(),
            peaks: Vec::new(),
            held: Vec::new(),
            scope: Vec::with_capacity(SCOPE),
            metronome: false,
            metronome_track: None,
            click_sound: ClickSound::default(),
            half_speed: false,
            clicks: Vec::with_capacity(MAX_CLICKS),
            lead_in: LeadIn::None,
            count_bars: 1,
            start: 0.0,
            recording: false,
            recording_start: None,
            recording_end: None,
            stopped_at: None,
            recording_move: None,
            lead: None,
            preview: None,
            load: Load::default(),
            monitor: monitor::Monitor::default(),
            perform: perform::Perform::default(),
            lane: 0,
            note_lane: 0,
            pitch: project.master_ratio(),
            hosts: Arc::new(Hosts::build(&project, sample_rate, &Hosts::default())),
            unloaded: None,
            pending: Vec::with_capacity(MAX_VOICES),
            notes: Vec::with_capacity(MAX_VOICES),
            hosted_out: [Vec::new(), Vec::new()],
            bends: Vec::new(),
            written: Vec::new(),
            touches: Vec::with_capacity(MAX_TOUCHES),
            // As many as are kept of built-in instruments' notes ([`Renderer::keep_gate`]), and as
            // many as there are hosted instruments' queued notes.
            gates: Vec::with_capacity(MAX_BUILT_IN_GATES + MAX_VOICES),
            gate_seq: 0,
            slide_seq: 0,
            enveloping: false,
            clock: 0.0,
            // Room for the rack is made as the project is staged.
            struck: Vec::new(),
            live_strikes: Vec::with_capacity(MAX_LIVE_STRIKES),
            // The map of the project it is made with, which staging it then keeps.
            tempos: Arc::new(TempoMap::of(&project)),
            onsets: Arc::new(channel::Onsets::of(&project)),
            secs: 0.0,
            clock_frames: 0,
            // Read off the map at the first block.
            clock_at: f64::NAN,
            clock_mode: PlayMode::Pattern(0),
            clock_half: false,
            block_tempo: 130.0,
            ended_tempo: None,
            // One for each part of a block the callback renders ([`hosted::MAX_BLOCK`] at most, and
            // one more where the song stops in it), and of an offline render's.
            transports: Vec::with_capacity(4),
        };
        // As for any project it is given later: its effect chains and scratch are made here.
        let staged = renderer.basis().stage(project);
        drop(renderer.install(staged));
        renderer
    }

    pub fn sample_rate(&self) -> f32 {
        self.sample_rate
    }

    /// The ring a host's input callback pushes the live input into for monitoring (`monitor`).
    pub fn monitor_ring(&self) -> Arc<MonitorRing> {
        self.monitor.ring.clone()
    }

    /// Input monitoring: what the ring is handed is mixed into mixer track `track` (the master
    /// for one that is not there), ahead of its effects; `None` plays none of it.
    pub fn set_monitor(&mut self, track: Option<usize>) {
        self.monitor.set(track);
    }

    /// The frames by which the output is late: the delay of the effects that look ahead on the
    /// longest way to the selected output, which every other way is held back to (`pdc`). An offline
    /// render cuts that much from its start.
    pub fn latency(&self) -> usize {
        self.pdc.output.get(self.output_insert.unwrap_or(0)).copied().unwrap_or(0)
    }

    /// The mixer track the metronome plays through in this block, if it is one that is there.
    fn click_track(&self) -> Option<usize> {
        self.metronome_track.filter(|track| *track < self.mix.bufs.len())
    }

    /// Follows the output device's rate. Sounding notes are dropped: their pitch is rate-bound. So
    /// are the effect chains and the impulse responses, which are made again right here. A host
    /// that shares the renderer with a running callback stages the change instead
    /// ([`Renderer::basis`], [`Basis::retune`], [`Renderer::install`]) and holds it only to swap.
    pub fn set_sample_rate(&mut self, sample_rate: f32) {
        let staged = self.basis().retune(sample_rate);
        drop(self.install(staged));
    }

    /// Plays `project` from the next block on, with whatever it takes made right here: a caller
    /// that shares the renderer with a running callback stages it instead ([`Renderer::basis`],
    /// [`Basis::stage`], [`Renderer::install`]).
    ///
    /// Neither way, nor [`Renderer::set_bank`], stretches anything or makes an impulse response:
    /// when the project then asks for other stretched copies than [`Renderer::stretched`] holds, or
    /// other responses than [`Renderer::impulses`], the caller makes them ([`Stretched::build`],
    /// [`Impulses::build`]) without holding the renderer and hands them to
    /// [`Renderer::set_stretched`] and [`Renderer::set_impulses`].
    pub fn set_project(&mut self, project: Arc<Project>) {
        let staged = self.basis().stage(project);
        drop(self.install(staged));
    }

    /// Swaps in the sample bank and returns the old one, for the caller to drop after it has let
    /// go of the renderer.
    pub fn set_bank(&mut self, bank: Arc<SampleBank>) -> Arc<SampleBank> {
        std::mem::replace(&mut self.bank, bank)
    }

    pub fn stretched(&self) -> Arc<Stretched> {
        self.stretched.clone()
    }

    /// Swaps in the stretched copies and returns the old ones, for the caller to drop after it
    /// has let go of the renderer.
    pub fn set_stretched(&mut self, stretched: Arc<Stretched>) -> Arc<Stretched> {
        std::mem::replace(&mut self.stretched, stretched)
    }

    pub fn impulses(&self) -> Arc<Impulses> {
        self.impulses.clone()
    }

    /// The project it plays, as it was last installed.
    pub fn project(&self) -> Arc<Project> {
        self.project.clone()
    }

    /// The files it plays from.
    pub fn bank(&self) -> Arc<SampleBank> {
        self.bank.clone()
    }

    /// The loaded copies of the project's installed plugins it plays.
    pub fn hosts(&self) -> Arc<Hosts> {
        self.hosts.clone()
    }

    /// Swaps in the loaded plugins and returns those it played before, for the caller to drop
    /// after it has let go of the renderer. The mixer's delays stay as planned: copies that may be
    /// late by other amounts are taken over with a staging instead ([`Basis::stage_hosted`]).
    pub fn set_hosts(&mut self, hosts: Arc<Hosts>) -> Arc<Hosts> {
        let old = std::mem::replace(&mut self.hosts, hosts);
        self.rehost(&old);
        old
    }

    /// The notes hosted instruments were playing go on on the copies that took their place
    /// (loaded again: at another rate, say): each starts again on its new copy as the next block
    /// starts, for what was left of it. (At a new rate, the next block that plays makes that as
    /// many ticks as it was, as it does for a tempo change: [`Renderer::advance`].)
    fn rehost(&mut self, old: &Hosts) {
        let (channels, hosts) = (&self.project.channels, &self.hosts);
        let replaced = |id: u32| {
            let uid = channels.iter().find(|ch| ch.id == id).and_then(|ch| ch.plugin.hosted.as_deref()).map(|h| h.uid);
            uid.is_some_and(|uid| match (old.get(uid), hosts.get(uid)) {
                (Some(was), Some(now)) => !Arc::ptr_eq(was, now),
                (was, now) => was.is_none() && now.is_some(),
            })
        };
        for p in self.pending.iter_mut().filter(|p| p.started && !p.ended && replaced(p.channel)) {
            // From the next block's start to where it ends (never, for a key held down).
            let left = (p.on + p.gate).max(0.0);
            (p.on, p.gate, p.started) = (0.0, left, false);
        }
    }

    /// Swaps in the impulse responses, unless they were made for another sample rate, and returns
    /// those no longer used, for the caller to drop after it has let go of the renderer.
    pub fn set_impulses(&mut self, impulses: Arc<Impulses>) -> Arc<Impulses> {
        if impulses.rate() == self.sample_rate { std::mem::replace(&mut self.impulses, impulses) } else { impulses }
    }

    /// What the spectrum analyser in `slot` of mixer track `insert` measured up to the last block:
    /// the level of each bin from 0 Hz to half the sample rate, where a full-scale sine reads 1.
    /// A loudness meter or a tuner there gives its readings the same way (`loopcraft_project::loudness`, `tuner`).
    pub fn spectrum(&self, insert: usize, slot: usize) -> Option<&[f32]> {
        self.fx.get(insert)?.spectrum(slot)
    }

    /// The region song-mode playback loops over while `looping`; `None` (or an empty range) loops
    /// the whole song.
    pub fn set_loop(&mut self, range: Option<(Tick, Tick)>) {
        self.loop_range = range.filter(|(start, end)| end > start).map(|(start, end)| (f64::from(start), f64::from(end)));
    }

    pub fn pos_ticks(&self) -> f64 {
        self.pos
    }

    pub fn seek(&mut self, tick: f64) {
        self.move_playhead(self.pos, tick.max(0.0), false);
        self.seeked = true;
        self.jump = None;
        self.ended_tempo = None;
        // The song clock is read off the tempo map again, even when the playhead lands where it was.
        self.clock_at = f64::NAN;
        self.release_all();
        // Played from here, a portamento note glides in from nothing that was played elsewhere.
        self.struck.clear();
        if !self.playing {
            self.midi_out.located(self.pos);
        }
    }

    /// Moves the song position as a jump asked for while the song plays: at the next line of
    /// [`Project::jumps`] (the notes that sound play on), or at once when it has none or the
    /// song is not playing.
    pub fn jump(&mut self, tick: f64) {
        let line = self.project.jumps.next(&self.bars, self.pos);
        if self.playing && self.mode == PlayMode::Song && !self.performing() && line > self.pos {
            self.jump = Some((line, tick.max(0.0)));
        } else {
            self.seek(tick);
        }
    }

    /// Whether a record marker was passed since the last call: recording is to start.
    pub fn take_record(&mut self) -> bool {
        std::mem::take(&mut self.record)
    }

    pub fn play(&mut self) {
        self.recording_start = self.recording.then_some(self.pos);
        self.stopped_at = None;
        self.recording_move = None;
        self.playing = true;
        self.seeked = true;
        self.jumped = 0;
        self.ended_tempo = None;
        self.lead = match self.lead_in {
            LeadIn::None => None,
            LeadIn::Count => Some(f64::from(self.metre(self.pos).len) * f64::from(self.count_bars.max(1))),
            LeadIn::Input => Some(f64::INFINITY),
        };
    }

    /// The lead-in the song is in: playing, but not moving yet.
    pub fn leading(&self) -> LeadIn {
        match self.lead.filter(|_| self.playing) {
            None => LeadIn::None,
            Some(left) if left.is_infinite() => LeadIn::Input,
            Some(_) => LeadIn::Count,
        }
    }

    /// The input a waiting song waits for has come: it moves from the next block on.
    pub fn go(&mut self) {
        if self.leading() == LeadIn::Input {
            self.lead = None;
        }
    }

    /// Stops and rewinds: to [`Renderer::start`], or while performing, to where the performance
    /// began (every lane stops).
    pub fn stop(&mut self) {
        if self.playing {
            self.stopped_at = Some(self.pos);
        }
        self.playing = false;
        let home = if self.perform.on {
            self.stop_lanes(self.pos);
            self.perform.home
        } else {
            self.start
        };
        self.seek(home);
    }

    pub fn pause(&mut self) {
        self.playing = false;
        self.release_all();
    }

    /// Ends the voices `keep` turns down; what they held on the heap stays for the notes to come.
    fn retain_voices(&mut self, mut keep: impl FnMut(&Voice) -> bool) {
        let (spare, gates, struck) = (&mut self.spare, &mut self.gates, &mut self.struck);
        self.voices.retain_mut(|v| {
            let kept = keep(v);
            if !kept {
                let_go(struck, v);
                v.reclaim(spare);
                unvoice(gates, v);
            }
            kept
        });
    }

    fn release_all(&mut self) {
        // What an arpeggio or an echo had still to play is never heard.
        self.retain_voices(|v| v.delay == 0);
        self.handoffs.clear();
        self.waiting.clear();
        for v in &mut self.voices {
            v.release(true);
        }
        self.pending.retain_mut(|p| {
            p.gate = (-p.on).max(0.0);
            p.started
        });
        self.gates.clear();
        self.midi_out.release(self.midi_out.now);
    }

    /// What goes to a MIDI output port ([`midiout`]): the notes the song starts and ends, and the
    /// clock with start, continue, stop and the song position. Switched off, what sounds ends and
    /// the devices that follow stop.
    pub fn set_midi_out(&mut self, notes: bool, sync: bool) {
        let out = &mut self.midi_out;
        if !notes {
            out.silence(0.0);
        }
        if !sync {
            out.halt(0.0);
        }
        (out.notes, out.sync) = (notes, sync);
    }

    /// Before another port takes the MIDI output's place: the sync pauses (no start or clock until
    /// [`Renderer::pause_midi_sync`] lifts it with the new port open), the notes the old port
    /// sounds end, and all the renderer holds for it goes to `send` now, even while audio
    /// callbacks run: a callback after the switch would hand it to the new port. While a patch
    /// waits ([`Renderer::hold_midi`]), what was noted since it was queued is for the port the
    /// patch goes to, and stays until the patch has gone ([`Renderer::midi_patched`]).
    pub fn leave_midi_port(&mut self, send: impl FnMut(&midiout::Outgoing)) {
        self.midi_out.leave_port(send);
    }

    /// Another port took the MIDI output's place (or the same one was opened again), and what
    /// follows the clock there was told nothing yet: with the song playing it is told where the
    /// song is and continues at the next sixteenth, and no clock goes before that.
    pub fn restart_midi_sync(&mut self) {
        self.midi_out.restart();
    }

    /// While `on`, the MIDI output's port is being replaced: the sync stops on the old one and
    /// sends nothing (no start, no clock) until this is switched off with the new port open, and
    /// then begins there as [`Renderer::restart_midi_sync`] does.
    pub fn pause_midi_sync(&mut self, on: bool) {
        self.midi_out.pause(on);
    }

    /// Hands over what the MIDI output is to send, in order, each `at` frames into the last
    /// [`Renderer::render`] (0 for what came between calls): a host that drains it after each call
    /// sends each one that many frames after the block's own time. Like the metronome, each is
    /// as late as the mix is ([`Renderer::latency`]), so it goes with the sound it plays along
    /// with. Never allocates.
    pub fn drain_midi(&mut self, mut send: impl FnMut(&midiout::Outgoing)) {
        self.hand_midi(|o| {
            send(o);
            true
        });
    }

    /// As [`Renderer::drain_midi`], to an output that may have no room: `send` answers whether it
    /// took the message. The end of a note it did not take is not handed over, and a start goes
    /// again at the next sixteenth.
    pub fn hand_midi(&mut self, send: impl FnMut(&midiout::Outgoing) -> bool) {
        self.midi_out.drains = self.midi_out.drains.wrapping_add(1);
        let late = u32::try_from(self.latency()).unwrap_or(u32::MAX);
        self.midi_out.drain(late, send);
    }

    /// Someone else than who drains this has to act on the MIDI output first: send a patch to its
    /// port, or (`port`) open the port just picked. Unless the song plays already, what it plays
    /// is for that port, and handed over once that is done ([`Renderer::midi_patched`]). A patch
    /// alone is waited for a quarter of a second at most; a port, until it is in place.
    pub fn hold_midi(&mut self, port: bool) {
        if !self.playing {
            let out = &mut self.midi_out;
            if out.hold == 0 {
                out.held_from = out.out.len();
            }
            out.hold = if port { usize::MAX } else { out.hold.max((self.sample_rate / 4.0) as usize) };
        }
    }

    /// What the MIDI output waited for ([`Renderer::hold_midi`]) is done.
    pub fn midi_patched(&mut self) {
        self.midi_out.hold = 0;
    }

    /// Hands over what the MIDI output is to send when no host drains it after each render (no
    /// audio callback: a headless run, the audio device gone), to be sent at once. `now` is the
    /// caller's clock, in seconds. Nothing goes while a callback has drained within the last two
    /// of its calls' length (a tenth of a second at least), so what a command noted between two
    /// callbacks waits for the next one, in its place after what the output still holds.
    pub fn drain_midi_unheard(&mut self, now: f64, send: impl FnMut(&midiout::Outgoing)) {
        if self.watch_midi_drains(now) {
            return;
        }
        let out = &self.midi_out;
        let call = out.call as f64 / f64::from(self.sample_rate.max(1.0));
        if now - out.seen_at < (2.0 * call).max(0.1) {
            return;
        }
        self.drain_midi_now(send);
    }

    /// Hands over at once all the MIDI output holds, to be sent at once, even while audio
    /// callbacks drain it: before the port is replaced, what was noted for the old one goes there.
    pub fn drain_midi_now(&mut self, send: impl FnMut(&midiout::Outgoing)) {
        self.midi_out.out.iter().for_each(send);
        self.midi_out.out.clear();
        self.midi_out.held_from = 0;
    }

    /// Notes, at `now` on the caller's clock, whether a callback has drained since the last look
    /// (true if so), sending nothing: a caller that holds back from [`Renderer::drain_midi_unheard`]
    /// for now still tells it when callbacks stopped, so it does not wait again once it may send.
    pub fn watch_midi_drains(&mut self, now: f64) -> bool {
        let out = &mut self.midi_out;
        let drained = out.drains != out.seen;
        if drained {
            (out.seen, out.seen_at) = (out.drains, now);
        }
        drained
    }

    /// Auditions `audio` from its start, straight to the output; `None` stops it. Returns the
    /// audio auditioned before, for the caller to drop after it has let go of the renderer.
    /// Like the metronome it starts as late as the mix is ([`Renderer::latency`]), so that what
    /// is auditioned along with the song is heard along with it.
    pub fn preview(&mut self, audio: Option<Arc<AudioBuffer>>) -> Option<Arc<AudioBuffer>> {
        let late = self.latency() as f64 / f64::from(self.sample_rate);
        let waiting = |a: Arc<AudioBuffer>| (0.0 - late * f64::from(a.sample_rate), a);
        std::mem::replace(&mut self.preview, audio.map(waiting).map(|(at, a)| (a, at))).map(|(old, _)| old)
    }

    /// How far into the auditioned audio playback is, in its frames; `None` when nothing is auditioned.
    pub fn preview_pos(&self) -> Option<f64> {
        self.preview.as_ref().filter(|preview| unplayed(preview)).map(|(_, at)| at.max(0.0))
    }

    /// Starts a held note (keyboard, piano-roll preview); ends with [`Renderer::note_off`].
    pub fn note_on(&mut self, channel: usize, key: u8, vel: f32) {
        self.hold_note(channel, key, vel, key);
    }

    /// Play a pitch that will be released with a different key.
    pub fn hold_note(&mut self, channel: usize, key: u8, vel: f32, hold: u8) {
        self.hold_strike(channel, key, vel, hold, 0);
    }

    /// Start an independently releasable strike of this pitch.
    pub fn strike_on(&mut self, channel: usize, key: u8, vel: f32, strike: u64) {
        self.hold_strike(channel, key, vel, key, strike);
    }

    /// Start a strike whose release key can differ from its sounding pitch.
    pub fn hold_strike(&mut self, channel: usize, key: u8, vel: f32, hold: u8, strike: u64) {
        let (project, tps) = (self.project.clone(), self.ticks_per_sample(self.block_tempo()));
        self.chord.clear();
        let note = Played { key, vel, pan: 0.0, fine: 0.0, cutoff: 0.0, resonance: 0.0, release: 0.0, len: f64::INFINITY, seed: u32::from(key), porta: false };
        // A key struck while automation plays starts as the song's notes do, with what the curves
        // under the playhead set (a recorded pitch wheel among them), read there now: what the last
        // block read may be from before a seek or an edit.
        let mut live = self.live.take();
        let automated = self.automate(live.as_mut(), &project);
        // A song without automation yet still starts the key at the pitch of a wheel being written.
        let mut bent = None;
        if !automated && self.written.contains(&true) {
            let mut channels = project.channels.clone();
            for (ch, channel) in channels.iter_mut().enumerate().filter(|(ch, _)| self.written.get(*ch).copied().unwrap_or(false)) {
                channel.pitch = self.written_pitch(ch, channel.pitch);
            }
            bent = Some(channels);
        }
        let channels = live
            .as_ref()
            .filter(|_| automated)
            .map(|live| &live.project.channels)
            .filter(|c| c.len() == project.channels.len())
            .or(bent.as_ref())
            .unwrap_or(&project.channels);
        if let Some(ch) = channels.get(channel) {
            self.events.clear();
            channel::expand(channels, channel, &note, &self.chord, &mut self.events);
            self.play_events(channels, note.seed, 0, tps, Some(LiveKey { channel: ch.id, key: hold, strike }), false);
        }
        self.live = live;
        self.unwrite_without_curves();
    }

    pub fn note_off(&mut self, channel: usize, key: u8) {
        self.strike_off(channel, key, 0);
    }

    pub fn strike_off(&mut self, channel: usize, key: u8, strike: u64) {
        let Some(ch) = self.project.channels.get(channel) else { return };
        let played = Some(LiveKey { channel: ch.id, key, strike });
        self.let_go(|held| held == played);
    }

    /// Ends the notes of the keys `held` picks (a player's channel ID and key).
    fn let_go(&mut self, held: impl Fn(Option<LiveKey>) -> bool) {
        // Its notes still to start (an arpeggio's, an echo's) never do; those that sound, held or
        // an arpeggio's step that had longer to go, end here: on a hosted instrument as on the
        // built-in ones, and for the Envelope Controllers alike. A hosted instrument is let go of
        // only the notes it was handed: one it has not been (its time came while it was busy) is
        // never handed to it.
        self.pending.retain_mut(|p| {
            if !held(p.played) {
                return true;
            }
            p.gate = p.gate.min((-p.on).max(0.0));
            p.started
        });
        self.gates.retain_mut(|g| {
            if !held(g.played) {
                return true;
            }
            g.off = g.off.min(0.0);
            g.on < 0.0 && g.on < g.end()
        });
        // What its arpeggio and echoes had still to play goes with it.
        self.retain_voices(|v| !held(v.played) || v.delay == 0);
        self.waiting.retain(|w| !held(w.played));
        // Cancel its pending legato notes before they can start a replacement voice.
        self.handoffs.retain(|h| h.note.is_none_or(|again| !held(again.played)));
        for v in self.voices.iter_mut().filter(|v| held(v.played) && v.gate.is_infinite()) {
            v.release(false);
        }
    }

    /// The pitch wheel of `channel` moved to `amount` (-1 to 1): its notes bend that far of its
    /// bend range, gliding there over the next block, and a hosted instrument is handed the wheel.
    pub fn bend(&mut self, channel: usize, amount: f32) {
        let amount = if amount.is_finite() { amount.clamp(-1.0, 1.0) } else { 0.0 };
        let Some(range) = self.project.channels.get(channel).map(|ch| f32::from(ch.settings.bend_range())) else { return };
        if self.bends.len() <= channel {
            self.bends.resize(channel + 1, [1.0; 2]);
        }
        if let Some(bend) = self.bends.get_mut(channel) {
            bend[1] = (amount * range / 12.0).exp2();
        }
        if amount == 0.0 {
            self.bend_written(channel, false);
        }
        self.touch(channel, Note { at: 0, key: 0, vel: amount, note_id: -1, touch: Touch::Bend });
    }

    /// With no automation left to play (an undo took the curve a wheel was written into), a
    /// wheel still marked as written is heard as a wheel again: its held notes bend.
    fn unwrite_without_curves(&mut self) {
        if self.live.is_none() {
            for channel in 0..self.written.len() {
                if self.written.get(channel).copied().unwrap_or(false) {
                    self.bend_written(channel, false);
                }
            }
        }
    }

    /// Whether the wheel of `channel`, off its middle, is being written into the channel's pitch
    /// curve. While it is, the wheel is heard over the channel's stored pitch and not over the
    /// curve, which holds the bend already: it is heard once, from the first note struck, and
    /// for as long as it is held, wherever the playhead goes. Letting it back to the middle
    /// ([`Renderer::bend`]) hands the pitch back to the curve.
    pub fn bend_written(&mut self, channel: usize, written: bool) {
        let bent = self.bends.get(channel).is_some_and(|bend| bend[1] != 1.0);
        if self.written.len() <= channel {
            if !written {
                return;
            }
            self.written.resize(channel + 1, false);
        }
        if let Some(flag) = self.written.get_mut(channel) {
            let was = std::mem::replace(flag, written && bent);
            // Its notes were not bent while it was written: they bend from their middle again.
            if was
                && !*flag
                && let Some(bend) = self.bends.get_mut(channel)
            {
                bend[0] = 1.0;
            }
        }
    }

    /// The pitch of `channel`, `stored` in the project, while its wheel is written: the whole bend,
    /// or as far as the output range of the pitch curve playing here lets the take play it back.
    fn written_pitch(&self, channel: usize, stored: f32) -> f32 {
        let bent = stored + 12.0 * self.bends.get(channel).map_or(1.0, |bend| bend[1]).log2();
        let Some(ch) = self.project.channels.get(channel).filter(|_| self.mode == PlayMode::Song) else { return bent };
        let target = Target::ChannelPitch { channel: ch.id };
        // (An empty curve gives no pitch: the wheel is written into the one that does, as [`automation_clip_at`] picks.)
        let plays = |(_, auto, local): &(&Clip, &AutomationClip, f64)| auto.value_at(*local, self.project.tempo).is_some();
        let curve = automation_of(&self.project, self.pos, |of| *of == target).filter(plays).last();
        curve.zip(self.project.automation_scale(&target)).map_or(bent, |((_, auto, _), scale)| {
            let range = auto.output_range();
            scale.units(range.units(range.level(scale.level(bent))))
        })
    }

    /// How hard `key` of `channel` is pressed (0–1), or every key of it for `None`: for a hosted
    /// instrument; the built-in ones do not answer to it.
    pub fn press(&mut self, channel: usize, key: Option<u8>, pressure: f32) {
        let vel = if pressure.is_finite() { pressure.clamp(0.0, 1.0) } else { 0.0 };
        let (key, touch) = key.map_or((0, Touch::ChannelPressure), |key| (key.min(127), Touch::Pressure));
        self.touch(channel, Note { at: 0, key, vel, note_id: -1, touch });
    }

    fn touch(&mut self, channel: usize, note: Note) {
        if self.touches.len() < MAX_TOUCHES {
            self.touches.push((channel, note));
        }
    }

    /// A step (a note no longer than [`STEP`]) was just written at `start` of `pattern` where a
    /// key was struck live, at its tick `struck`, and the key sounds it already. When it plays
    /// after that (swing and the channel's time offset included), the playhead's first arrival
    /// there does not start it again; a seek or a wrap before then lets that go. A step rounded
    /// past the end of the pattern into the next lap (`next_lap`) is waited for through the wrap.
    pub fn struck_live(&mut self, pattern: usize, channel_id: u32, start: Tick, key: u8, struck: f64, next_lap: bool) {
        let Some(ch) = self.project.channels.iter().find(|c| c.id == channel_id) else { return };
        // As [`Renderer::trigger`] places it.
        let swing = f64::from(self.project.swing.clamp(0.0, 1.0)) * f64::from(STEP) / 3.0;
        let ms = self.ticks_per_sample(self.block_tempo()) * f64::from(self.sample_rate) / 1000.0;
        let onset = channel::start(ch, start, swing, ms);
        // A playhead that has wrapped since the strike waits for no wrap: the step is ahead of it, or played.
        let entry = match (next_lap, self.pos < struck) {
            (true, false) => Some(true),
            (true, true) => (onset >= self.pos).then_some(false),
            (false, _) => (onset >= struck).then_some(false),
        };
        if let Some(waits) = entry.filter(|_| self.live_strikes.len() < MAX_LIVE_STRIKES) {
            self.live_strikes.push((pattern, channel_id, start, key, waits));
        }
    }

    pub fn voice_count(&self) -> usize {
        self.voices.len()
    }

    /// How many effects smart disable has asleep as of the last block.
    pub fn effects_asleep(&self) -> usize {
        self.fx.iter().zip(&self.project.mixer).filter(|(_, insert)| !insert.bypass).map(|(fx, insert)| fx.asleep(&insert.effects)).sum()
    }

    /// The host's report on the block it just rendered: `secs` on its clock for `frames` of audio.
    pub fn took(&mut self, secs: f64, frames: usize) {
        let ratio = (secs * f64::from(self.sample_rate) / frames.max(1) as f64) as f32;
        let ratio = if ratio.is_finite() { ratio.clamp(0.0, 100.0) } else { 0.0 };
        let (average, peak) = (self.load.average + (ratio - self.load.average) * 0.1, ratio.max(self.load.peak * 0.999));
        let overruns = self.load.overruns.saturating_add(u32::from(ratio > 1.0));
        self.load = Load { average, peak, block: frames, overruns, ..self.load };
    }

    /// The tempo the next block plays at: the stored one unless a tempo clip lies under the playhead.
    fn block_tempo(&self) -> f32 {
        let tempo = if self.mode == PlayMode::Song { tempo_after(&self.project, self.pos) } else { sane_tempo(self.project.tempo) };
        tempo * self.speed()
    }

    /// Whether playback goes at half the project's tempo.
    pub fn half_speed(&self) -> bool {
        self.half_speed
    }

    /// Plays at half the project's tempo, or at it again. Changed while playing, the notes that
    /// sound play on (their gates keep their ticks, as at any tempo change), and the audio clips
    /// start again from where the song is, at the new speed.
    pub fn set_half_speed(&mut self, on: bool) {
        if on != std::mem::replace(&mut self.half_speed, on) && self.playing {
            for v in self.voices.iter_mut().filter(|v| v.recorded()) {
                v.release(true);
            }
            self.refresh_audio = true;
        }
    }

    /// How fast playback goes against the project's tempo ([`Renderer::half_speed`]).
    fn speed(&self) -> f32 {
        if self.half_speed { 0.5 } else { 1.0 }
    }

    fn ticks_per_sample(&self, tempo: f32) -> f64 {
        f64::from(tempo) * f64::from(PPQ) / (60.0 * f64::from(self.sample_rate))
    }

    /// Where playback wraps or ends; `None` plays on (an empty song, or one being recorded into).
    fn end_tick(&self) -> Option<f64> {
        match self.mode {
            PlayMode::Pattern(i) => Some(f64::from(self.project.pattern_len(i))),
            PlayMode::Song if self.recording => self.song_end_marker().map(f64::from),
            PlayMode::Song => Some(f64::from(self.project.song_len())).filter(|&l| l > 0.0),
        }
    }

    /// Where the playhead goes when it wraps, and where it wraps or ends: the loop region when one
    /// is set and playback loops in song mode, else the whole pattern or song. A performance
    /// plays on: what is launched goes round by itself.
    fn wrap(&self) -> (f64, Option<f64>) {
        if self.performing() {
            return (0.0, None);
        }
        match self.loop_region() {
            Some((start, end)) => (start, Some(end)),
            None => (0.0, self.end_tick()),
        }
    }

    /// Exclusive song recording boundary, with a destination for notes snapped into the next loop lap.
    pub fn song_recording_boundary(&self) -> Option<(Option<Tick>, Tick)> {
        if self.mode != PlayMode::Song || self.performing() {
            return None;
        }
        if let Some((from, to)) = self.loop_region() { Some((Some(from as Tick), to as Tick)) } else { self.song_end_marker().map(|end| (None, end)) }
    }

    fn song_end_marker(&self) -> Option<Tick> {
        self.project.markers.iter().filter(|m| m.kind == MarkerKind::End && m.tick > 0).map(|m| m.tick).min()
    }

    /// The loop region playback goes round at [`Renderer::wrap`], in ticks: set, looping, in song
    /// mode and not performing. None where playback goes on to the end of the pattern or song.
    fn loop_region(&self) -> Option<(f64, f64)> {
        self.loop_range.filter(|_| self.looping && self.mode == PlayMode::Song && !self.performing())
    }

    /// What cuts song playback short next: a jump waiting for its line, or the first marker after
    /// the playhead and up to `end` that acts on this playback. Where it is, and the marker's
    /// place (`None` for the jump). Markers on the tick playback starts or lands on do not act.
    fn next_stop(&self, end: Option<f64>) -> Option<(f64, Option<usize>)> {
        if self.mode != PlayMode::Song || self.performing() {
            return None;
        }
        let acts = |i: usize, kind: MarkerKind| match kind {
            MarkerKind::Jump => self.looping || (bit(i) != 0 && self.jumped & bit(i) == 0),
            MarkerKind::Pause | MarkerKind::Record => self.looping,
            MarkerKind::Stop | MarkerKind::Skip => true,
            MarkerKind::Plain | MarkerKind::Loop | MarkerKind::End | MarkerKind::Signature => false,
        };
        let markers = &self.project.markers;
        let first = markers.partition_point(|m| f64::from(m.tick) <= self.pos);
        let marker = markers
            .iter()
            .enumerate()
            .skip(first)
            .filter(|_| self.markers)
            .map(|(i, m)| (f64::from(m.tick), i, m.kind))
            .take_while(|(at, ..)| end.is_none_or(|end| *at <= end))
            .find(|(_, i, kind)| acts(*i, *kind))
            .map(|(at, i, _)| (at, Some(i)));
        let waiting = self.jump.map(|(at, _)| (at.max(self.pos), None));
        match (marker, waiting) {
            (Some(marker), Some(waiting)) => Some(if waiting.0 <= marker.0 { waiting } else { marker }),
            (marker, waiting) => marker.or(waiting),
        }
    }

    /// Does what the marker at place `marker` says (`None`: makes the jump that waited for its
    /// line), the playhead having reached `at`.
    fn act(&mut self, at: f64, marker: Option<usize>) {
        let Some((i, kind, to)) = marker.and_then(|i| self.project.markers.get(i).map(|m| (i, m.kind, f64::from(m.to)))) else {
            if let Some((_, to)) = self.jump.take() {
                self.land(at, to);
            }
            return;
        };
        match kind {
            MarkerKind::Jump => {
                self.jumped |= bit(i);
                let line = self.project.jumps.next(&self.bars, at);
                if line > at { self.jump = Some((line, to)) } else { self.land(at, to) }
            }
            MarkerKind::Skip => {
                let next = self.project.markers.iter().map(|m| f64::from(m.tick)).filter(|tick| *tick > at).reduce(f64::min);
                if let Some(to) = next.or_else(|| self.end_tick()) {
                    self.land(at, to);
                }
            }
            MarkerKind::Pause => {
                self.pause();
                // Played up to the marker's frame, the playhead is put back on its tick: no move,
                // so the song clock keeps the time played.
                self.pos = at;
                self.clock_at = at;
            }
            MarkerKind::Stop => self.stop(),
            MarkerKind::Record => self.record = true,
            MarkerKind::Plain | MarkerKind::Loop | MarkerKind::End | MarkerKind::Signature => {}
        }
    }

    /// Playback goes on at `to`, the notes that sound playing on, as when it wraps.
    fn land(&mut self, at: f64, to: f64) {
        self.seeked = to <= at;
        // No frames elapse across a forward jump. It can skip any number of
        // slice boundaries, so match scheduled hits until their note-off.
        if !self.seeked {
            for (note, span, off) in &mut self.carried {
                if f64::from(span.end) >= at {
                    span.end = (note.origin as f64 + *off).ceil() as Tick;
                }
            }
        }
        self.refresh_audio = true;
        // The devices that follow the clock are stopped there, and told the new place at its next sixteenth.
        if to.max(0.0) != at {
            self.midi_out.halt(self.midi_out.now);
        }
        self.move_playhead(self.pos, to.max(0.0), false);
    }

    fn move_playhead(&mut self, from: f64, to: f64, wrapped: bool) {
        // A live strike's step is only waited for where the playhead was going: past this wrap, for one rounded into the next lap.
        self.live_strikes.retain_mut(|s| std::mem::replace(&mut s.4, false) && wrapped);
        if self.playing && self.recording && self.lead.is_some() {
            // Moved during the lead-in: the take begins where playback will.
            self.recording_start = Some(to);
        } else if self.playing && self.recording && from != to {
            // Each in its turn: what was played between two of them belongs to the take.
            self.recording_move.get_or_insert_default().push(Move { from, to, wrapped, then: None, song: self.mode == PlayMode::Song });
        }
        self.pos = to;
    }

    /// Takes the discontinuity observed alongside the current playhead position.
    pub fn take_recording_move(&mut self) -> Option<RecordingMove> {
        self.recording_move.take()
    }

    /// Starts a voice on one of `channels` (the project's, with any automation applied) and hands
    /// it back; `None` when the channel has nothing to play it with. `copy` is the stretched
    /// audio of an audio clip with a stretch of its own, played in place of the channel's.
    fn spawn(
        &mut self,
        channels: &[Channel],
        channel: usize,
        key: u8,
        vel: f32,
        pan: f32,
        delay: usize,
        gate: f64,
        skip_secs: f64,
        copy: Option<&Arc<AudioBuffer>>,
    ) -> Option<&mut Voice> {
        if self.voices.len() >= MAX_VOICES {
            // Steal the oldest voice rather than drop the new note; the Envelope Controllers no
            // longer hear its note from here, and never hear one it had still to start.
            let mut stolen = self.voices.remove(0);
            let_go(&mut self.struck, &stolen);
            // Nor does its note go on at the MIDI output past what was heard of it.
            self.midi_out.end_note(stolen.cue, stolen.played_up_to() as f64);
            stolen.reclaim(&mut self.spare);
            self.gates.retain_mut(|g| {
                if g.hosted || stolen.cue == 0 || g.seq != stolen.cue {
                    return true;
                }
                g.off = g.off.min(0.0);
                g.voiced = false;
                g.on < 0.0 && g.on < g.end()
            });
        }
        // Stretched copies go by what the project stores, never by automation.
        let stretched = copy.or_else(|| self.stretched.get(&self.project.channels.get(channel)?.plugin, &self.bank, sane_tempo(self.project.tempo)));
        let (ch, sr) = (channels.get(channel)?, self.sample_rate);
        let id = ch.id;
        let started = Voice::start(channel, ch, &self.bank, stretched, sr, key, vel, pan, delay, gate, skip_secs, &mut self.spare);
        // Whatever the voice was, the word that it plays a clip was for it alone.
        self.spare.clip = false;
        self.spare.continued = false;
        let mut v = started?;
        // A closed hat cuts off the open hats of its kit that ring as it starts, in whichever
        // order the two were started.
        let other = v.hat().map(|open| !open);
        let hats = self.voices.iter_mut().filter(|o| o.channel == channel && other.is_some() && o.hat() == other);
        let (gates, midi) = (&mut self.gates, &mut self.midi_out);
        // What is cut off ends on the MIDI output there too.
        match v.hat() {
            Some(false) => hats.filter(|open| open.delay <= delay).for_each(|open| {
                open.fade_out(delay - open.delay);
                if open.played.is_none() {
                    midi.cut(id, open.key, delay as f64);
                }
                cut_gate(gates, open);
            }),
            Some(true) => {
                if let Some(at) = hats.map(|closed| closed.delay).filter(|at| *at > delay).min() {
                    v.fade_out(at - delay);
                    midi.cut(id, key, at as f64);
                }
            }
            None => {}
        }
        // A pad of a choke group cuts off what rings of its group as it starts, itself included,
        // and is cut off by the next hit of the group that waits for its time in this block.
        if v.group() > 0 {
            let group = v.group();
            let mut next = None::<usize>;
            for o in self.voices.iter_mut().filter(|o| o.channel == channel && o.group() == group) {
                if o.delay <= delay {
                    o.fade_out(delay - o.delay);
                    if o.played.is_none() {
                        self.midi_out.cut(id, o.key, delay as f64);
                    }
                    cut_gate(&mut self.gates, o);
                } else {
                    next = Some(next.map_or(o.delay, |at| at.min(o.delay)));
                }
            }
            if let Some(at) = next {
                v.fade_out(at - delay);
                self.midi_out.cut(id, key, at as f64);
            }
        }
        v.lane = self.lane;
        v.id = self.next_voice;
        self.next_voice = self.next_voice.wrapping_add(1);
        self.voices.push(v);
        self.voices.last_mut()
    }

    /// Plays the expanded events from block frame `at`: each gets a voice, now or
    /// waiting for its time. `played` is the key a player holds for it.
    /// shortcut: the waiting voices keep their frame through a tempo change; schedule them in
    /// ticks if arpeggios drift audibly under tempo automation.
    fn play_events(&mut self, channels: &[Channel], seed: u32, at: usize, tps: f64, played: Option<LiveKey>, defer: bool) {
        let mut events = std::mem::take(&mut self.events);
        // In the order they sound, so each finds the notes before it.
        events.sort_unstable_by(|a, b| a.at.total_cmp(&b.at));
        // On channels with portamento or a voice limit what it becomes waits for its frame ([`Waiting`]), to
        // be started in order with all else as the stretch is played. A key pressed between
        // blocks starts what starts with it at once.
        let start = self.elapsed + at as u64;
        let now = if self.horizon > 0 { start } else { start + 1 };
        for e in &events {
            let frame = start + (e.at / tps) as u64;
            // What a voice draws at random it draws from the note it comes from, and where in that it is.
            let (gate, seed) = (e.len / tps, seed.wrapping_add(e.at as u32));
            match channels.get(e.channel).filter(|ch| defer || waits(ch)) {
                Some(ch) if frame >= now => {
                    let next = Waiting { frame, order: self.made, channel: ch.id, event: *e, tps, played, seed, lane: self.note_lane };
                    self.made += 1;
                    wait_for(&mut self.waiting, &mut self.cut, MAX_WAITING, next);
                }
                _ => self.start(channels, e, frame.saturating_sub(self.elapsed) as usize, gate, played, seed),
            }
        }
        self.events = events;
    }

    /// Expands a written note on each instrument. At a slice the first surviving note of an
    /// arpeggiated chord leads it, and each instrument plays up to its own original note-off.
    fn play_written(&mut self, channels: &[Channel], notes: &[loopcraft_project::Note], written: &Later, tps: f64) {
        let channel = written.channel as usize;
        let Some(n) = notes.get(written.index as usize).filter(|_| channels.get(channel).is_some()) else { return };
        let tone = |m: &loopcraft_project::Note| Tone { cutoff: m.cutoff, resonance: m.resonance, release: m.release, porta: m.porta, ..Tone::of(m.key) };
        // The seed of a random arpeggio is where the note is written.
        let note = Played {
            key: n.key,
            vel: n.vel,
            pan: n.pan,
            fine: n.fine.clamp(-100.0, 100.0) / 100.0,
            cutoff: n.cutoff,
            resonance: n.resonance,
            release: n.release,
            len: f64::from(n.len.max(1)),
            seed: n.start.wrapping_mul(131).wrapping_add(written.id),
            porta: n.porta,
        };
        let clip = written.clip.and_then(|(i, onset)| Some((self.project.clips.get(i)?, onset)));
        self.events.clear();
        let mut chord = std::mem::take(&mut self.chord);
        let onsets = self.onsets.clone();
        let together = onsets.with(written.pattern as usize, written.id, notes, n);
        channel::written(channels, channel, (together, n), written.into, &mut chord, tone, |index, instrument, chord, remaining, room| {
            let duration = remaining + written.into;
            // What the note's other instruments filled the events with leaves none for this one,
            // but it still plays the note: a piece after a cut carries it on rather than start it.
            // An arpeggio whose steps land off the keyboard plays the chord too, silently: a cut
            // carries that silence on rather than start the keys it still holds.
            let mut emit = || {
                let before = self.events.len();
                channel::own_within(instrument, index, &note, chord, remaining, &mut self.events, room);
                self.events.len() > before || before >= room || instrument.settings.arp() != 0
            };
            let Some((clip, onset)) = clip else {
                emit();
                return;
            };
            let key = Carried {
                pattern: written.pattern,
                channel: written.id,
                instrument: instrument.id,
                start: n.start,
                // An arpeggio's chord, which any of its keys leads, is carried as one.
                key: (instrument.settings.arp() == 0).then_some(n.key),
                origin: i64::from(clip.start) - i64::from(clip.offset),
            };
            // Each scheduled note can continue into one matching piece. Keep its note-off bound
            // through further cuts, including several boundaries in the same block. A note from
            // its own track comes first; another track's only when that track has moved here.
            let find =
                |moved| self.carried.iter().position(|(old, span, off)| *old == key && *off > f64::from(clip.offset) && span.meets(clip, &self.project, moved));
            // A cut can fall between the written start and the delayed onset: it has already
            // been scheduled, even though none of its gate has gone by.
            let off = if (written.into > 0.0 || n.start < clip.offset)
                && let Some(i) = find(false).or_else(|| find(true))
            {
                self.carried.swap_remove(i).2
            } else if !written.carry_only && emit() {
                onset + duration
            } else {
                return;
            };
            if self.carried.len() < MAX_LATER {
                self.carried.push((key, Placement { track: clip.track, start: clip.start, end: clip.end() }, off));
            }
        });
        self.chord = chord;
        self.play_events(channels, note.seed, written.at, tps, None, written.defer);
    }

    /// Whether something sounds, or starts within the next `frames` ([`Waiting`]): a render's
    /// tail goes on through a silent gap before an echo that comes in it.
    pub(crate) fn sounds_within(&self, frames: usize) -> bool {
        !self.voices.is_empty()
            || self.waiting.peek().is_some_and(|w| w.frame < self.elapsed.saturating_add(frames as u64))
            || self.pending.iter().any(|p| !p.started && p.on < frames as f64 && p.on + p.gate > 0.0)
    }

    /// Starts what waits ([`Waiting`]) before frame `upto` of the renderer's clock, in the order
    /// of their frames, each on its channel wherever the rack has moved it (none if it is gone)
    /// and held for its ticks at the tempo playing now: for what the song played that starts in
    /// its tail, the tempo it last played at; for a key played with the song stopped, the tempo
    /// it was played at.
    fn play_later(&mut self, channels: &[Channel], upto: u64) {
        while let Some(w) = self.waiting.peek().filter(|w| w.frame < upto).copied() {
            self.waiting.pop();
            if let Some(index) = channels.iter().position(|ch| ch.id == w.channel) {
                let e = Event { channel: index, ..w.event };
                // (Only a key a player holds has `played`: the song's notes have none.)
                let song = w.played.is_none();
                let tps = if (self.playing || song) && self.tps > 0.0 { self.tps } else { w.tps };
                // What an Envelope Controller hears of it ends where the lane it came from is cut.
                let lane = std::mem::replace(&mut self.note_lane, w.lane);
                self.start(channels, &e, w.frame.saturating_sub(self.elapsed) as usize, e.len / tps, w.played, w.seed);
                self.note_lane = lane;
            }
        }
    }

    /// Starts the voice of `e` at block frame `at`, held for `gate` frames, and ends what it cuts
    /// off: on a mono channel the note before it (which, still held and with portamento set,
    /// glides to the new key instead), the notes of the channels its cut group cuts, and the
    /// oldest held note of a channel at its polyphony limit. A portamento note (`e.porta`) that
    /// starts a voice of its own starts, at its first frame, at the pitch its channel played
    /// before it ([`Struck`]) and glides to its own over the channel's porta time.
    /// Keeps `new` for the Envelope Controllers, as many of a kind (built-in instruments' notes,
    /// hosted ones') as there is room for voices or queued notes of that kind, and the notes of one
    /// kind never push out the other's. Hosted notes are kept as their queue keeps them: when it
    /// is full, the one started longest ago makes way. A built-in note's gate goes with its voice
    /// ([`Renderer::spawn`] steals the oldest, and its gate with it), and is kept after its voice
    /// lets go of it (a glide moved on, it rang out, it never found one) until the controllers have
    /// heard the block it ends in: there is room for one a voice and as many again
    /// ([`MAX_BUILT_IN_GATES`]). Only past that does one of those make way: one the controllers
    /// heard start in a block before, the one that ends first; else the one that ends first.
    /// A project without an Envelope Controller keeps none ([`Renderer::enveloping`]).
    fn keep_gate(&mut self, new: Gate) {
        if !self.enveloping {
            return;
        }
        let kept = self.gates.iter().filter(|g| g.hosted == new.hosted).count();
        if new.hosted {
            if kept < MAX_VOICES {
                self.gates.push(new);
            } else if let Some(oldest) = self.gates.iter_mut().filter(|g| g.hosted).min_by_key(|g| g.seq) {
                *oldest = new;
            }
            return;
        }
        let unvoiced = |g: &&mut Gate| !g.hosted && !g.voiced;
        // (A note started in this block, `on` from 0, has its start still to be heard.)
        let least = |a: &&mut Gate, b: &&mut Gate| (a.on >= 0.0).cmp(&(b.on >= 0.0)).then(a.end().total_cmp(&b.end()));
        match self.gates.iter_mut().filter(unvoiced).min_by(least) {
            Some(gone) if kept >= MAX_BUILT_IN_GATES => *gone = new,
            _ => self.gates.push(new),
        }
    }

    fn start(&mut self, channels: &[Channel], e: &Event, at: usize, gate: f64, played: Option<LiveKey>, seed: u32) {
        let Some(ch) = channels.get(e.channel) else { return };
        self.gate_seq = self.gate_seq.wrapping_add(1);
        // The song's notes go to the MIDI output too; one a player holds is theirs, not the song's.
        if played.is_none() {
            self.midi_out.note_in(self.gate_seq, self.note_lane, e.channel, ch.id, e.key, e.vel, at, gate);
        } else {
            self.midi_out.not_sent();
        }
        let hosted = ch.plugin.kind == PluginKind::HostedInstrument;
        let new = Gate {
            id: ch.id,
            played,
            lane: self.note_lane,
            hosted,
            seq: self.gate_seq,
            voiced: false,
            on: at as f64,
            off: at as f64 + gate.max(0.0),
            cut: f64::INFINITY,
        };
        // A hosted instrument plays its notes itself: they wait for its block. What the Envelope
        // Controllers hear of it is kept as that queue keeps it: a note it has no room for is
        // dropped, and heard by none.
        if hosted {
            if self.pending.len() < MAX_VOICES {
                let mut note_id = self.gate_seq as i32 & i32::MAX;
                // After the sequence wraps into the plugin's ID range, a long-held note may still own it.
                while self.gate_seq > i32::MAX as u64 && self.pending.iter().any(|p| p.note_id == note_id) {
                    note_id = note_id.wrapping_add(1) & i32::MAX;
                }
                self.pending.push(Pending {
                    note_id,
                    channel: ch.id,
                    key: e.key,
                    played,
                    lane: self.note_lane,
                    vel: e.vel,
                    on: at as f64,
                    gate: gate.max(0.0),
                    started: false,
                    ended: false,
                });
                self.keep_gate(new);
            }
            return;
        }
        self.keep_gate(new);
        let s = &ch.settings;
        let frames = f64::from(s.porta()) / 1000.0 * f64::from(self.sample_rate);
        let held = |v: &&mut Voice| v.channel == e.channel && v.held_at(at);
        if s.mono()
            && s.porta() > 0.0
            && let Some(v) = self.voices.iter_mut().rfind(held)
        {
            // The voice is held for the new note; its gate is handed over at its frame
            // ([`Renderer::take_or_restart`]), so a cut before then ends the note it plays.
            v.legato(at, gate, played);
            // On the MIDI output the note it played ends where the new one starts.
            self.midi_out.cut_channel(ch.id, at as f64);
            // Its glide and filter wait for its frame, after those due by then: of two at one frame the later wins.
            let glide = Some((f32::from(e.key) + e.fine, frames));
            // Should the voice end before then, the note starts one of its own there, cut off
            // where a note of another channel already cuts this one off ([`cut_taken`] for those after).
            let cut = v.cut_at();
            // A choke the voice already waits for ends the note it goes on to as well.
            if cut.is_finite() && played.is_none() {
                self.midi_out.cut(ch.id, e.key, cut);
            }
            let cut = if cut.is_finite() { self.elapsed + cut as u64 } else { u64::MAX };
            let again = Again { event: *e, channel: ch.id, gate, played, seed, cue: self.gate_seq, cut };
            let at = self.elapsed + at as u64;
            let handoff = Handoff { voice: v.id, channel: ch.id, slide: 0, slide_lane: 0, at, shift: Some((e.cutoff, e.resonance)), glide, note: Some(again) };
            queue_handoff(&mut self.handoffs, MAX_HANDOFFS, handoff);
            return;
        }
        let cut = self.make_room(channels, e, at);
        self.voice_note(channels, e, at, (gate, played, seed, self.gate_seq), cut);
    }

    /// What a note `e` that starts a voice of its own at block frame `at` cuts off: the notes of
    /// its cut group and, past the channel's polyphony, its oldest held ones. Answers the block
    /// frame a note waiting to start cuts it off at, if one does.
    fn make_room(&mut self, channels: &[Channel], e: &Event, at: usize) -> Option<usize> {
        let ch = channels.get(e.channel)?;
        let held = |v: &&mut Voice| v.channel == e.channel && v.held_at(at);
        // A waiting note that cuts this one off does so when its time comes. What is cut off is
        // let go for the Envelope Controllers there too.
        let mut cut = None;
        let frame = self.elapsed + at as u64;
        for v in &mut self.voices {
            // (One that started before, in this block or one before it, not with it.)
            if (v.delay < at || v.started_before()) && channel::cuts(channels, e.channel, v.channel) {
                v.choke(at);
                if v.played.is_none() {
                    end_midi(&mut self.midi_out, channels, v, at as f64);
                }
                cut_gate(&mut self.gates, v);
                cut_taken(&mut self.handoffs, v.id, frame);
            } else if v.delay > at && channel::cuts(channels, v.channel, e.channel) {
                cut = Some(cut.map_or(v.delay, |c: usize| c.min(v.delay)));
            }
        }
        let max = usize::from(ch.settings.max_voices());
        let over = (self.voices.iter_mut().filter(held).count() + 1).saturating_sub(max);
        for v in self.voices.iter_mut().filter(held).take(if max > 0 { over } else { 0 }) {
            v.choke(at);
            if v.played.is_none() {
                end_midi(&mut self.midi_out, channels, v, at as f64);
            }
            cut_gate(&mut self.gates, v);
            cut_taken(&mut self.handoffs, v.id, frame);
        }
        cut
    }

    /// Starts a voice for `e` at block frame `at`, held for `gate` frames, with the step it
    /// plays, its seed and the [`Gate::seq`] of its gate (`cue`), cut off at block frame `cut`
    /// if a note waits to do so. Answers whether it started.
    fn voice_note(
        &mut self,
        channels: &[Channel],
        e: &Event,
        at: usize,
        (gate, played, seed, cue): (f64, Option<LiveKey>, u32, u64),
        cut: Option<usize>,
    ) -> bool {
        let Some(ch) = channels.get(e.channel) else { return false };
        let s = &ch.settings;
        let frames = f64::from(s.porta()) / 1000.0 * f64::from(self.sample_rate);
        // A waiting note that cuts it off ends its MIDI note there too.
        if let Some(cut) = cut.filter(|_| played.is_none()) {
            self.midi_out.cut(ch.id, e.key, cut as f64);
        }
        if let Some(v) = self.spawn(channels, e.channel, e.key, e.vel, e.pan, at, gate, 0.0, None) {
            if e.fine != 0.0 {
                v.tune(e.fine);
            }
            // At its first frame it notes its pitch for the portamento notes after it; a
            // portamento note there finds the note before it, to glide in from ([`Struck`]).
            v.onset = true;
            v.porta_in = (e.porta && s.porta() > 0.0).then_some(frames);
            if (e.cutoff, e.resonance) != (0.0, 0.0) {
                v.shift_filter(ch, e.cutoff, e.resonance);
            }
            if e.release != 0.0 {
                v.stretch_release(e.release);
            }
            v.played = played;
            v.cue = cue;
            v.seed(seed);
            if let Some(cut) = cut {
                v.choke(cut);
            }
        }
        // The new note may be cut off already, by a note waiting for its time.
        let Some(v) = self.voices.last().filter(|v| v.cue == cue) else { return false };
        voice_gate(&mut self.gates, v);
        true
    }

    /// The whole play that `clip`, a reversed one lying from song tick `start`, plays on with from
    /// tick `from`. `tps` is the tempo there.
    fn whole_play(&self, project: &Project, clip: &Clip, (start, from): (f64, f64), tps: f64) -> WholePlay {
        let whole = clip.untrimmed();
        let (clip_start, start) = (start, start - whole.lead);
        // (A performance, past the song's end, has the one tempo.)
        if self.performing() {
            let first = clip_start.min(start);
            return WholePlay { start, first, tps, played: (from - first) / tps, len: (whole.len + start - first) / tps };
        }
        let tps = self.ticks_per_sample(tempo_after(project, start.max(0.0)) * self.speed());
        // The frame a tick is played at. What lies before the song is timed as its start is.
        let rate = f64::from(self.sample_rate) / f64::from(self.speed());
        let frame = |tick: f64| (self.tempos.secs(project, tick) * rate + tick.min(0.0) / tps + FRAME_ROUNDING).floor();
        let first = clip_start.min(start);
        let played_first = frame(first);
        WholePlay { start, first, tps, played: frame(from) - played_first, len: whole.len / tps + frame(start) - played_first }
    }

    /// How many ticks of the song, on from the first of `whole` and up to tick `to`, go by in `frames`.
    fn ticks_in(&self, project: &Project, whole: &WholePlay, to: f64, frames: f64) -> f64 {
        if frames == 0.0 || self.performing() || self.tempos.0.is_empty() {
            return (frames * whole.tps).min(to - whole.first);
        }
        let (early, first) = ((frames * whole.tps).min((-whole.first).max(0.0)), whole.first.max(0.0));
        let secs = (frames - early / whole.tps) * f64::from(self.speed()) / f64::from(self.sample_rate);
        early + tick_after(project, (first, to), secs) - first
    }

    /// Plays what `clip` holds in `[t0, t1)`, the clip lying from song tick `start` to `end`: the
    /// stretch of its pattern there goes into `spans`, its audio starts a voice. `delay` gives the
    /// block frame of a song tick.
    fn place(
        &mut self,
        project: &Project,
        channels: &[Channel],
        (clip, arrangement): (&Clip, Option<usize>),
        (start, end): (f64, f64),
        (t0, t1): (f64, f64),
        delay: impl Fn(f64) -> usize,
        tps: f64,
        spans: &mut Vec<realtime::Span>,
    ) {
        let offset = f64::from(clip.offset);
        match clip.source {
            ClipSource::Pattern { index } => {
                let (a, b) = (t0.max(start), t1.min(end));
                if a < b {
                    let shift = start - offset;
                    spans.push((index, a - shift, b - shift, shift, self.lane, arrangement, offset..end - shift));
                }
            }
            ClipSource::Automation { .. } => {}
            ClipSource::Audio { channel } => {
                let starts_now = start >= t0 && start < t1;
                let resumes = (self.seeked || self.refresh_audio) && start < t0 && end > t0;
                if (starts_now || resumes)
                    && let Some(ch) = project.channels.iter().position(|c| c.id == channel)
                    && project.channel_audible(ch)
                {
                    let from = if starts_now { start } else { t0 };
                    let (left, props) = ((end - from) / tps, clip.audio);
                    // Under a tempo curve the clip has a copy of its own, made along the curve (which
                    // a performance, past the song's end, does not play).
                    let source = project.channels.get(ch).and_then(|c| self.bank.get(&c.plugin.sample)).filter(|_| !self.performing());
                    let own = source.and_then(|source| self.stretched.clip(channel, source, clip, from - start)).map(|(copy, secs)| (copy.clone(), secs));
                    // A clip with a stretch of its own plays its own copy, from as far in as the clip is.
                    let resampled = props.resampled();
                    let stretched = project.channels.get(ch).filter(|_| props.stretched() && !resampled);
                    let copy = stretched.and_then(|c| self.stretched.own(&c.plugin, &self.bank, &props, sane_tempo(project.tempo))).cloned();
                    // A resampled stretched clip changes speed and pitch together; one that is only repitched runs through its sample faster.
                    let repitched = !props.stretched() && props.pitch() != 1.0;
                    // At half speed it plays an octave down, as slowly as the playhead goes: as far
                    // into its audio as the project's tempo puts it.
                    let (speed, slowed) = (self.speed(), self.half_speed);
                    let tune = if resampled {
                        (props.speed().log2() * 12.0) as f32 + 12.0 * speed.log2()
                    } else if repitched {
                        props.transpose + props.fine / 100.0 + 12.0 * speed.log2()
                    } else if slowed {
                        12.0 * speed.log2()
                    } else {
                        0.0
                    };
                    let whole = props.reversed.then(|| self.whole_play(project, clip, (start, from), tps));
                    let mut into = whole.as_ref().map_or((from - start + offset) / tps, |whole| offset / whole.tps) / f64::from(self.sample_rate);
                    if resampled || repitched || slowed {
                        into *= f64::from(key_ratio(tune));
                    }
                    // A reversed clip keeps the settings its whole play starts with.
                    let mut then = self.then.take();
                    let set = match (&mut then, &whole) {
                        (Some(then), Some(whole)) if !self.performing() => {
                            let wheel = self.written.get(ch).copied().unwrap_or(false);
                            realtime::channel_then(then, project, (channels, &self.driven, wheel), ch, whole.start);
                            &then.channels
                        }
                        _ => channels,
                    };
                    let root = set.get(ch).map_or(60.0, |c| c.plugin.get(loopcraft_project::sampler::ROOT)) as u8;
                    let slice = props.marker_slice.unwrap_or_default();
                    // The frames of the sampler's envelope delay, as the voice counts them.
                    let amp_delay = set
                        .get(ch)
                        .filter(|c| c.plugin.kind == PluginKind::Sampler)
                        .map_or(0.0, |c| (c.plugin.get(loopcraft_project::sampler::ENV_DELAY) * self.sample_rate) as usize as f64);
                    let continued = slice.before > 0;
                    let envelope_frames = (starts_now && continued).then(|| {
                        let original = start - f64::from(slice.before);
                        let elapsed = self.tempos.secs(project, start) - self.tempos.secs(project, original);
                        elapsed * f64::from(self.sample_rate) / f64::from(speed) - original.min(0.0) / tps - amp_delay
                    });
                    // An interior cut is the sample boundary nearest its tick: the part before stops on
                    // the frame the part after starts, and only a continuation skips the delay.
                    let boundary = |tick: f64| delay(tick + 0.5 * tps);
                    let onset = if continued && starts_now { boundary(from) } else { delay(from) };
                    let played_delay = if continued { 0.0 } else { amp_delay };
                    let gate = if slice.after > 0 {
                        boundary(end).saturating_sub(onset) as f64 - played_delay
                    } else if continued {
                        left + amp_delay
                    } else {
                        left
                    };
                    // The delay that a reversed clip's whole play has waited out by the clip's start, and by
                    // now: its fades and its end come as many ticks late, whatever the tempo since.
                    let waited = |to: f64| whole.as_ref().map_or(0.0, |whole| self.ticks_in(project, whole, to, played_delay) / tps);
                    let waited_before = waited(start);
                    let waited = if from > start { waited(from) } else { waited_before };
                    self.spare.clip = true;
                    self.spare.continued = continued;
                    let mut voice = self.spawn(set, ch, root, 1.0, 0.0, onset, gate, into, copy.as_ref());
                    if let (Some(v), Some((copy, secs))) = (voice.as_deref_mut(), own) {
                        v.play_copy(copy, secs);
                    }
                    if let Some(v) = voice.as_deref_mut().filter(|_| resampled || repitched || slowed) {
                        v.tune(tune);
                    }
                    if let Some(v) = voice.as_deref_mut().filter(|_| starts_now && props.frozen != 0) {
                        v.open();
                    }
                    // A continuation's envelope stands where the uncut clip's had got to by the cut.
                    if let (Some(v), Some(frames)) = (voice.as_deref_mut(), envelope_frames) {
                        v.resume_sample(frames);
                    }
                    // A plain clip leaves its voice as any note's.
                    if let Some(v) = voice.filter(|_| props != Default::default()) {
                        // A fade the cut left a part runs on through it, in the time its voice was heard
                        // (a voice that waited out the envelope delay began it that much later); one set on
                        // the part since starts at its edge. Each is (its frames, those cut away, the lag).
                        let fade = |own: Tick, cut: loopcraft_project::SliceFade| {
                            if cut.inherited(own) {
                                let lag = if cut.delayed { amp_delay } else { 0.0 } - played_delay;
                                (f64::from(cut.len) / tps, f64::from(cut.trimmed) / tps, lag)
                            } else {
                                (f64::from(own) / tps, 0.0, 0.0)
                            }
                        };
                        let ((fade_in, mut cut_in, lag_in), (fade_out, cut_out, lag_out)) =
                            (fade(props.fade_in, slice.fade_in), fade(props.fade_out, slice.fade_out));
                        // A trimmed clip's own fade in starts at its edge, though its delay went by before that.
                        if !slice.fade_in.inherited(props.fade_in) {
                            cut_in = waited_before;
                        }
                        v.cut_at_gate = slice.after > 0;
                        let fades = (fade_in, fade_out, f64::from(props.fade_out_past) / tps);
                        let gain = db_to_gain(props.gain.clamp(CLIP_GAIN_DB.0, CLIP_GAIN_DB.1));
                        let (span, trimmed) = (((from - start) / tps, left), (cut_in - lag_in, cut_out + lag_out));
                        v.shape(gain, fades, (props.curve_in, props.curve_out), span, trimmed);
                        if let Some(whole) = whole {
                            v.reverse(onset, (whole.played, waited), whole.len);
                        }
                    }
                    self.then = then;
                }
            }
        }
    }

    /// Plays what the lanes play in `[t0, t1)` ([`perform`]): each launched clip goes round from
    /// its own start, its passes laid end to end from the line it was launched at (a clip that
    /// plays once has the one).
    fn launched(
        &mut self,
        project: &Project,
        channels: &[Channel],
        (t0, t1): (f64, f64),
        delay: impl Fn(f64) -> usize + Copy,
        tps: f64,
        spans: &mut Vec<realtime::Span>,
    ) {
        for track in 0..self.perform.lanes.len() {
            let Some(play) = self.perform.lanes.get(track).and_then(|lane| lane.playing) else { continue };
            let Some(clip) = project.clips.get(play.clip).filter(|_| project.track_audible(track)) else { continue };
            let len = f64::from(clip.len.max(1));
            let mut pass = if play.mode.loops() { ((t0 - play.origin) / len).floor().max(0.0) } else { 0.0 };
            self.lane = track + 1;
            loop {
                let start = play.origin + pass * len;
                if start >= t1 || (pass > 0.0 && !play.mode.loops()) {
                    break;
                }
                self.place(project, channels, (clip, None), (start, start + len), (t0, t1), delay, tps, spans);
                pass += 1.0;
            }
            self.lane = 0;
        }
    }

    /// Starts every note due in `[t0, t1)`, including delayed starts past the last stretch of
    /// a clip or lap. `frame0` is the block frame of song tick
    /// `from`, which is `t0` or before it.
    fn trigger(&mut self, channels: &[Channel], (t0, t1): (f64, f64), (from, frame0): (f64, usize), tps: f64) {
        let project = self.project.clone();
        let channel_index = |id: u32| project.channels.iter().position(|c| c.id == id);
        let delay = |tick: f64| frame0 + ((tick - from) / tps).max(0.0) as usize;
        // The scratch is taken for the stretch, so that the notes can be started while it is read.
        let (mut spans, mut slides) = (std::mem::take(&mut self.mix.spans), std::mem::take(&mut self.mix.slides));
        spans.clear();
        slides.clear();
        if self.seeked {
            self.carried.clear();
        }
        self.carried.retain(|(note, span, off)| f64::from(span.end) >= t0 && note.origin as f64 + off > t0);
        // Swing delays every second sixteenth by up to a third of a step.
        let swing = f64::from(project.swing.clamp(0.0, 1.0)) * f64::from(loopcraft_project::STEP) / 3.0;
        let fastest = f64::from(sane_tempo(f32::MAX)) * f64::from(PPQ) / 60_000.0;
        match self.mode {
            PlayMode::Pattern(i) => spans.push((i, t0, t1, 0.0, 0, None, 0.0..f64::INFINITY)),
            PlayMode::Song if self.performing() => self.launched(&project, channels, (t0, t1), delay, tps, &mut spans),
            PlayMode::Song => {
                // On landing, a recently ended placement may still have a delayed
                // start ahead. Look back at most the rack's longest delay plus swing.
                let back = if self.seeked { channels.iter().map(|ch| f64::from(ch.settings.offset())).fold(0.0, f64::max) * fastest + swing } else { 0.0 };
                for (i, clip) in project.clips.iter().enumerate().filter(|(_, c)| !c.muted && project.track_audible(c.track)) {
                    let end = f64::from(clip.end());
                    if end <= t0
                        && t0 - end < back
                        && let ClipSource::Pattern { index } = clip.source
                    {
                        let shift = f64::from(clip.start) - f64::from(clip.offset);
                        spans.push((index, t0 - shift, end - shift, shift, 0, Some(i), f64::from(clip.offset)..end - shift));
                    } else {
                        self.place(&project, channels, (clip, Some(i)), (f64::from(clip.start), end), (t0, t1), delay, tps, &mut spans);
                    }
                }
                // On landing, several pieces can share the same block start. Process
                // them in placement order so an earlier piece can pass on its hit.
                if spans.iter().any(|s| s.6.start > 0.0 && (self.seeked || s.1 == s.6.start)) {
                    spans.sort_unstable_by(|a, b| (a.3 + a.6.start).total_cmp(&(b.3 + b.6.start)).then(a.5.cmp(&b.5)));
                }
            }
        }
        let ms = tps * f64::from(self.sample_rate) / 1000.0;
        let window = self.loop_region();
        let tempos = self.tempos.clone();
        let changing = self.mode == PlayMode::Song && !tempos.0.is_empty();
        let (seeked, speed) = (self.seeked, f64::from(self.speed()));
        let mut found = 0u32;
        let elapsed_ms = |start: f64, end: f64| (tempos.secs(&project, end) - tempos.secs(&project, start)) * 1000.0 / speed;
        for &(pattern, a, b, shift, lane, clip, ref placement) in &spans {
            self.note_lane = lane;
            let Some(pat) = project.patterns.get(pattern) else { continue };
            let entering = placement.start > 0.0 && a == placement.start;
            let resume = entering && project.play_cut_notes;
            for (&id, notes) in &pat.notes {
                let Some((ch, live)) = channel_index(id).and_then(|ch| Some((ch, channels.get(ch)?))) else { continue };
                let delay_ms = f64::from(live.settings.offset());
                let timed = changing && delay_ms > 0.0;
                let near = channel::near(live, a, b, swing, if timed && (seeked || entering) { fastest } else { ms });
                let mut longest = f64::from(live.settings.gate());
                if resume && !live.settings.layer.is_empty() {
                    channel::layers(channels, ch, |_, layer| longest = longest.max(f64::from(layer.settings.gate())));
                }
                let starts = notes.iter().enumerate().filter_map(|(index, n)| {
                    if n.muted || (!resume && !near.contains(&n.start)) {
                        return None;
                    }
                    // Schedule once at the placement tick. Only a seek or the start of a
                    // trimmed piece can pick up a note from before this stretch.
                    let base = channel::start(live, n.start, swing, if timed { 0.0 } else { ms });
                    let tick = channel::placement_tick(live, n.start, base);
                    if tick >= b || (tick < a && !seeked && !entering) || (n.slide && tick < placement.start) {
                        return None;
                    }
                    let latest = if timed { base + delay_ms * fastest } else { base };
                    let gate = f64::from(n.len.max(1)) * longest;
                    if latest < a && (!resume || latest + gate <= a) {
                        return None;
                    }
                    // All pieces share the block's clock. Only the part of the wait
                    // before this block needs the tempo map.
                    let song = base + shift;
                    let onset = if !timed {
                        base
                    } else if (0.0..from).contains(&song) {
                        from - shift + (delay_ms - elapsed_ms(song, from)) * ms
                    } else {
                        base + delay_ms * ms
                    };
                    let into = (a - onset).max(0.0);
                    if into > 0.0 && (!resume || n.slide || into >= gate) {
                        return None;
                    }
                    // A range or pad must own the written start or the audible one.
                    // An intervening arrangement slice can also pass on an earlier hit.
                    let past = |end| if timed && song >= 0.0 { elapsed_ms(song, end) <= delay_ms } else { onset + shift >= end };
                    let carry_only = tick < placement.start && past(placement.end + shift);
                    if (carry_only && clip.is_none()) || window.is_some_and(|(lo, hi)| tick + shift < lo && past(hi)) {
                        return None;
                    }
                    Some((index, n, onset, latest, into, carry_only))
                });
                let mut starts = starts.peekable();
                if starts.peek().is_none() || !project.channel_audible(ch) {
                    continue;
                }
                let later = self.mix.defers.get(ch).is_some_and(|d| *d != NEVER);
                for (index, n, onset, latest, into, carry_only) in starts {
                    // The key struck live sounds it already.
                    let struck = |s: &(usize, u32, Tick, u8, bool)| *s == (pattern, id, n.start, n.key, false) && n.len <= STEP;
                    if let Some(at) = self.live_strikes.iter().position(struck) {
                        self.live_strikes.swap_remove(at);
                        continue;
                    }
                    let at = delay(onset + into + shift);
                    if n.slide {
                        let (len, fine) = (f64::from(n.len.max(1)), n.fine.clamp(-100.0, 100.0) / 100.0);
                        slides.push((ch, at, f32::from(n.key) + fine, len / tps, lane));
                        continue;
                    }
                    let written = Later {
                        at,
                        order: found,
                        pattern: pattern as u32,
                        id,
                        index: index as u32,
                        channel: ch as u32,
                        lane,
                        defer: (lane != 0 || timed) && onset >= b,
                        carry_only,
                        into,
                        clip: clip.map(|i| (i, latest)),
                    };
                    if later {
                        found = found.wrapping_add(1);
                        put_off(&mut self.later, MAX_LATER, written);
                    } else {
                        self.play_written(channels, notes, &written, tps);
                    }
                }
            }
        }
        // The notes what waits ([`Waiting`]) may glide into, in the order they fall in the stretch:
        // each finds what was waiting for the frames before it started and has room as it would
        // have had in any size of block.
        let mut later = std::mem::take(&mut self.later);
        later.sort_unstable_by_key(Later::due);
        for l in &later {
            let Some(notes) = project.patterns.get(l.pattern as usize).and_then(|p| p.notes.get(&l.id)) else { continue };
            // A delayed note can lie beyond this stretch. Leave what waits there in order
            // with the notes the next stretch will bring.
            self.play_later(channels, self.elapsed + l.at.min(delay(t1)) as u64);
            self.note_lane = l.lane;
            self.play_written(channels, notes, l, tps);
        }
        later.clear();
        self.later = later;
        self.note_lane = 0;
        // What waits, the notes just started with it, in the order they fall in the stretch.
        self.play_later(channels, self.elapsed + delay(t1) as u64);
        // Once every note of this stretch has its voice, so a slide also bends the ones it starts with.
        for &(ch, at, key, frames, slide_lane) in &slides {
            // Its glide waits for its frame, as a legato note's does ([`Handoff`]).
            let glide = Some((key, frames));
            self.slide_seq = self.slide_seq.wrapping_add(1).max(1);
            let slide = self.slide_seq;
            let mut bends = false;
            for v in self.voices.iter_mut().filter(|v| v.channel == ch && v.held_at(at)) {
                let handoff = Handoff { voice: v.id, channel: v.channel_id, slide, slide_lane, at: self.elapsed + at as u64, shift: None, glide, note: None };
                queue_handoff(&mut self.handoffs, MAX_HANDOFFS, handoff);
                bends = true;
            }
            // With none held now, it waits all the same: a legato note there may start a voice
            // of its own for it to bend ([`Renderer::taken_at`]).
            if !bends && let Some(channel) = channels.get(ch).map(|c| c.id) {
                let handoff = Handoff { voice: u64::MAX, channel, slide, slide_lane, at: self.elapsed + at as u64, shift: None, glide, note: None };
                queue_handoff(&mut self.handoffs, MAX_HANDOFFS, handoff);
            }
        }
        (self.mix.spans, self.mix.slides) = (spans, slides);
        self.seeked = false;
        self.refresh_audio = false;
    }

    /// The time signature in force at `pos`: the song's there in song mode ([`Project::bars`]), the
    /// base one, counted from 0, inside a pattern.
    fn metre(&self, pos: f64) -> Section {
        metre(&self.bars, self.mode, pos)
    }

    /// Schedules the metronome's clicks on the beats in `[t0, t1)` (higher on the bar); `frame` is
    /// the block frame of `t0`. The beats are those of `count`, a bar counted from 0, for the
    /// lead-in, else those of the signature in force where each falls.
    fn click(&mut self, t0: f64, t1: f64, frame: usize, tps: f64, count: Option<Section>) {
        let (bars, mode) = (&self.bars, self.mode);
        let metre = |at: f64| count.unwrap_or_else(|| metre(bars, mode, at));
        let first = metre(t0);
        let (from, beat) = (f64::from(first.tick), f64::from(first.beat));
        let mut at = from + ((t0 - from) / beat).ceil() * beat;
        while at < t1 {
            let metre = metre(at);
            let high = (at - f64::from(metre.tick)) % f64::from(metre.len) == 0.0;
            // As late as the mix is, so a click still falls on its beat (a track delays its own).
            let late = if self.click_track().is_some() { 0 } else { self.latency() };
            self.clicks.push((late + frame + ((at - t0) / tps) as usize, 0.0, if high { 1760.0 } else { 880.0 }));
            at += f64::from(metre.beat);
        }
    }

    /// Plays the lead-in into a block of `frames` and answers with the frame the song moves from
    /// (`frames` while the lead-in lasts). The playhead stays where it is.
    fn lead_frames(&mut self, frames: usize, tps: f64) -> usize {
        let Some(left) = self.lead else { return 0 };
        if left.is_infinite() {
            return frames;
        }
        // Count on a timeline ending at tick zero. Reuse the block end as the next
        // block's start so a beat at their boundary belongs to exactly one block.
        let count = Section { tick: 0, ..self.metre(self.pos) };
        let n = ((left / tps).ceil() as usize).min(frames);
        let remaining = (left - n as f64 * tps).max(0.0);
        self.click(-left, -remaining, 0, tps, Some(count));
        self.lead = (remaining > 0.0).then_some(remaining);
        n
    }

    /// Plays the block of `frames` on at `tps` ticks a frame, and answers with the frame the song
    /// stands from (`frames` when it plays to the end of the block).
    fn advance(&mut self, channels: &[Channel], frames: usize, tps: f64) -> usize {
        // A song that ended with the block before stops here, before the tempo past its end (its
        // last tempo clip has run out there) takes over: what rings on in its tail, and what
        // starts there ([`Waiting`]), keeps the tempo it ended at.
        if !self.looping
            && self.lead.is_none()
            && let (_, Some(end)) = self.wrap()
            && self.pos >= end
        {
            self.playing = false;
            self.midi_out.halt(0.0);
            return 0;
        }
        // A tempo change keeps held notes and audio clips their length in ticks.
        if self.tps > 0.0 && self.tps != tps {
            let by = self.tps / tps;
            for v in self.voices.iter_mut().filter(|v| v.gate.is_finite()) {
                v.stretch(by);
            }
            // And the notes an Envelope Controller hears with them: what is left of each, from
            // where it starts or the block does, is as many ticks as before.
            // (Where a waiting note cuts one keeps its frame, as the waiting note does: [`Gate::cut`].)
            let stretch = |on: f64, off: f64| {
                let from = on.max(0.0);
                from + (off - from).max(0.0) * by
            };
            for g in self.gates.iter_mut().filter(|g| g.off.is_finite()) {
                g.off = stretch(g.on, g.off);
            }
            // A hosted instrument's queued notes the same, so that each ends where its gate does.
            for p in self.pending.iter_mut().filter(|p| p.gate.is_finite()) {
                p.gate = stretch(p.on, p.on + p.gate) - p.on;
            }
            self.midi_out.stretch(by);
        }
        self.tps = tps;
        let mut frame = self.lead_frames(frames, tps);
        // Counting in, the song stands where it is.
        self.parts(0, frame, 0.0);
        while self.playing && frame < frames {
            let (start, end) = self.wrap();
            if let Some(end) = end
                && self.pos >= end
            {
                if self.looping {
                    self.move_playhead(end, start, true);
                    self.seeked = true;
                } else {
                    self.playing = false;
                    break;
                }
            }
            // Where the playhead has landed (a wrap here, a jump or a seek before), its clock is read
            // off the tempo map; played on from there, it runs on by the frames played.
            self.anchor();
            // A marker that acts, or a jump that waits, cuts the stretch short where it lies.
            let stop = self.next_stop(end);
            let stretch_end = stop.map_or(end, |(at, _)| Some(end.map_or(at, |end| end.min(at))));
            let left = stretch_end.map_or(usize::MAX, |e| (((e - self.pos) / tps).ceil() as usize).max(1));
            let n = (frames - frame).min(left);
            let t1 = self.pos + n as f64 * tps;
            // Repeated blocks can put an exactly sample-aligned jump a few ulps inside the
            // last frame. Keep notes at that jump in the block starting there.
            let rounding = tick_rounding(t1);
            let t1 = self.tempo_edge((t1 - rounding).max(self.pos), t1 + rounding).unwrap_or(t1);
            // A recording marker or a deferred jump plays through the frame that crosses it.
            let plays_through = match stop {
                Some((at, Some(i))) if at < t1 => match self.project.markers[i].kind {
                    MarkerKind::Record => true,
                    MarkerKind::Jump => self.project.jumps.next(&self.bars, at) > at,
                    _ => false,
                },
                _ => false,
            };
            // So the sync may start on the sixteenth such a marker lies on; never on a loop's end.
            let sync_end = if plays_through { end } else { stretch_end };
            self.midi_out.moved(frame, n, self.pos, tps, sync_end.unwrap_or(f64::INFINITY));
            // The stretch's last frame can run past its end: what lies there belongs to after the wrap.
            let until = stretch_end.map_or(t1, |e| t1.min(e));
            if self.metronome {
                let click_end = if plays_through { end.map_or(t1, |e| t1.min(e)) } else { until };
                self.click(self.pos, click_end, frame, tps, None);
            }
            // While performing, the stretch is cut where a lane switches, for the switch to fall there.
            let mut at = self.pos;
            loop {
                let line = if self.performing() { self.switch(at, frame + ((at - self.pos) / tps) as usize) } else { None };
                let to = line.map_or(until, |line| line.min(until));
                self.trigger(channels, (at, to), (self.pos, frame), tps);
                if to >= until {
                    break;
                }
                at = to;
            }
            if self.mode == PlayMode::Song
                && let Some(cues) = self.cues.as_mut()
            {
                // The stretch plays [pos, until); a marker that acts at its end is reached there too.
                let acts = stop.map(|(at, _)| at).filter(|at| t1 >= *at);
                let (from, base) = (self.pos, self.clock + frame as f64);
                let reached = self.project.markers.iter().map(|m| f64::from(m.tick)).filter(|t| *t >= from && (*t < until || Some(*t) == acts));
                cues.extend(reached.map(|t| base + (t - from) / tps));
            }
            self.parts(frame, frame + n, tps);
            self.pos = t1;
            self.secs += n as f64 / f64::from(self.sample_rate);
            self.clock_frames = self.clock_frames.saturating_add(n as i64);
            self.clock_at = t1;
            frame += n;
            if let Some((at, marker)) = stop.filter(|(at, _)| t1 >= *at) {
                // A pause or stop lets every note go: for the Envelope Controllers, where the
                // marker is. What started before it in this block stays heard.
                let gates = std::mem::take(&mut self.gates);
                // What it stops or moves goes to the MIDI output at its frame.
                self.midi_out.now = frame as f64;
                self.act(at, marker);
                self.midi_out.now = 0.0;
                let cut = frame as f64;
                self.gates = gates;
                if !self.playing {
                    self.gates.retain_mut(|g| {
                        g.off = g.off.min(cut);
                        g.on < cut
                    });
                }
            }
        }
        if !self.playing {
            self.midi_out.halt(frame as f64);
        }
        // A song that has run to its end (it stopped in the block, or stops as the next starts)
        // keeps the tempo it ended at for what rings on after it.
        if !self.looping
            && self.lead.is_none()
            && let (_, Some(end)) = self.wrap()
            && self.pos >= end
        {
            self.ended_tempo = Some(self.block_tempo);
        }
        frame
    }

    /// Reads the song's clock off the tempo map where the playhead is, unless it is where the clock
    /// last got to by playing ([`Renderer::secs`]).
    fn anchor(&mut self) {
        if self.clock_at != self.pos || self.clock_mode != self.mode || self.clock_half != self.half_speed {
            self.secs = match self.mode {
                PlayMode::Song => self.tempos.secs(&self.project, self.pos),
                PlayMode::Pattern(_) => self.pos / f64::from(PPQ) * 60.0 / f64::from(sane_tempo(self.project.tempo)),
            } / f64::from(self.speed());
            // Rounded to a frame once, here: from here on whole frames are added to it.
            // (A float cast to an integer saturates, and is 0 for what is not a number.)
            self.clock_frames = (self.secs * f64::from(self.sample_rate)).round() as i64;
            (self.clock_at, self.clock_mode, self.clock_half) = (self.pos, self.mode, self.half_speed);
        }
    }

    /// Notes where the song is at the start of each part of the block a hosted plugin is handed
    /// ([`hosted::MAX_BLOCK`] frames) that falls in frames `from..to`: the stretch the playhead plays
    /// on from where it is now, moving `tps` ticks a frame (0 standing still). A part that plays on
    /// past `from`, where the song stands from (it ended there), is cut short at `from`: from there
    /// a plugin is told the song stands where it stopped, at the tempo it ended at.
    fn parts(&mut self, from: usize, to: usize, tps: f64) {
        if tps <= 0.0 && from < to && self.transports.last().is_some_and(|(at, t)| t.playing && *at < from) {
            self.part(from, from, tps);
        }
        loop {
            // The next part starts [`hosted::MAX_BLOCK`] frames into the block after the one the
            // last part started in.
            let at = self.transports.last().map_or(0, |(at, _)| (at / hosted::MAX_BLOCK).saturating_add(1).saturating_mul(hosted::MAX_BLOCK));
            if at >= to {
                break;
            }
            self.part(at, from, tps);
        }
    }

    /// Notes where the song is at frame `at` of the block, for [`Renderer::parts`] of `from..` at `tps`.
    fn part(&mut self, at: usize, from: usize, tps: f64) {
        let ahead = if tps > 0.0 { at.saturating_sub(from) } else { 0 };
        let pos = self.pos + ahead as f64 * tps;
        let secs = self.secs + ahead as f64 / f64::from(self.sample_rate);
        // In the frames of the rate the plugins run at: copies still loaded at an earlier one
        // (the output changed rate, and their new copies are on the way) count in theirs.
        let loaded = self.hosts.rate();
        let samples = if loaded == self.sample_rate || !(loaded.is_finite() && loaded > 0.0) {
            self.clock_frames.saturating_add(ahead as i64)
        } else {
            (secs * f64::from(loaded)).round() as i64
        };
        let mut transport = host_transport(pos, &self.metre(pos), self.block_tempo, tps > 0.0, (secs, samples));
        let quarters = |tick: f64| tick / f64::from(PPQ);
        transport.cycle = self.loop_region().map(|(start, end)| hosted::Cycle {
            start: quarters(start),
            end: quarters(end),
            // On the playhead's clock, which half speed slows ([`Renderer::anchor`]).
            start_seconds: self.tempos.secs(&self.project, start) / f64::from(self.speed()),
            end_seconds: self.tempos.secs(&self.project, end) / f64::from(self.speed()),
        });
        self.transports.push((at, transport));
    }

    /// Renders the next block into interleaved stereo `out` (`out.len() / 2` frames). A warm
    /// renderer allocates nothing here (see [`realtime`]); what it does allocate it counts.
    pub fn render(&mut self, out: &mut [f32]) {
        // Where the playhead wraps or jumps inside `out`, one block ends and another starts: the
        // one after reads its tempo where the playhead lands, plays at it, and hands a hosted
        // plugin a block of its own that starts there.
        self.midi_out.begin(out.len() / 2);
        let mut rest = out;
        let mut done = 0;
        loop {
            // A playhead that stands where the loop wraps goes round before its block reads the tempo.
            if self.playing
                && self.looping
                && self.lead.is_none()
                && let (start, Some(end)) = self.wrap()
                && self.pos >= end
            {
                self.move_playhead(end, start, true);
                self.seeked = true;
            }
            let frames = rest.len() / 2;
            let n = self.turn(frames);
            let (now, later) = rest.split_at_mut(if n < frames { 2 * n } else { rest.len() });
            // What the MIDI output is sent is placed from the start of the call ([`midiout`]).
            (self.midi_out.base, self.midi_out.rendering) = (done, true);
            self.render_block(now);
            self.midi_out.ended(now.len() / 2);
            done += now.len() / 2;
            (self.midi_out.base, self.midi_out.rendering) = (0, false);
            if later.is_empty() {
                return;
            }
            rest = later;
        }
    }

    /// The frames from the playhead to where it next wraps or jumps (or a marker that acts, a jump
    /// that waits for its line), or to the end of the count-in, at the tempo it plays at; `frames`
    /// when that is not inside them, or the song stands.
    fn turn(&self, frames: usize) -> usize {
        if !self.playing {
            return frames;
        }
        let tps = self.ticks_per_sample(self.block_tempo());
        // The count-in ends on the same frame counted by lead_frames.
        if let Some(left) = self.lead {
            return frames.min(((left / tps).ceil() as usize).max(1));
        }
        let (_, end) = self.wrap();
        let stop = self.next_stop(end).map(|(at, _)| at);
        let wraps = end.filter(|_| self.looping);
        let limit = wraps.into_iter().chain(stop).reduce(f64::min).map_or(frames, |at| frames.min((((at - self.pos) / tps).ceil() as usize).max(1)));
        // Leave a fractional tempo crossing in a single frame. Its advance accounts for
        // time on both sides, including further transitions within that sample.
        let horizon = self.pos + limit as f64 * tps;
        let Some(edge) = self.tempo_edge(self.pos, end.map_or(horizon, |end| end.min(horizon))) else { return limit };
        let distance = (edge - self.pos) / tps;
        // An edge aligned with a sample may be a few ulps nearer after adding whole blocks.
        let whole = if (self.pos + distance.round() * tps - edge).abs() <= tick_rounding(edge) { distance.round() } else { distance.floor() };
        limit.min((whole as usize).max(1))
    }

    fn tempo_edge(&self, pos: f64, horizon: f64) -> Option<f64> {
        if self.mode != PlayMode::Song || self.tempos.0.is_empty() {
            return None;
        }
        tempo_runs(&self.project, pos, horizon).find_map(|run| run.render_edge(pos).filter(|&edge| edge > pos && edge < horizon))
    }

    fn frame_ticks(&self, tps: f64) -> f64 {
        let (mut at, mut left, mut rate) = (self.pos, 1.0, tps);
        while let Some(edge) = self.tempo_edge(at, at + left * rate) {
            left -= (edge - at) / rate;
            at = edge;
            rate = self.ticks_per_sample(tempo_after(&self.project, at) * self.speed());
        }
        (at - self.pos) + left * rate
    }

    /// Writes into `live` what drives `project` where the playhead is now ([`Live::automate`]).
    /// A wheel being written into its pitch curve is heard over the stored pitch instead, as a
    /// pitch of the channel and not by bending its notes: a sample's note takes it as it starts and
    /// keeps it, as it will when the curve plays the take back. Whether `live` is to be played.
    fn automate(&self, live: Option<&mut Live>, project: &Project) -> bool {
        let Some(live) = live else { return false };
        live.playing = self.playing;
        let mut automated = live.automate(project, (self.mode == PlayMode::Song).then_some(self.pos), &self.fx);
        let written = self.written.iter().enumerate().filter(|(_, written)| **written);
        for (ch, stored) in written.filter_map(|(ch, _)| Some((ch, project.channels.get(ch)?.pitch))) {
            // No further than the curve it is written into can hold, which playback plays.
            let range = loopcraft_project::PITCH_RANGE;
            live.set_pitch(ch, self.written_pitch(ch, stored).clamp(-range, range));
            automated = true;
        }
        automated
    }

    /// [`Renderer::render`], of a block in which the playhead neither wraps nor jumps (but for
    /// what [`Renderer::turn`] did not see coming).
    fn render_block(&mut self, out: &mut [f32]) {
        let held = self.held();
        // Automation is read where the block starts, so the notes the block starts play its values.
        // Its copy of the project is taken for the block, so that the rest can change while it is read.
        let (project, mut live) = (self.project.clone(), self.live.take());
        let automated = self.automate(live.as_mut(), &project);
        // What it sends installed plugins is theirs for this block: each takes its share as it
        // processes it ([`hosted::Sent`]).
        if let Some(live) = live.as_mut() {
            std::mem::swap(&mut self.sent, &mut live.sent);
            std::mem::swap(&mut self.driven, &mut live.driven);
            self.then = live.then.take();
        }
        let unstaged = self.block(out, &project, live.as_ref().filter(|_| automated).map_or(&project, |live| &live.project));
        if let Some(live) = live.as_mut() {
            std::mem::swap(&mut self.sent, &mut live.sent);
            std::mem::swap(&mut self.driven, &mut live.driven);
            live.then = self.then.take();
        }
        self.live = live;
        self.unwrite_without_curves();
        let allocations = unstaged + std::mem::take(&mut self.spare.made) + u32::from(self.held() != held);
        self.load.allocations = self.load.allocations.saturating_add(allocations);
    }

    /// Runs each Envelope Controller of `mixer` over the block of `frames` as the notes started so
    /// far lay it out: a note of its channel (or any, set to the pattern) starts it, and it holds
    /// while one is held. Its level drives its link from the next block on ([`realtime::Live::automate`]).
    /// A project without one keeps no notes for them, and spends nothing here ([`Renderer::enveloping`]).
    fn envelopes(&mut self, channels: &[Channel], mixer: &[Insert], frames: usize) {
        let now = self.clock;
        self.clock += frames as f64;
        if !self.enveloping {
            return;
        }
        self.gates.sort_unstable_by(|a, b| a.on.total_cmp(&b.on));
        let (gates, fx, sr) = (&self.gates, &mut self.fx, self.sample_rate);
        for (insert, effects) in mixer.iter().map(|insert| &insert.effects).enumerate() {
            // One switched off still follows its notes, unheard ([`realtime::Live::automate`]): switched
            // on again, it drives from where they have taken it, not from where it was switched off.
            let controllers = effects.iter().enumerate().filter(|(_, slot)| slot.plugin.kind == PluginKind::EnvelopeController);
            for (n, slot) in controllers {
                let Some(envelope) = fx.get_mut(insert).and_then(|chain| chain.envelope(n)) else { continue };
                let p = &slot.plugin;
                // Set to a channel, the one numbered from 1 in the rack as it is now, heard by its
                // id; 0 (its channel was deleted), or a number past the rack, is none.
                let row = |number: f32| (number.round() as usize).checked_sub(1).and_then(|row| channels.get(row)).map(|ch| ch.id);
                let channel = (p.get(ev::TRIGGER) >= 0.5).then(|| row(p.get(ev::CHANNEL)));
                // Its notes are those that start from where it began to listen to them, on the
                // renderer's clock: one already held then is not, and one that was waiting (an
                // arpeggio's step, an echo) is, whenever it was queued.
                let since = envelope.listen(channel, now);
                let ours = |g: &Gate| channel.is_none_or(|ch| ch == Some(g.id)) && now + g.on >= since;
                // The notes that started before the block started it then.
                let mut next = gates.partition_point(|g| g.on < 0.0);
                let starts = |i: usize| {
                    let mut hit = false;
                    while let Some(g) = gates.get(next).filter(|g| g.on < (i + 1) as f64) {
                        hit |= ours(g);
                        next += 1;
                    }
                    hit
                };
                // What is held changes only where a note starts or ends: it is looked for there.
                let (mut on, mut until) = (false, 0);
                let held = |i: usize| {
                    if i >= until {
                        (on, until) = held_at(gates, ours, i);
                    }
                    on
                };
                envelope.follow(p, sr, frames, starts, held);
            }
        }
        let block = frames as f64;
        self.gates.retain_mut(|g| {
            (g.on, g.off, g.cut) = (g.on - block, g.off - block, g.cut - block);
            g.end() > 0.0
        });
    }

    /// Plays the block of each hosted instrument into its mixer track: the notes that start and end
    /// in it, at their frames, then what it rings on with. One whose copy is busy (its editor holds
    /// it) or not loaded sits the block out; the notes it missed reach it at the start of the next.
    /// Each part of the block is told where the song is at its start ([`Renderer::transports`]),
    /// at the block's `tempo` past them.
    fn play_hosted(&mut self, channels: &[Channel], frames: usize, inserts: usize, tempo: f32) {
        let still = hosted::Transport { tempo: f64::from(tempo), ..hosted::Transport::default() };
        let span = frames as f64;
        // A channel that left the rack ends its pending notes. Each hosted channel below
        // keeps its own, even when its plugin is busy, until it receives their note-offs.
        for p in &mut self.pending {
            p.ended = true;
        }
        for (index, ch) in channels.iter().enumerate().filter(|(_, ch)| ch.plugin.kind == PluginKind::HostedInstrument) {
            self.notes.clear();
            // Skip an unstarted note when no sample separates its start and end. This also
            // covers notes that expired while the instrument was busy.
            let lapsed = |p: &Pending| !p.started && (p.on + p.gate).max(0.0).floor() <= p.on.max(0.0).floor();
            for p in self.pending.iter().filter(|p| p.channel == ch.id && !lapsed(p)) {
                if !p.started && p.on < span {
                    self.notes.push(Note { at: p.on.max(0.0) as u32, key: p.key, vel: p.vel.clamp(0.0, 1.0), note_id: p.note_id, touch: Touch::Key });
                }
                if p.on + p.gate < span {
                    self.notes.push(Note { at: (p.on + p.gate).max(0.0) as u32, key: p.key, vel: 0.0, note_id: p.note_id, touch: Touch::Key });
                }
            }
            self.notes.extend(self.touches.iter().filter(|(channel, _)| *channel == index).map(|(_, touch)| *touch));
            // In the order they sound; at one frame a note ends before the next one starts, and a
            // touch comes before the notes it is to shape.
            let starts = |n: &Note| n.touch == Touch::Key && n.vel > 0.0;
            self.notes.sort_unstable_by(|a, b| a.at.cmp(&b.at).then(starts(a).cmp(&starts(b))));
            let shared = ch.plugin.hosted.as_deref().and_then(|h| self.hosts.get(h.uid));
            // One that did not load is handed notes it cannot play: an offline render notes it
            // ([`Renderer::account_unloaded`]) in every block it holds one, not only where one
            // starts, as a route to the output can open while a note is held. (Live, it keeps none.)
            if let Some(unloaded) = self.unloaded.as_mut()
                && shared.is_none()
                && self.pending.iter().any(|p| p.channel == ch.id && p.vel > 0.0 && p.on < span && p.on + p.gate > 0.0)
            {
                unloaded.starved.push(index);
            }
            let played = match shared.map(|shared| shared.try_lock()) {
                Some(Ok(mut plugin)) => {
                    // (Only for the plugin they were meant for: not to one the channel named before
                    // under the same uid, which plays on until the new one is loaded.)
                    let sent = ch.plugin.hosted.as_deref().filter(|h| self.hosts.plays(h)).map_or(&[][..], |h| self.sent.of(h.uid));
                    if !sent.is_empty() {
                        plugin.automate(sent);
                    }
                    let [l, r] = &mut self.hosted_out;
                    for side in [&mut *l, &mut *r] {
                        side.clear();
                        side.resize(frames, 0.0);
                    }
                    // In blocks no longer than a plugin is told to expect, each with its own notes
                    // and where the song is at its start.
                    for (start, end, transport) in hosted::parts(&self.transports, frames, &still) {
                        let (from, to) = (start as u32, end as u32);
                        let first = self.notes.partition_point(|n| n.at < from);
                        let count = self.notes.get(first..).map_or(0, |rest| rest.partition_point(|n| n.at < to));
                        for n in self.notes.iter_mut().skip(first).take(count) {
                            n.at -= from;
                        }
                        let (Some(bl), Some(br), Some(notes)) = (l.get_mut(start..end), r.get_mut(start..end), self.notes.get(first..first + count)) else {
                            break;
                        };
                        plugin.process(notes, transport, bl, br);
                    }
                    true
                }
                Some(Err(_)) => false,
                None => true,
            };
            for p in self.pending.iter_mut().filter(|p| p.channel == ch.id) {
                p.started |= played && p.on < span;
                p.ended = played && p.started && p.on + p.gate < span;
            }
            if played {
                let (pl, pr) = pan_gains(ch.pan);
                let gain = ch.volume.clamp(0.0, 2.0);
                if shared.is_some()
                    && let Some([l, r]) = self.mix.bufs.get_mut(if ch.insert < inserts { ch.insert } else { 0 })
                {
                    for (side, out, g) in [(l, &self.hosted_out[0], gain * pl), (r, &self.hosted_out[1], gain * pr)] {
                        for (x, y) in side.iter_mut().zip(out) {
                            *x += if y.is_finite() { y * g } else { 0.0 };
                        }
                    }
                }
            }
        }
        // Ended notes are let go (and those of a channel that is no longer a hosted instrument);
        // the rest move on to the next block.
        self.pending.retain_mut(|p| {
            p.on -= span;
            !p.ended
        });
        // shortcut: a touch for a copy the interface holds this block is dropped, not kept for the next.
        self.touches.clear();
    }

    /// Notes, in an offline render, each installed plugin that did not load where this block would
    /// have heard it: an instrument holding notes ([`Renderer::play_hosted`]), or an effect switched
    /// on as automation has it this block, on a mixer track whose sound reaches the output
    /// ([`reach`]). Each place is noted once, with the uid of the plugin it plays.
    fn account_unloaded(&mut self, project: &Project, channels: &[Channel], mixer: &[Insert]) {
        let Some(unloaded) = self.unloaded.as_mut() else { return };
        let (hosts, inserts) = (&*self.hosts, project.mixer.len().max(1));
        let failed = |plugin: &loopcraft_project::Plugin| plugin.hosted.as_deref().map(|h| h.uid).filter(|uid| hosts.failure(*uid).is_some());
        let starved = unloaded.starved.drain(..).filter_map(|ch| {
            let channel = channels.get(ch)?;
            Some((Place::Channel(ch), if channel.insert < inserts { channel.insert } else { 0 }, failed(&channel.plugin)?))
        });
        let effects = mixer.iter().enumerate().filter(|(_, track)| !track.bypass).flat_map(|(insert, track)| {
            let on = track.effects.iter().enumerate().filter(|(_, slot)| slot.enabled && slot.plugin.kind == PluginKind::HostedEffect);
            on.filter_map(move |(slot, s)| Some((Place::Effect { insert, slot }, insert, failed(&s.plugin)?)))
        });
        let places = &unloaded.places;
        let found: Vec<_> = starved.chain(effects).filter(|(place, ..)| !places.iter().any(|(p, _)| p == place)).collect();
        if found.is_empty() {
            return;
        }
        reach(project, mixer, self.output_insert, &mut unloaded.heard);
        for (place, insert, uid) in found {
            if unloaded.heard.get(insert) == Some(&true) && !unloaded.places.iter().any(|(p, _)| *p == place) {
                unloaded.places.push((place, uid));
            }
        }
    }

    /// Keeps in mind each legato note of `self.handoffs[heard..upto]` whose voice has played its
    /// frame, so is still there, as what its channel plays from that frame ([`Struck`]). A note
    /// whose voice ended before (its sample ran out) starts a voice of its own at its frame,
    /// played from there though the block has been played past it ([`Voice::late`]), and glides
    /// in from the pitch last heard if it is a portamento note. `clock` is the renderer's clock
    /// at the start of the block. Nothing is allocated, but a voice that starts.
    fn legato_heard(&mut self, channels: &[Channel], clock: u64, heard: usize, upto: usize) {
        for i in heard..upto {
            let Some(h) = self.handoffs.get(i).copied() else { break };
            let (Some(again), Some((to, _))) = (h.note, h.glide) else { continue };
            if let Some(v) = self.voices.iter().find(|v| v.id == h.voice) {
                let told = (v.id, v.reached(to - f32::from(v.key)));
                remember(&mut self.struck, again.channel, h.at, told, sounding(&self.voices));
                continue;
            }
            // Its voice ended playing the note's frame: what it starts plays from there.
            let at = h.at.saturating_sub(clock) as usize;
            if self.restart(channels, clock, i) {
                let last = self.voices.len().saturating_sub(1);
                // (One still in its amp delay waits for its first frame, as any voice does.)
                if self.voices.last().is_some_and(|v| v.delay <= at) {
                    self.onset(channels, last, h.at);
                }
                let Some(v) = self.voices.last_mut() else { continue };
                v.late = true;
                // The slides there that were to bend the ended voice bend this one, from its first frame.
                let (id, frames) = (v.id, self.handoffs.partition_point(|s| s.at < h.at)..self.handoffs.partition_point(|s| s.at <= h.at));
                let mut moved = false;
                for s in self.handoffs.get_mut(frames).unwrap_or_default() {
                    if s.voice == h.voice && s.slide != 0 {
                        s.voice = id;
                        moved = true;
                    }
                }
                // (Those of this block are found by voice.)
                if moved {
                    self.index_by_voice();
                }
            }
        }
    }

    /// Before block frame `at` (of the block from frame `clock` of the renderer's clock) is
    /// played: each legato note of `self.handoffs[..due]` at that frame whose voice is no longer
    /// held (its sample ran out, or a note of another channel cut it off) is played as
    /// [`Renderer::start`] plays a note there. It takes over the last voice of its channel that
    /// has started and is held there; with none, it starts a voice of its own. Then each slide
    /// there whose voice is no longer held bends the last voice of its channel held there that the
    /// same slide does not bend already, if there is one, as it would have been queued for it. Nothing
    /// is allocated, but a voice that starts.
    fn taken_at(&mut self, channels: &[Channel], clock: u64, at: usize, due: usize) {
        let frame = clock + at as u64;
        let handoffs = self.handoffs.get(..due).unwrap_or_default();
        let (from, to) = (handoffs.partition_point(|h| h.at < frame), handoffs.partition_point(|h| h.at <= frame));
        let mut moved = false;
        // In the order they were played, as notes there are started: one that starts a voice of
        // its own may cut off a voice one after it was to take over.
        for i in from..to {
            moved |= self.take_or_restart(channels, clock, at, i);
        }
        for i in from..to {
            let Some(h) = self.handoffs.get(i).copied() else { break };
            if h.slide == 0 || self.voices.iter().any(|v| v.id == h.voice && v.held_at(at)) {
                continue;
            }
            let slides = self.handoffs.get(from..to).unwrap_or_default();
            // (A voice this slide was queued for already; another slide there bends it all the same.)
            let bent = |id: u64| slides.iter().any(|s| s.slide == h.slide && s.voice == id);
            let held = |v: &&Voice| v.channel_id == h.channel && v.held_at(at) && !bent(v.id);
            let voice = self.voices.iter().rfind(held).map_or(u64::MAX, |v| v.id);
            if let Some(h) = self.handoffs.get_mut(i) {
                h.voice = voice;
            }
            moved = true;
        }
        // (Those of this block are found by voice.)
        if moved {
            self.index_by_voice();
        }
    }

    /// The legato note of `self.handoffs[i]`, at block frame `at`: its voice, still held there,
    /// plays its gate from there ([`hand_gate`]); else it takes over the last voice of its
    /// channel held there, or starts a voice of its own ([`Renderer::taken_at`]). Answers
    /// whether it did either of those.
    fn take_or_restart(&mut self, channels: &[Channel], clock: u64, at: usize, i: usize) -> bool {
        let Some(h) = self.handoffs.get(i).copied() else { return false };
        let Some(again) = h.note else { return false };
        if let Some(v) = self.voices.iter_mut().find(|v| v.id == h.voice && v.held_at(at)) {
            hand_gate(&mut self.gates, v, at, again.cue);
            return false;
        }
        // (A rack edit may have moved the channel since.)
        let Some(channel) = channels.iter().position(|ch| ch.id == again.channel) else { return false };
        if let Some(v) = self.voices.iter_mut().rfind(|v| v.channel == channel && v.held_at(at)) {
            take_over(&mut self.gates, v, at, (again.gate, again.played, again.cue));
            if again.cut != u64::MAX {
                v.choke(again.cut.saturating_sub(clock) as usize);
                voice_gate(&mut self.gates, v);
            }
            if let Some(h) = self.handoffs.get_mut(i) {
                h.voice = v.id;
            }
            true
        } else if self.restart(channels, clock, i) {
            // It is a note of its own, glided by nothing (not the voice that was to take it,
            // fading out if it is still there) and kept in mind at its first frame.
            if let Some(h) = self.handoffs.get_mut(i) {
                *h = Handoff { voice: u64::MAX, shift: None, glide: None, note: None, ..*h };
            }
            true
        } else {
            false
        }
    }

    /// Starts a voice of its own for the legato note of `self.handoffs[i]`, whose voice has
    /// ended, at its frame, as [`Renderer::start`] starts one: cutting off what its cut group and
    /// the polyphony limit say, and cut off where a note of another channel was to cut the ended
    /// voice off. It is started in the middle of a block, so it plays as one started late does
    /// ([`Voice::late`]). Answers whether it started. Nothing is allocated, but the voice.
    fn restart(&mut self, channels: &[Channel], clock: u64, i: usize) -> bool {
        let Some(h) = self.handoffs.get(i).copied() else { return false };
        let Some(again) = h.note else { return false };
        // (A rack edit may have moved the channel since.)
        let Some(channel) = channels.iter().position(|ch| ch.id == again.channel) else { return false };
        let e = Event { channel, ..again.event };
        let at = h.at.saturating_sub(clock) as usize;
        let waiting = self.make_room(channels, &e, at);
        let taken = (again.cut != u64::MAX).then(|| again.cut.saturating_sub(clock) as usize);
        let cut = match (waiting, taken) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (a, b) => a.or(b),
        };
        if !self.voice_note(channels, &e, at, (again.gate, again.played, again.seed, again.cue), cut) {
            return false;
        }
        // (Its block clock, its LFO's rate and phase, are set as it first plays.)
        if let Some(v) = self.voices.last_mut() {
            v.late = true;
        }
        true
    }

    /// Sorts [`Renderer::by_voice`], the places of the block's handoffs, by voice, then frame,
    /// then the queue's own order. Nothing is allocated.
    fn index_by_voice(&mut self) {
        let handoffs = &self.handoffs;
        let key = |i: usize| handoffs.get(i).map_or((u64::MAX, u64::MAX, i), |h| (h.voice, h.at, i));
        self.by_voice.sort_unstable_by_key(|&i| key(i));
    }

    /// The first frame of voice `i`, at `frame` of the renderer's clock: a portamento note glides
    /// in from the note its channel played before ([`Struck`]), and every note is kept in mind as
    /// what its channel plays from there.
    fn onset(&mut self, channels: &[Channel], i: usize, frame: u64) {
        let Some(v) = self.voices.get_mut(i) else { return };
        v.onset = false;
        let Some(ch) = channels.get(v.channel) else { return };
        let from = glided_from(&self.struck, ch.id, frame, sounding(&self.voices));
        let Some(v) = self.voices.get_mut(i) else { return };
        v.glide_in(from);
        let told = (v.id, v.pitch());
        remember(&mut self.struck, ch.id, frame, told, sounding(&self.voices));
    }

    /// What happens at block frame `at` (of the block of `frames` from frame `clock` of the
    /// renderer's clock) before the voices play it, the block being played up to there: the
    /// legato notes before it that took over a voice (of `self.handoffs[heard..due]`,
    /// [`Renderer::legato_heard`]), and the voices that start there, those started first first.
    /// Each is kept in mind as what its channel plays from there ([`Struck`]); a portamento
    /// note's voice first finds the note before it to glide in from. Answers the next block
    /// frame at which something does (`frames` for none; the frame of a legato note or a slide,
    /// and the frame after a legato note's, once its voice has played it). `heard` is how much of
    /// the queue is kept in mind and `next` where to look for the next handoff; both only go
    /// forward. Nothing is allocated.
    fn onsets_at(&mut self, channels: &[Channel], clock: u64, at: usize, (heard, next): (&mut usize, &mut usize), frames: usize, due: usize) -> usize {
        let frame = clock + at as u64;
        // (The queue is in the order of its frames. Nothing of the block has been played at its start.)
        let handoffs = self.handoffs.get(..due).unwrap_or_default();
        let upto = if at == 0 { *heard } else { handoffs.partition_point(|h| h.at < frame).max(*heard) };
        while handoffs.get(*next).is_some_and(|h| h.at < frame || (h.at == frame && h.note.is_none())) {
            *next += 1;
        }
        // A legato note or a slide is played before its frame is ([`Renderer::taken_at`]); a
        // legato note is heard once its voice has played it.
        let legato = handoffs.get(*next).map(|h| (if h.at > frame { h.at } else { h.at + 1 } - clock) as usize);
        self.legato_heard(channels, clock, *heard, upto);
        *heard = upto;
        if at < frames {
            self.taken_at(channels, clock, at, due);
        }
        // (At the end of the block, what starts with the next waits for it.)
        for i in 0..self.voices.len() {
            if self.voices.get(i).is_some_and(|v| v.onset && v.delay <= at && v.delay < frames) {
                self.onset(channels, i, frame);
            }
        }
        let voice = self.voices.iter().filter(|v| v.onset && v.delay > at).map(|v| v.delay).min();
        voice.into_iter().chain(legato).min().unwrap_or(frames).min(frames)
    }

    /// Renders the block of `project` as `live` has its channels, mixer and tempo (the project
    /// itself, or its copy with automation written in). Answers how many effect chains had to be
    /// made here, for want of having been staged.
    fn block(&mut self, out: &mut [f32], project: &Project, live: &Project) -> u32 {
        let frames = out.len() / 2;
        let inserts = project.mixer.len().max(1);
        // The scratch has its size from staging: these fit it only to a block longer than any before.
        self.mix.bufs.resize_with(inserts, Default::default);
        self.mix.keys.resize_with(inserts, Default::default);
        for b in self.mix.bufs.iter_mut().chain(&mut self.mix.keys) {
            for side in b.iter_mut() {
                side.clear();
                side.resize(frames, 0.0);
            }
        }
        self.peaks.resize(inserts, [0.0; 2]);

        let (channels, mixer, tempo) = (&live.channels[..], &live.mixer[..], sane_tempo(live.tempo) * self.speed());
        // Where the song is as the block starts, for the effects that go by it.
        let moving = self.playing && self.lead.is_none();
        let (at, metre) = (self.pos, self.metre(self.pos));
        let song = more::Song {
            pos: at - f64::from(metre.tick),
            tps: if moving { self.ticks_per_sample(tempo) } else { 0.0 },
            bar: f64::from(metre.len),
            stopped: !moving,
            slowed: self.half_speed,
        };
        // Where the song is at the start of each part of the block a hosted plugin is handed, noted
        // as the playhead passes it ([`Renderer::parts`]). A pause keeps the clock where playing left
        // it; only a move of the playhead ([`Renderer::seek`], a wrap, a jump) reads it off the map.
        self.transports.clear();
        self.block_tempo = tempo;
        self.anchor();
        // The notes the block starts, each stretch with what waits for it ([`Waiting`]); then what
        // waits for the rest of the block, the whole of it when the song stands still.
        self.horizon = frames;
        let mut stood = 0;
        if self.playing {
            // Which channels' notes may wait, worked out once for every stretch of the block.
            deferring(channels, &mut self.mix.defers);
            let rate = self.ticks_per_sample(tempo);
            let rate = if frames == 1 && self.lead.is_none() { self.frame_ticks(rate) } else { rate };
            stood = self.advance(channels, frames, rate);
        }
        // The rest stands where the playhead stopped (or stood all along): a song that ends inside
        // the block is told stopped from the frame it ends at, not from the next part on, and
        // through its tail at the tempo it ended at.
        if !self.playing
            && let Some(ended) = self.ended_tempo
        {
            self.block_tempo = ended;
        }
        self.anchor();
        self.parts(stood, frames, 0.0);
        self.play_later(channels, self.elapsed + frames as u64);
        // The master pitch is worked out once a block; a change of it is a line across the block.
        let (from, to) = (self.pitch, live.master_ratio());
        let glide = (to - from) / frames.max(1) as f32;
        self.pitch = to;
        // The legato notes' glides and filters and the slides that take over in this block.
        let clock = self.elapsed;
        let due = self.handoffs.partition_point(|h| h.at < clock + frames as u64);
        // The block is played in stretches, each up to the next frame a note starts or a legato
        // note takes over at, so what each channel plays is kept in mind in the order it sounds.
        // Each voice's in the order of their frames (the queue's own order where they share one).
        self.by_voice.clear();
        self.by_voice.extend(0..due);
        self.index_by_voice();
        // At the block's end what was played at its last frames is kept in mind, and what starts
        // late for it is played, in a last stretch of none of its own.
        let (mut lo, mut heard, mut next) = (0, 0, 0);
        loop {
            let hi = self.onsets_at(channels, clock, lo, (&mut heard, &mut next), frames, due).max(lo);
            let (bufs, spare, bends, gates, struck) = (&mut self.mix.bufs, &mut self.spare, &self.bends, &mut self.gates, &mut self.struck);
            let written = &self.written;
            let (handoffs, by_voice) = (self.handoffs.get(..due).unwrap_or_default(), self.by_voice.as_slice());
            let key = |i: usize| handoffs.get(i).map_or((u64::MAX, u64::MAX, i), |h| (h.voice, h.at, i));
            self.voices.retain_mut(|v| {
                // (`delay` is the block frame the voice starts at until the block has been played;
                // a voice started late plays from there.)
                let late = std::mem::take(&mut v.late);
                let (id, start) = (v.id, if late { v.delay } else { v.delay.max(lo) });
                // What takes the voice over in this stretch; in its first, all before it too.
                let from_frame = if v.delay >= lo || late { 0 } else { clock + lo as u64 };
                let first = by_voice.partition_point(|&i| key(i) < (id, from_frame, 0));
                let after = by_voice.partition_point(|&i| key(i) < (id, clock + hi as u64, 0));
                let mut mine = by_voice.get(first..after).unwrap_or_default().iter().filter_map(|&i| handoffs.get(i)).peekable();
                let mut sound = || {
                    let ch = channels.get(v.channel)?;
                    if lo == 0 || late {
                        v.follow(ch);
                        v.clock(at, song.tps, tempo);
                    }
                    let (pl, pr) = pan_gains(ch.pan + v.pan);
                    let gain = ch.volume.clamp(0.0, 2.0) * v.vel;
                    let [l, r] = bufs.get_mut(if ch.insert < inserts { ch.insert } else { 0 })?;
                    // The channel's pitch wheel glides across the block as the master pitch does.
                    // (A wheel being written is the channel's pitch instead: [`Renderer::automate`].)
                    let being_written = written.get(v.channel).copied().unwrap_or(false);
                    let [bent, bending] = bends.get(v.channel).copied().filter(|_| !being_written).unwrap_or([1.0; 2]);
                    let bend_glide = (bending - bent) / frames.max(1) as f32;
                    let stretch = l.iter_mut().zip(r.iter_mut()).enumerate().take(hi).skip(start);
                    for (i, (l, r)) in stretch {
                        while let Some(h) = mine.next_if(|h| h.at <= clock + i as u64) {
                            if let Some(shift) = h.shift {
                                v.hand_over(ch, shift);
                            }
                            if let Some((to, glide_frames)) = h.glide {
                                v.glide(v.delay, to - f32::from(v.key), glide_frames);
                            }
                        }
                        // (Standing still, `glide` is 0 and this is `from` to the bit.)
                        let (a, b) = v.next_at((from + glide * i as f32) * (bent + bend_glide * i as f32))?;
                        *l += a * gain * pl;
                        *r += b * gain * pr;
                    }
                    Some(())
                };
                let sounding = sound().is_some();
                if start < hi {
                    v.played_to(hi);
                }
                if !sounding {
                    let_go(struck, v);
                    v.reclaim(spare);
                    unvoice(gates, v);
                }
                sounding
            });
            if lo >= frames {
                break;
            }
            lo = hi;
        }
        // The Envelope Controllers follow the block's notes as they were played, cut off where a
        // note started in the middle of it cut them off. (What they make of them drives their links
        // from the next block on.)
        self.envelopes(channels, mixer, frames);
        for v in &mut self.voices {
            v.next_block(frames);
        }
        self.handoffs.drain(..due);
        self.elapsed += frames as u64;
        self.horizon = 0;
        for bend in &mut self.bends {
            bend[0] = bend[1];
        }
        self.play_hosted(channels, frames, inserts, tempo);
        self.account_unloaded(project, channels, mixer);
        // A metronome given a track is played into it as a note is.
        let click_track = self.click_track();
        if let Some(track) = click_track
            && let Some([l, r]) = self.mix.bufs.get_mut(track)
        {
            ring(&mut self.clicks, l, r, self.sample_rate, self.click_sound);
        }
        // What is played straight into a track waits for what reaches it late over the sends.
        for (hold, buf) in self.pdc.direct.iter_mut().zip(self.mix.bufs.iter_mut()) {
            hold.delay(buf);
        }
        // The monitored input joins its track here, not held back: it is late enough as it is.
        if let Some(buf) = self.monitor.track.and_then(|track| self.mix.bufs.get_mut(if track < inserts { track } else { 0 })) {
            self.monitor.mix(buf, self.sample_rate);
        }

        self.fx.resize_with(inserts, FxChain::default);
        let (impulses, hosts, sent, transports) = (&*self.impulses, &*self.hosts, &self.sent, &self.transports[..]);
        let mut unstaged = 0;
        let mut strip = |index: usize, buf: &mut [Vec<f32>; 2], key: &[Vec<f32>; 2], fx: &mut FxChain, peak: &mut [f32; 2]| {
            let Some(ins) = mixer.get(index) else { return };
            let [l, r] = buf;
            // A bypassed chain is passed over whole: its effects keep their memory for when it is back.
            if !ins.bypass {
                unstaged += u32::from(fx.process_at(&ins.effects, l, r, key, impulses, hosts, sent, transports, self.sample_rate, tempo, song));
            }
            // Before the pan, so pan still means the left and right of the screen.
            if ins.swap {
                std::mem::swap(l, r);
            }
            if ins.width != 1.0 {
                let w = ins.width.clamp(0.0, 2.0);
                for (a, b) in l.iter_mut().zip(r.iter_mut()) {
                    let (mid, side) = ((*a + *b) * 0.5, (*a - *b) * 0.5 * w);
                    (*a, *b) = (mid + side, mid - side);
                }
            }
            let (pl, pr) = pan_gains(ins.pan);
            let audible = if project.insert_audible(index) { ins.volume.clamp(0.0, 4.0) } else { 0.0 };
            let gain = if ins.invert { -audible } else { audible };
            *peak = [0.0; 2];
            for (s, g, p) in [(l, gain * pl, 0), (r, gain * pr, 1)] {
                for x in s.iter_mut() {
                    *x = if x.is_finite() { *x * g } else { 0.0 };
                    peak[p] = peak[p].max(x.abs());
                }
            }
        };
        // An insert renders after everything that sends to it (a topological order).
        // (Each with its place among the track's sends, which names its delay.)
        let sends = |i: usize| routes(mixer, i, inserts);
        let Scratch { bufs, keys, order, waiting, .. } = &mut self.mix;
        waiting.clear();
        waiting.resize(inserts, 0);
        for (_, s) in (1..inserts).flat_map(sends) {
            if let Some(n) = waiting.get_mut(s.to) {
                *n = n.saturating_add(1).min(ROUTED - 1);
            }
        }
        order.clear();
        for (i, n) in waiting.iter_mut().enumerate().skip(1).filter(|(_, n)| **n == 0) {
            *n = ROUTED;
            order.push(i);
        }
        let (mut at, mut stuck) = (0, 1);
        loop {
            let Some(&i) = order.get(at) else {
                // What is left sits in or behind a feedback loop (only a hand-edited file has one):
                // start with its lowest insert; the sends that would close the loop are dropped below.
                let Some(i) = (stuck..inserts).find(|&i| waiting.get(i).is_some_and(|n| *n != ROUTED)) else { break };
                stuck = i + 1;
                if let Some(n) = waiting.get_mut(i) {
                    *n = ROUTED;
                }
                order.push(i);
                continue;
            };
            at += 1;
            if let (Some(buf), Some(key), Some(fx), Some(peak)) = (bufs.get_mut(i), keys.get(i), self.fx.get_mut(i), self.peaks.get_mut(i)) {
                strip(i, buf, key, fx, peak);
            }
            for (place, s) in sends(i) {
                let Some(n) = waiting.get_mut(s.to).filter(|n| **n != ROUTED) else { continue };
                let hold = self.pdc.send(i, place);
                match (s.sidechain, bufs.get(i), keys.get_mut(s.to)) {
                    (true, Some(src), Some(key)) => add_scaled(key, src, s.level.min(1.0), hold),
                    _ => mix_into(bufs, i, s.to, s.level.min(1.0), hold),
                }
                *n = n.saturating_sub(1);
                if *n == 0 {
                    *n = ROUTED;
                    order.push(s.to);
                }
            }
            if mixer.get(i).is_some_and(|ins| ins.to_master) {
                mix_into(bufs, i, 0, 1.0, self.pdc.master.get_mut(i).and_then(Hold::on));
            }
        }
        let Some(master) = bufs.first_mut() else { return unstaged };
        // Nothing sends to the master's sidechain bus: its key is silence.
        if let (Some(key), Some(fx), Some(peak)) = (keys.first(), self.fx.get_mut(0), self.peaks.get_mut(0)) {
            strip(0, master, key, fx, peak);
        }
        // Grows only as the mixer does (as `peaks` does above).
        self.held.resize(self.peaks.len(), [0.0; 2]);
        for (held, peak) in self.held.iter_mut().zip(&self.peaks) {
            *held = [held[0].max(peak[0]), held[1].max(peak[1])];
        }
        // The last word on what reaches the output: inside full scale, and silence for what is no number.
        let safe = |sample: &f32| if sample.is_finite() { sample.clamp(-1.0, 1.0) } else { 0.0 };
        let mut write_output = |l: &[f32], r: &[f32]| {
            for ((o, l), r) in out.as_chunks_mut::<2>().0.iter_mut().zip(l.iter()).zip(r.iter()) {
                (o[0], o[1]) = (safe(l), safe(r));
            }
        };
        if let Some(insert) = self.output_insert {
            if let Some([l, r]) = bufs.get(insert) {
                write_output(l, r);
            } else {
                out.fill(0.0);
            }
            return unstaged;
        }
        let [l, r] = master;
        // Otherwise the metronome goes straight to the output: never part of the mix or its meters.
        if click_track.is_none() {
            ring(&mut self.clicks, l, r, self.sample_rate, self.click_sound);
        }
        // So does a browser preview.
        let step = 1.0 / f64::from(self.sample_rate);
        if let Some((audio, at)) = self.preview.as_mut().filter(|preview| unplayed(preview)) {
            let step = f64::from(audio.sample_rate) * step;
            for (l, r) in l.iter_mut().zip(r.iter_mut()) {
                if *at >= 0.0 {
                    let (a, b) = audio.frame_at(*at);
                    *l += a * 0.8;
                    *r += b * 0.8;
                }
                *at += step;
            }
        }
        self.scope.clear();
        self.scope.extend(l.iter().zip(r.iter()).step_by((frames / SCOPE).max(1)).take(SCOPE).map(|(a, b)| (a + b) * 0.5));
        write_output(l, r);
        unstaged
    }
}

/// What an offline render keeps of the installed plugins that did not load where it would have
/// heard them ([`Renderer::account_unloaded`]).
#[derive(Default)]
struct Unloaded {
    /// Each place, in the order it was first missed, with the uid of the plugin it plays.
    places: Vec<(Place, u64)>,
    /// Block scratch: the channels whose instrument did not load and holds notes this block.
    starved: Vec<usize>,
    /// Block scratch: which mixer tracks reach the output ([`reach`]).
    heard: Vec<bool>,
}

/// The sends of mixer track `i` that carry its sound on, by their places among its sends, as a
/// block mixes them ([`Renderer::block`]): to another track of the `inserts`, not the master, at a
/// level above nothing. A sidechain send among them reaches its track's key.
fn routes(mixer: &[Insert], i: usize, inserts: usize) -> impl Iterator<Item = (usize, &loopcraft_project::Send)> {
    let listed = mixer.get(i).into_iter().flat_map(|ins| ins.sends.iter().enumerate());
    listed.filter(move |(_, s)| s.to != i && s.to > 0 && s.to < inserts && s.level > 0.0)
}

/// Which mixer tracks reach what a block puts out (track `output`, or the master), into `heard`:
/// the output when it is heard, and each track heard by its mute and solo that goes to the master
/// or [`routes`] to a track that reaches it. As [`Renderer::block`] mixes them, with the levels
/// automation gives `mixer` this block.
fn reach(project: &Project, mixer: &[Insert], output: Option<usize>, heard: &mut Vec<bool>) {
    let inserts = project.mixer.len().max(1);
    let target = output.unwrap_or(0);
    heard.clear();
    heard.resize(inserts, false);
    if let Some(out) = heard.get_mut(target) {
        *out = project.insert_audible(target);
    }
    // Each pass finds the tracks one more send away: there are no more passes than tracks.
    for _ in 0..inserts {
        let mut more = false;
        for i in 1..inserts {
            if heard.get(i) != Some(&false) || !project.insert_audible(i) {
                continue;
            }
            let on = |to: usize| heard.get(to) == Some(&true);
            let to_master = mixer.get(i).is_some_and(|ins| ins.to_master) && on(0);
            if to_master || routes(mixer, i, inserts).any(|(_, s)| on(s.to)) {
                if let Some(h) = heard.get_mut(i) {
                    *h = true;
                }
                more = true;
            }
        }
        if !more {
            break;
        }
    }
}

/// The most frames an offline render makes (some 100 minutes at 44.1 kHz; 12 on the web, whose
/// memory is 32 bits): what bounds its memory and its time, whatever the length of the song comes
/// to. Callers refuse a longer range first.
pub const MAX_RENDER_FRAMES: usize = if cfg!(target_pointer_width = "64") { 1 << 28 } else { 1 << 25 };

/// Adds the sounding `clicks` (see [`Renderer::metronome`]) into a block, keeping those not yet over.
fn ring(clicks: &mut Vec<(usize, f32, f32)>, l: &mut [f32], r: &mut [f32], sample_rate: f32, sound: ClickSound) {
    let (frames, dt) = (l.len(), 1.0 / sample_rate);
    clicks.retain_mut(|(delay, t, hz)| {
        let start = (*delay).min(frames);
        *delay -= start;
        for (l, r) in l.iter_mut().zip(r.iter_mut()).skip(start) {
            let s = sound.sample(*t, *hz);
            *l += s;
            *r += s;
            *t += dt;
        }
        *t < 0.08
    });
}

/// Ends the gate of `v`'s note where another note cuts `v` off (a mono or polyphony limit, a cut
/// or choke group, a closed hat): the Envelope Controllers let go of a note as it stops sounding.
fn cut_gate(gates: &mut [Gate], v: &Voice) {
    if let Some(g) = gates.iter_mut().find(|g| !g.hosted && v.cue != 0 && g.seq == v.cue) {
        g.cut = g.cut.min(v.cut_at().max(g.on));
    }
}

/// `v` has ended: no voice plays its note's gate any more ([`Renderer::keep_gate`]).
fn unvoice(gates: &mut [Gate], v: &Voice) {
    if let Some(g) = gates.iter_mut().find(|g| !g.hosted && v.cue != 0 && g.seq == v.cue) {
        g.voiced = false;
    }
}

/// Gives the gate of `v`'s note to `v`: a voice plays it ([`Renderer::keep_gate`]), and it ends
/// where `v` is already cut off ([`cut_gate`]).
fn voice_gate(gates: &mut [Gate], v: &Voice) {
    if let Some(g) = gates.iter_mut().find(|g| !g.hosted && v.cue != 0 && g.seq == v.cue) {
        g.voiced = true;
        g.cut = g.cut.min(v.cut_at().max(g.on));
    }
}

/// Whether one of `gates` of a channel `ours` takes is held at block frame `at`, and the next
/// frame where that may change.
fn held_at(gates: &[Gate], ours: impl Fn(&Gate) -> bool, at: usize) -> (bool, usize) {
    let now = at as f64;
    let (mut held, mut next) = (false, f64::INFINITY);
    for g in gates.iter().filter(|g| ours(g)) {
        held |= g.on <= now && now < g.end();
        next = [g.on, g.end()].into_iter().filter(|edge| *edge > now).fold(next, f64::min);
    }
    // (Infinite, it is past every block.)
    (held, next.ceil() as usize)
}

/// The bit of marker place `i` in [`Renderer::jumped`]; none past the 128th.
fn bit(i: usize) -> u128 {
    u32::try_from(i).ok().and_then(|i| 1u128.checked_shl(i)).unwrap_or(0)
}

/// Renders a pattern or the whole song once, plus the effect tail (until silence, at most
/// `max_tail_secs`).
pub fn render_offline(project: Arc<Project>, bank: Arc<SampleBank>, sample_rate: u32, mode: PlayMode, max_tail_secs: f32) -> AudioBuffer {
    Offline::whole(project, bank, sample_rate, mode, max_tail_secs).run().0
}

/// Renders `span` of the song (start and end tick) or, with `None`, the pattern or whole song of
/// `mode` once, then the effect tail as [`render_offline`] does. Returns the audio and how many
/// of its frames are the span itself, so the tail can be cut off or folded back into the start.
pub fn render_span(
    project: Arc<Project>,
    bank: Arc<SampleBank>,
    sample_rate: u32,
    mode: PlayMode,
    span: Option<(Tick, Tick)>,
    max_tail_secs: f32,
) -> (AudioBuffer, usize) {
    Offline::span(project, bank, sample_rate, mode, span, max_tail_secs).run()
}

/// [`Renderer::metre`], of its parts.
fn metre(bars: &Bars, mode: PlayMode, pos: f64) -> Section {
    if mode == PlayMode::Song { *bars.at(pos as Tick) } else { bars.base }
}

/// Where the song is at tick `pos`, `secs` seconds and `samples` frames from its start, in the
/// section `metre` of the time signature, at `tempo`, as a hosted plugin is told it ([`hosted::Transport`]).
fn host_transport(pos: f64, metre: &Section, tempo: f32, playing: bool, (secs, samples): (f64, i64)) -> hosted::Transport {
    let pos = if pos.is_finite() { pos.max(0.0) } else { 0.0 };
    let (from, len) = (f64::from(metre.tick), f64::from(metre.len.max(1)));
    let bars = ((pos - from) / len).floor().max(0.0);
    let ppq = f64::from(PPQ);
    let quarters = pos / ppq;
    let tempo = f64::from(played_tempo(tempo));
    hosted::Transport {
        playing,
        tempo,
        beats: metre.beats,
        unit: metre.unit,
        quarters,
        bar_start: (from + bars * len) / ppq,
        bar: metre.bar.saturating_add(bars as u32),
        seconds: if secs.is_finite() { secs.max(0.0) } else { 0.0 },
        samples: samples.max(0),
        cycle: None,
    }
}

/// Length of `ticks` in seconds at the project tempo (the stored one: see [`song_secs`] for where
/// a tick of the song falls in time).
pub fn ticks_to_secs(project: &Project, ticks: Tick) -> f64 {
    f64::from(ticks) * 60.0 / (f64::from(project.tempo.max(1.0)) * f64::from(PPQ))
}

/// A tempo in a range that playback survives.
pub(crate) fn sane_tempo(tempo: f32) -> f32 {
    if tempo.is_finite() { tempo.clamp(10.0, 999.0) } else { 130.0 }
}

/// A tempo playback goes at, in a range it survives: as [`sane_tempo`], down to half its floor
/// for half speed ([`Renderer::half_speed`]).
pub(crate) fn played_tempo(tempo: f32) -> f32 {
    if tempo.is_finite() { tempo.clamp(5.0, 999.0) } else { 130.0 }
}

/// Whether auditioned audio has frames left to play. Played out, it is kept until the next
/// [`Renderer::preview`], so that the callback never frees it.
fn unplayed((audio, at): &(Arc<AudioBuffer>, f64)) -> bool {
    *at < audio.frames() as f64
}

/// A sample rate in the range the engine is made for.
pub(crate) fn sane_rate(rate: f32) -> f32 {
    if rate.is_finite() { rate.clamp(8000.0, 384_000.0) } else { 48_000.0 }
}

/// The tempo at song position `pos`: the stored one unless a tempo clip plays there.
pub fn tempo_at(project: &Project, pos: f64) -> f32 {
    // (Only tempo curves are read: the others, however many points they have, cost nothing here.)
    sane_tempo(tempo_clip_at(project, pos).map_or(project.tempo, |(_, value)| Target::tempo(value)))
}

/// The tempo governing playback immediately after song position `pos`.
pub fn tempo_after(project: &Project, pos: f64) -> f32 {
    tempo_run(project, pos, pos.next_up()).tempo_after(pos, project.tempo)
}

/// The curve level governing `target` immediately after song position `pos`, if an audible
/// automation clip covers it.
pub fn automation_after(project: &Project, target: &Target, pos: f64) -> Option<f32> {
    automation_run(project, target, pos, pos.next_up()).value_after(pos, project.tempo)
}

/// The placement controlling tempo and its level, in the same order as all automation.
pub fn tempo_clip_at(project: &Project, pos: f64) -> Option<(&Clip, f32)> {
    automation_clip_at(project, pos, &Target::Tempo)
}

/// The placement to write into when recording the parameter heard at this position.
pub fn automation_clip_at<'a>(project: &'a Project, pos: f64, target: &Target) -> Option<(&'a Clip, f32)> {
    automation_of(project, pos, |of| of == target).filter_map(|(clip, auto, local)| Some((clip, auto.value_at(local, project.tempo)?))).last()
}

/// The instrument of the channel with id `channel` as a reversed clip whose whole play starts at
/// song position `pos` plays it: what is stored, with the automation it starts with written over
/// it ([`automation_before`]), as the render reads it for that play.
pub fn plugin_at(project: &Project, channel: u32, pos: f64) -> Option<loopcraft_project::Plugin> {
    let mut plugin = project.channels.iter().find(|c| c.id == channel)?.plugin.clone();
    for (target, value) in automation_before(project, pos) {
        if let Target::ChannelParam { channel: id, param } = *target
            && id == channel
            && let Some(scale) = project.automation_scale(target)
        {
            plugin.set(param, scale.units(value));
        }
    }
    Some(plugin)
}

/// The automation playing from song position `pos` on: each target with the value its curve
/// gives the block starting there (past a jump, the level after it).
fn automation_at(project: &Project, pos: f64) -> impl Iterator<Item = (&Target, f32)> {
    automation_of(project, pos, |_| true).filter_map(move |(clip, auto, _)| Some((&auto.target, placed_after(clip, auto, pos, project.tempo)?)))
}

/// The automation that what started at song position `pos` plays: that of the placements there. The
/// block it started in most often began before it, so a step right there came too late, unless its
/// placement starts there too.
fn automation_before(project: &Project, pos: f64) -> impl Iterator<Item = (&Target, f32)> {
    let pos = pos.max(0.0);
    automation_of(project, pos, |_| true).filter_map(move |(clip, auto, _)| {
        let read = pos.next_down().max(f64::from(clip.start));
        Some((&auto.target, placed_after(clip, auto, read, project.tempo)?))
    })
}

/// The channel `id` as a clip that starts at song position `pos` plays it ([`automation_before`]).
pub fn channel_at(project: &Project, id: u32, pos: f64) -> Option<Channel> {
    let channel = project.channels.iter().find(|c| c.id == id)?.clone();
    let mut alone = Project { channels: vec![channel], ..Project::default() };
    automation_before(project, pos).for_each(|(target, value)| alone.apply_automation(target, value));
    alone.channels.pop()
}

/// The value `auto`, placed as `clip`, gives the interval right after song tick `pos`. A stretch
/// is measured from its first point in song ticks, as [`TempoRun::next_edge`] measures its
/// steps, so a block scheduled at a step plays the level after it from that very tick.
fn placed_after(clip: &Clip, auto: &AutomationClip, pos: f64, tempo: f32) -> Option<f32> {
    let origin = f64::from(clip.start) - f64::from(clip.offset);
    let after = auto.points.partition_point(|p| origin + f64::from(p.tick) <= pos);
    match (after.checked_sub(1).and_then(|i| auto.points.get(i)), auto.points.get(after)) {
        (Some(a), Some(b)) => Some(auto.output(a.level_after(b, pos - (origin + f64::from(a.tick))), pos - origin, tempo)),
        _ => auto.value_after(pos - origin, tempo),
    }
}

/// The placements of the targets `of` takes playing at `pos`, in the order they write, each
/// with its curve and the tick of the curve there (the others' curves are not read).
fn automation_of(project: &Project, pos: f64, of: impl Fn(&Target) -> bool + Copy) -> impl Iterator<Item = (&Clip, &AutomationClip, f64)> {
    // The last write to a target wins. Play the extra step for a final jump first, so
    // a clip taking over there wins in either list order. Muting or moving that clip
    // reveals the jump again. Two linear passes need no scratch on the audio thread.
    [true, false].into_iter().flat_map(move |tails| {
        project.clips.iter().filter_map(move |clip| {
            let ClipSource::Automation { index } = clip.source else { return None };
            let start = f64::from(clip.start);
            if clip.muted || pos < start || pos >= f64::from(clip.end()) {
                return None;
            }
            let auto = project.automation.get(index).filter(|auto| of(&auto.target))?;
            let local = pos - start + f64::from(clip.offset);
            let tail = pos >= f64::from(clip.end().saturating_sub(STEP)) && clip.automation_tail_start(project).is_some_and(|at| pos >= f64::from(at));
            if tails != tail || !project.track_audible(clip.track) {
                return None;
            }
            Some((clip, auto, local))
        })
    })
}

/// The most steps a bent tempo curve is cut into for [`song_secs`] (some 250 bars).
const MAX_TEMPO_STEPS: usize = 4096;

/// Seconds from the start of the song to `tick` in song mode: the project tempo, and under a
/// tempo automation clip the tempo of its curve.
pub fn song_secs(project: &Project, tick: f64) -> f64 {
    timed_chunks(project, tick).map(|(_, secs)| secs).sum()
}

/// A stretch over which the same placement governs a target, in the order of [`automation_of`].
#[derive(Clone, Copy)]
pub struct AutomationRun<'a> {
    start: f64,
    end: f64,
    pub placement: Option<(&'a Clip, &'a AutomationClip)>,
}

/// A stretch over which the same placement governs the tempo, in the order of [`automation_of`].
pub type TempoRun<'a> = AutomationRun<'a>;

fn automation_run<'a>(project: &'a Project, target: &Target, start: f64, end: f64) -> AutomationRun<'a> {
    // Each audible placement as (priority, from, to, placement): the step added after a
    // final jump yields to every other placement, and otherwise the later one wins.
    let segments = || {
        project
            .clips
            .iter()
            .enumerate()
            .flat_map(move |(i, clip)| {
                let ClipSource::Automation { index } = clip.source else { return [None, None] };
                let (from, to) = (f64::from(clip.start), f64::from(clip.end()));
                let audible = !clip.muted && to > start && from < end && project.track_audible(clip.track);
                let Some(auto) = project.automation.get(index).filter(|a| audible && &a.target == target && !a.points.is_empty()) else {
                    return [None, None];
                };
                // (The tail lies within the last step: one past `end` changes nothing here.)
                let tail = (to - f64::from(STEP) < end).then(|| clip.automation_tail_start(project)).flatten().map_or(to, f64::from);
                [Some(((true, i), from, tail, (clip, auto))), Some(((false, i), tail, to, (clip, auto)))]
            })
            .flatten()
            .filter(|&(_, from, to, _)| from < to && to > start && from < end)
    };
    let governing = segments().filter(|&(_, from, to, _)| from <= start && start < to).max_by_key(|&(priority, ..)| priority);
    let priority = governing.map(|(priority, ..)| priority);
    let until = governing.map_or(end, |(_, _, to, _)| to.min(end));
    let end = segments().filter(|&(p, from, ..)| from > start && Some(p) > priority).fold(until, |e, (_, from, ..)| e.min(from));
    AutomationRun { start, end, placement: governing.map(|(.., placement)| placement) }
}

fn tempo_run(project: &Project, start: f64, end: f64) -> TempoRun<'_> {
    automation_run(project, &Target::Tempo, start, end)
}

/// Visit the audible placements of `target` in song order, including gaps with no clip.
pub fn automation_runs<'a>(project: &'a Project, target: &Target, start: f64, end: f64) -> Vec<AutomationRun<'a>> {
    if !start.is_finite() || !end.is_finite() || start >= end {
        return Vec::new();
    }
    let mut segments: Vec<((bool, usize), f64, f64, (&'a Clip, &'a AutomationClip))> = Vec::new();
    let mut events = vec![start, end];
    for (i, clip) in project.clips.iter().enumerate() {
        let ClipSource::Automation { index } = clip.source else { continue };
        let (from, to) = (f64::from(clip.start), f64::from(clip.end()));
        if clip.muted || to <= start || from >= end || !project.track_audible(clip.track) {
            continue;
        }
        let Some(auto) = project.automation.get(index).filter(|a| &a.target == target && !a.points.is_empty()) else {
            continue;
        };
        let tail = (to - f64::from(STEP) < end).then(|| clip.automation_tail_start(project)).flatten().map_or(to, f64::from);
        for (prio, seg_from, seg_to) in [((true, i), from, tail), ((false, i), tail, to)] {
            let (a, b) = (seg_from.max(start), seg_to.min(end));
            if a < b {
                segments.push((prio, a, b, (clip, auto)));
                events.push(a);
                events.push(b);
            }
        }
    }
    segments.sort_by(|a, b| a.1.total_cmp(&b.1));
    events.sort_by(f64::total_cmp);
    events.dedup();

    let mut active: std::collections::BinaryHeap<((bool, usize), usize)> = std::collections::BinaryHeap::new();
    let mut next_seg = 0usize;
    let mut runs: Vec<AutomationRun<'a>> = Vec::new();
    let mut last_owner: Option<(bool, usize)> = None;
    for pair in events.windows(2) {
        let [a, b] = pair else { continue };
        let (a, b) = (*a, *b);
        if a >= b {
            continue;
        }
        while let Some(seg) = segments.get(next_seg).filter(|s| s.1 <= a) {
            active.push((seg.0, next_seg));
            next_seg += 1;
        }
        while active.peek().is_some_and(|&(_, idx)| segments.get(idx).is_none_or(|s| s.2 <= a)) {
            active.pop();
        }
        let top = active.peek().and_then(|&(prio, idx)| Some((prio, segments.get(idx)?.3)));
        let owner = top.map(|(prio, _)| prio);
        let placement = top.map(|(_, p)| p);
        if let Some(prev) = runs.last_mut().filter(|_| owner == last_owner) {
            prev.end = b;
        } else {
            runs.push(AutomationRun { start: a, end: b, placement });
            last_owner = owner;
        }
    }
    runs
}

/// Visit the audible tempo placements in song order, including gaps at the stored tempo.
/// Allocates nothing so the real-time audio thread can call it.
pub fn tempo_runs(project: &Project, mut start: f64, end: f64) -> impl Iterator<Item = TempoRun<'_>> {
    std::iter::from_fn(move || {
        if !start.is_finite() || start >= end || !end.is_finite() {
            return None;
        }
        let run = tempo_run(project, start, end);
        start = run.end;
        Some(run)
    })
}

fn tick_rounding(tick: f64) -> f64 {
    8.0 * f64::EPSILON * tick.abs().max(1.0)
}

impl AutomationRun<'_> {
    /// End of this run, exclusive.
    pub fn end(&self) -> f64 {
        self.end
    }
    /// Continuous ramps keep their block cadence. Stepped stretches and the plateau past
    /// a clip's last point switch at their edges, and so does every placement where it takes
    /// over, even before the first point of its curve.
    fn render_edge(&self, block_start: f64) -> Option<f64> {
        if self.start > block_start && self.placement.is_some() {
            return Some(self.start);
        }
        let (clip, auto) = self.placement?;
        let origin = f64::from(clip.start) - f64::from(clip.offset);
        let after = auto.points.partition_point(|p| origin + f64::from(p.tick) <= self.start);
        let jumps = |p: &loopcraft_project::AutoPoint| p.mode.stepped() || p.mode.held();
        if after == auto.points.len() || after.checked_sub(1).and_then(|i| auto.points.get(i)).is_some_and(jumps) {
            return Some(self.next_edge(self.start));
        }
        auto.points[after..]
            .iter()
            .take_while(|p| origin + f64::from(p.tick) < self.end)
            .find(|p| jumps(p))
            .map(|p| origin + f64::from(p.tick))
            .or_else(|| (origin + f64::from(auto.end()) < self.end).then_some(self.end))
    }

    /// The next point or step, or the end of the placement's audible run.
    fn next_edge(&self, pos: f64) -> f64 {
        let Some((clip, auto)) = self.placement else { return self.end };
        let origin = f64::from(clip.start) - f64::from(clip.offset);
        let after = auto.points.partition_point(|p| origin + f64::from(p.tick) <= pos);
        let Some(b) = auto.points.get(after) else { return self.end };
        let end = origin + f64::from(b.tick);
        let previous = after.checked_sub(1).and_then(|i| auto.points.get(i));
        if let Some(a) = previous.filter(|a| a.value != b.value) {
            let start = origin + f64::from(a.tick);
            if let Some(step) = a.next_step(end - start, pos - start) {
                // Take the first representable song tick on the new side of the boundary.
                let edge = start + step;
                return (if edge - start < step { edge.next_up() } else { edge }).min(self.end);
            }
        }
        end.min(self.end)
    }

    /// Split at every audible point and step, and optionally at a grid measured from the placement start.
    pub fn intervals(self, grid: Option<(Tick, usize)>) -> impl Iterator<Item = (f64, f64)> {
        let mut pos = self.start;
        std::iter::from_fn(move || {
            if pos >= self.end {
                return None;
            }
            let mut end = self.next_edge(pos);
            if let (Some((step, limit)), Some((clip, _))) = (grid, self.placement) {
                let start = f64::from(clip.start);
                let stride = f64::from(step.max(1));
                let next = ((pos - start) / stride).floor() + 1.0;
                if next < limit as f64 {
                    end = end.min(start + next * stride);
                }
            }
            Some((std::mem::replace(&mut pos, end), end))
        })
    }

    fn seconds(self, tempo: f32, grid: Option<(Tick, usize)>) -> f64 {
        if self.placement.is_none() {
            return (self.end - self.start) * 60.0 / (f64::from(sane_tempo(tempo)) * f64::from(PPQ));
        }
        self.intervals(grid).map(|(a, b)| interval_time(a, b, |at| self.tempo_after(at, tempo)) * 60.0 / f64::from(PPQ)).sum()
    }

    /// The curve level right after `pos`, as [`placed_after`] reads it.
    pub fn value_after(&self, pos: f64, tempo: f32) -> Option<f32> {
        self.placement.and_then(|(clip, auto)| placed_after(clip, auto, pos, tempo))
    }

    /// The tempo right after `pos` (`tempo` is the stored one), as [`placed_after`] reads it.
    fn tempo_after(&self, pos: f64, tempo: f32) -> f32 {
        sane_tempo(self.value_after(pos, tempo).map_or(tempo, Target::tempo))
    }
}

/// Divide a run at existing curve points so a seek can start inside a dense placement.
fn clock_chunks(project: &Project, start: f64, end: f64) -> impl Iterator<Item = (TempoRun<'_>, Option<(Tick, usize)>)> {
    const POINTS_PER_CHUNK: usize = 64;
    tempo_runs(project, start, end).flat_map(|run| {
        let grid = run.placement.filter(|(_, auto)| !auto.straight()).map(|_| (STEP, MAX_TEMPO_STEPS));
        let mut at = run.start;
        std::iter::from_fn(move || {
            if at >= run.end {
                return None;
            }
            let end = run
                .placement
                .and_then(|(clip, auto)| {
                    let origin = f64::from(clip.start) - f64::from(clip.offset);
                    let next = auto.points.partition_point(|p| origin + f64::from(p.tick) <= at);
                    let last = next - next % POINTS_PER_CHUNK + POINTS_PER_CHUNK - 1;
                    auto.points.get(last).map(|p| origin + f64::from(p.tick))
                })
                .map_or(run.end, |point| point.min(run.end));
            Some((TempoRun { start: std::mem::replace(&mut at, end), end, ..run }, grid))
        })
    })
}

/// Cache durations in clip-local ticks so repeated placements reuse the same integration.
fn timed_chunks(project: &Project, end: f64) -> impl Iterator<Item = (f64, f64)> {
    let mut durations = HashMap::new();
    clock_chunks(project, 0.0, end).map(move |(run, grid)| {
        let seconds = if let Some((clip, auto)) = run.placement {
            let key = (std::ptr::from_ref(auto), clip.offset, (run.start - f64::from(clip.start)).to_bits(), (run.end - f64::from(clip.start)).to_bits());
            *durations.entry(key).or_insert_with(|| run.seconds(project.tempo, grid))
        } else {
            run.seconds(project.tempo, grid)
        };
        (run.end, seconds)
    })
}

/// Sparse checkpoints for seeking. Every interval contributes to the clock, even when the map
/// thins its checkpoints to stay within its memory budget.
#[derive(Clone, Debug, Default)]
pub(crate) struct TempoMap(Vec<(f64, f64)>);

impl TempoMap {
    pub(crate) fn of(project: &Project) -> TempoMap {
        let end = project
            .clips
            .iter()
            .filter_map(|clip| {
                let ClipSource::Automation { index } = clip.source else { return None };
                project.automation.get(index).filter(|a| a.target == Target::Tempo && !clip.muted && project.track_audible(clip.track)).map(|_| clip.end())
            })
            .max()
            .unwrap_or(0);
        let mut knots = Vec::new();
        let (mut secs, mut stride) = (0.0, 1u64);
        for (count, (at, duration)) in (1u64..).zip(timed_chunks(project, f64::from(end))) {
            secs += duration;
            if knots.len() == MAX_TEMPO_STEPS {
                for i in 0..knots.len() / 2 {
                    knots[i] = knots[2 * i + 1];
                }
                knots.truncate(knots.len() / 2);
                stride *= 2;
            }
            if count.is_multiple_of(stride) {
                knots.push((at, secs));
            }
        }
        TempoMap(knots)
    }

    /// Whether the map of `was` is that of `now` too: both have the same stored tempo and the same
    /// tempo clips where it counts: placed, trimmed and muted alike, on tracks muted alike, with
    /// the same curves. (A clip's name, colour or group, and the rest of a project, however large,
    /// are not compared.)
    pub(crate) fn fits(was: &Project, now: &Project) -> bool {
        type Timing<'a> = ((Tick, Tick, Tick, bool, Option<Tick>), Option<bool>, &'a [loopcraft_project::AutoPoint], &'a loopcraft_project::Lfo, f32, f32);
        fn tempo_clips(p: &Project) -> impl Iterator<Item = Timing<'_>> {
            p.clips.iter().filter_map(move |clip| {
                let ClipSource::Automation { index } = clip.source else { return None };
                let auto = p.automation.get(index).filter(|auto| auto.target == Target::Tempo)?;
                // A signature change can move or remove the handover inside the last step.
                let placed = (clip.start, clip.len, clip.offset, clip.muted, clip.automation_tail_start(p));
                Some((placed, p.tracks.get(clip.track).map(|_| !p.track_audible(clip.track)), auto.points.as_slice(), &auto.lfo, auto.min, auto.max))
            })
        }
        std::ptr::eq(was, now) || (was.tempo.to_bits() == now.tempo.to_bits() && tempo_clips(was).eq(tempo_clips(now)))
    }

    /// Seconds from the start of the song to `tick` of `project` (the one it is the map of).
    pub(crate) fn secs(&self, project: &Project, tick: f64) -> f64 {
        let tick = if tick.is_finite() { tick.max(0.0) } else { 0.0 };
        let before = self.0.partition_point(|(at, _)| *at <= tick);
        let (at, secs) = before.checked_sub(1).and_then(|i| self.0.get(i)).copied().unwrap_or((0.0, 0.0));
        secs + clock_secs(project, at, tick)
    }
}

/// Seconds the song takes from tick `a` to tick `b`.
fn clock_secs(project: &Project, a: f64, b: f64) -> f64 {
    clock_pieces(project, a, b).map(|(_, secs)| secs).sum()
}

/// The song clock from tick `a` to tick `b`, split at every point and step of a tempo curve as
/// the clock is: where each piece ends and the seconds it takes.
pub(crate) fn clock_pieces(project: &Project, a: f64, b: f64) -> impl Iterator<Item = (f64, f64)> {
    clock_chunks(project, a, b)
        .flat_map(move |(run, grid)| run.intervals(grid).map(move |(start, end)| (end, TempoRun { start, end, ..run }.seconds(project.tempo, grid))))
}

/// The tick the song gets to in `secs` seconds from tick `a`, but no later than `b`.
fn tick_after(project: &Project, (a, b): (f64, f64), mut secs: f64) -> f64 {
    for (run, grid) in clock_chunks(project, a, b) {
        for (start, end) in run.intervals(grid) {
            let until = |end: f64| TempoRun { start, end, ..run }.seconds(project.tempo, grid);
            let all = until(end);
            if all >= secs {
                return last_place((start, end), |tick| until(tick) <= secs);
            }
            secs -= all;
        }
    }
    b
}

/// The last place from `low` to `high` that `holds`, halved down to.
fn last_place((mut low, mut high): (f64, f64), holds: impl Fn(f64) -> bool) -> f64 {
    for _ in 0..30 {
        let middle = f64::midpoint(low, high);
        if holds(middle) { low = middle } else { high = middle }
    }
    low
}

fn interval_time(a: f64, b: f64, tempo: impl Fn(f64) -> f32) -> f64 {
    // Read inside the interval so rounding at a fractional step cannot select the adjoining tempo.
    let quarter = (b - a) * 0.25;
    let left = f64::from(tempo(a + quarter));
    let right = f64::from(tempo(b - quarter));
    let half_rise = (right - left) * 0.5;
    let (from, to) = ((left - half_rise).max(1.0), (right + half_rise).max(1.0));
    // Time is the integral of 1 / tempo: a logarithm along a ramp.
    (b - a) * if (to - from).abs() < 1e-9 { 1.0 / from } else { (to / from).ln() / (to - from) }
}

/// A fingerprint of rendered audio (FNV-1a over the bits of every sample): equal exactly when the
/// audio is the same bit for bit, which is how tests pin a render across a change to the engine.
pub fn fingerprint(audio: &AudioBuffer) -> u64 {
    audio.channels.iter().flatten().fold(0xcbf2_9ce4_8422_2325, |hash, s| (hash ^ u64::from(s.to_bits())).wrapping_mul(0x0100_0000_01b3))
}

pub(crate) fn key_ratio(semitones: f32) -> f32 {
    note_hz(69.0 + semitones) / 440.0
}

pub(crate) fn cutoff_hz(norm: f32) -> f32 {
    20.0 * 1000f32.powf(norm.clamp(0.0, 1.0))
}

#[cfg(test)]
mod bench;
#[cfg(test)]
mod tests;
#[cfg(test)]
mod tests_automation;
#[cfg(test)]
mod tests_batch3;
#[cfg(test)]
mod tests_channel;
#[cfg(test)]
mod tests_clipprops;
#[cfg(test)]
mod tests_clips2;
#[cfg(test)]
mod tests_exact;
#[cfg(test)]
mod tests_fixes;
#[cfg(test)]
mod tests_follow;
#[cfg(test)]
mod tests_fuzz;
#[cfg(test)]
mod tests_hosted;
#[cfg(test)]
mod tests_live_strikes;
#[cfg(test)]
mod tests_markers;
#[cfg(test)]
mod tests_master_pitch;
#[cfg(test)]
mod tests_midiout;
#[cfg(test)]
mod tests_monitor;
#[cfg(test)]
mod tests_more;
#[cfg(test)]
mod tests_note_filter;
#[cfg(test)]
mod tests_note_release;
#[cfg(test)]
mod tests_pads;
#[cfg(test)]
mod tests_pdc;
#[cfg(test)]
mod tests_perform;
#[cfg(test)]
mod tests_preroll;
#[cfg(test)]
mod tests_realtime;
#[cfg(test)]
mod tests_sampler2;
#[cfg(test)]
mod tests_signature;
#[cfg(test)]
mod tests_smart;
#[cfg(test)]
mod tests_stack;
#[cfg(test)]
mod tests_stretch2;
