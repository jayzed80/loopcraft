//! One sounding note of a generator plugin.

use std::f32::consts::{FRAC_PI_2, TAU};
use std::sync::Arc;

use loopcraft_dsp::{Adsr, AudioBuffer, Env, Ladder, Noise, Osc, Region, Svf, Wave, db_to_gain, fract, note_hz, pan_gains, svf_g};
use loopcraft_project::{
    Channel, FadeCurve, Plugin, PluginKind, ROOT_KEY, additive as add, bass_line as bass, drum, drum_machine as kit, drum_pads as pads, osc3, sampler, slicer,
    soundfont as sf, wavetable as wt,
};
use loopcraft_project::{granular as gr, piano, strings as sg};

use crate::additive::{Partials, Strike};
use crate::granular::Grains;
use crate::sculpt::{Sculpt, drawn};
use crate::strings::{Ensemble, Tone};
use crate::wavetable::Scanner;
use crate::{SampleBank, cutoff_hz, key_ratio};

/// The furthest a glide bends a voice from its own key, in semitones.
const MAX_BEND: f32 = 48.0;
/// The furthest the channel's pitch moves a held note from the pitch it started at: from one end
/// of the channel's range (48 semitones either way) to the other.
const MAX_HELD_MOVE: f32 = 96.0;
/// The furthest a portamento note starts from its own key ([`Voice::glide_in`]): from one end
/// of the keyboard to the other, with the fine pitch of both notes. Its pitch stays on the keyboard.
const MAX_GLIDE_IN: f32 = 130.0;
/// The most steps a plucked string takes in a frame: what [`MAX_BEND`] at twice the master pitch
/// asks of it. Further above its key (a portamento note's start) its read place jumps the rest.
const PLUCK_STEPS: f32 = 64.0;
/// How long the step at a loop seam takes to fade out, in seconds.
const SEAM_SECS: f32 = 0.005;
/// The most regions of a SoundFont preset one note sounds (a stereo pair, twice over).
const MAX_LAYERS: usize = 4;
/// The most samples a plucked string's delay line holds.
const MAX_LINE: usize = 8192;

/// The drums of [`Source::Drum`], in the order of the Drum Synth's choice.
const KICK: usize = 0;
const SNARE: usize = 1;
const CLAP: usize = 2;
const CLOSED_HAT: usize = 3;
const OPEN_HAT: usize = 4;
const RIMSHOT: usize = 6;
const COWBELL: usize = 7;
const CYMBAL: usize = 8;
/// The Drum Machine's pieces in key order: the drum each is and its tuning in semitones.
const KIT: [(usize, f32); kit::PIECES.len()] = {
    const TOM: usize = 5;
    [
        (KICK, 0.0),
        (SNARE, 0.0),
        (CLOSED_HAT, 0.0),
        (OPEN_HAT, 0.0),
        (CLAP, 0.0),
        (TOM, -5.0),
        (TOM, 0.0),
        (TOM, 5.0),
        (RIMSHOT, 0.0),
        (COWBELL, 0.0),
        (CYMBAL, 0.0),
    ]
};
/// The cymbal's partials, as multiples of an oscillator far below them: close enough together
/// to ring like metal rather than play a note.
const CYMBAL_PARTIALS: [f32; 5] = [43.0, 61.0, 79.0, 97.0, 113.0];

/// The Bass Line's cutoff range in Hz, the octaves its envelope opens the filter at full
/// modulation, and the samples between two updates of the cutoff.
const BASS_CUTOFF: (f32, f32) = (50.0, 6400.0);
const BASS_SWEEP: f32 = 5.0;
const BASS_CONTROL: u8 = 16;
/// What a full accent adds: octaves of filter sweep, feedback, and level (as a share).
const ACCENT_SWEEP: f32 = 2.0;
const ACCENT_FEEDBACK: f32 = 0.3;
const ACCENT_LEVEL: f32 = 0.5;

/// The fewest frames a loop goes around: a shorter one is not played.
const MIN_LOOP: f64 = 2.0;

/// The loop region the sampler `p` goes around in a sample `frames` long, in frames, and whether
/// it bounces (ping-pong) instead of wrapping; `None` when it plays the sample once.
pub fn loop_of(p: &Plugin, frames: f64) -> Option<(f64, f64, bool)> {
    let mode = p.get(sampler::LOOP) as usize;
    let (_, (a, b)) = sampler::regions(p);
    let (a, b) = (f64::from(a) * frames, f64::from(b) * frames);
    (p.kind == PluginKind::Sampler && mode > 0 && b - a >= MIN_LOOP).then_some((a, b, mode == 2))
}

/// How many frames of the end of its loop `(start, end)` the sampler `p` crosses over into the
/// loop's start (one that wraps), in a sample of `rate` frames a second.
pub fn crossfade(p: &Plugin, (a, b): (f64, f64), rate: f64) -> f64 {
    (f64::from(p.get(sampler::CROSSFADE)) / 1000.0 * rate).min((b - a) / 2.0)
}

/// What a read head plays of its buffer.
struct Cut {
    /// The playable region in source frames, end exclusive.
    span: (f64, f64),
    /// The loop region in source frames, and whether it bounces (ping-pong) instead of wrapping.
    looped: Option<(f64, f64, bool)>,
    reverse: bool,
    /// Source frames per second.
    rate: f64,
    gain: f32,
    /// The fade at both ends of the region, in milliseconds (0 = none).
    declick: f32,
}

impl Cut {
    /// The sampler's: its start and end, loop, direction, gain and declick parameters.
    fn of_sampler(p: &Plugin, buf: &AudioBuffer) -> Self {
        let frames = buf.frames() as f64;
        let ((lo, hi), _) = sampler::regions(p);
        let at = |fraction: f32| f64::from(fraction) * frames;
        Cut {
            span: (at(lo), at(hi)),
            looped: loop_of(p, frames),
            reverse: p.get(sampler::REVERSE) >= 0.5,
            rate: f64::from(buf.sample_rate),
            gain: db_to_gain(p.get(sampler::GAIN)),
            declick: p.get(sampler::DECLICK),
        }
    }

    /// A pad's of the Drum Pads (its parameters start at `base`): its region and direction, at its
    /// level and the kit's for a hit struck at `struck`.
    fn of_pad(p: &Plugin, base: usize, buf: &AudioBuffer, struck: f32) -> Self {
        let (frames, a, b) = (buf.frames() as f64, f64::from(p.get(base + pads::START)), f64::from(p.get(base + pads::END)));
        let heeded = p.get(pads::VELOCITY);
        // The mixer takes the whole velocity: what is not to count is made up here.
        let touch = if struck > 0.0 { (1.0 - heeded + heeded * struck) / struck } else { 1.0 };
        Cut {
            span: (a.min(b) * frames, a.max(b) * frames),
            looped: None,
            reverse: p.get(base + pads::REVERSE) >= 0.5,
            rate: f64::from(buf.sample_rate),
            gain: p.get(base + pads::LEVEL) * p.get(pads::MASTER) * touch,
            declick: 0.0,
        }
    }

    /// A SoundFont region's, in the font's sample pool.
    fn of_region(r: &Region) -> Self {
        let frames = |(from, to): (usize, usize)| (from as f64, to as f64);
        Cut {
            span: frames(r.span),
            looped: r.looped.map(frames).map(|(a, b)| (a, b, false)),
            reverse: false,
            rate: f64::from(r.sample_rate),
            gain: r.gain,
            declick: 0.0,
        }
    }
}

/// A read head on sampled audio: a region of it played forwards or backwards, once or around a
/// loop.
struct Playhead {
    buf: Arc<AudioBuffer>,
    pos: f64,
    /// Source frames per output frame; negative while it runs backwards.
    step: f64,
    /// The playable region in source frames, end exclusive.
    span: (f64, f64),
    /// The loop region in source frames, and whether it bounces (ping-pong) instead of wrapping.
    looped: Option<(f64, f64, bool)>,
    gain: f32,
    /// The last frame put out, and what is left of the step at the last loop wrap: the jump per
    /// side and how much of it is still applied (1 → 0). Fading the step out instead of
    /// overlapping two reads keeps the loop its exact length and leaves a seamless loop untouched.
    last: (f32, f32),
    seam: (f32, f32, f32),
    seam_dec: f32,
    /// Declick: output frames played, the fade's slope per output frame and per source frame
    /// left (0 = off).
    age: f32,
    fade: f32,
    fade_out: f64,
    /// Whether a frame is read through four points (Hermite) instead of two.
    cubic: bool,
    /// Source frames of the loop's end that cross over into its start (0 = none): the loop is
    /// that much shorter, and seamless.
    cross: f64,
    /// Where the note starts and the furthest it may start from there, and the step as it was
    /// made and the cents it may be off: what [`Playhead::scatter`] draws from.
    home: f64,
    roam: f64,
    pace: f64,
    wobble: f32,
}

/// The frame of `buf` at `pos`, through its four neighbours (a Catmull-Rom spline: third-order
/// Hermite with the slopes of the neighbours).
fn cubic(buf: &AudioBuffer, pos: f64) -> (f32, f32) {
    let i = pos.max(0.0) as usize;
    let f = (pos - i as f64) as f32;
    let at = |c: &Vec<f32>| {
        let s = |n: usize| (i + n).checked_sub(1).and_then(|j| c.get(j)).copied().unwrap_or(0.0);
        let (before, a, b, after) = (s(0), s(1), s(2), s(3));
        let (c1, c2, c3) = (0.5 * (b - before), before - 2.5 * a + 2.0 * b - 0.5 * after, 0.5 * (after - before) + 1.5 * (a - b));
        ((c3 * f + c2) * f + c1) * f + a
    };
    match (buf.channels.first(), buf.channels.get(1)) {
        (Some(l), Some(r)) => (at(l), at(r)),
        (Some(l), None) => {
            let v = at(l);
            (v, v)
        }
        _ => (0.0, 0.0),
    }
}

/// How many times as fast a note drawn from `seed` plays when it may be `cents` off its pitch.
fn detune(cents: f32, seed: u32) -> f64 {
    f64::from(key_ratio(cents / 100.0 * (drawn(seed ^ 0x5bd1_e995) * 2.0 - 1.0)))
}

/// What an audio clip draws from the sampler `p` it plays, each time it plays ([`Playhead::scatter`],
/// from its root key): how many times as fast DETUNE makes it, and how far into its region (as a
/// part of it) RANDOM START moves it.
pub fn clip_scatter(p: &Plugin) -> (f64, f64) {
    let seed = u32::from(p.get(sampler::ROOT) as u8);
    let (wobble, roam) = (p.get(sampler::DETUNE), p.get(sampler::RANDOM_START));
    (if wobble == 0.0 { 1.0 } else { detune(wobble, seed) }, f64::from(roam) * f64::from(drawn(seed)))
}

impl Playhead {
    /// The sampler's finer points, for a note at `vel` (0..1, and as struck): how it reads
    /// between frames, the crossfade of its loop, where in the region it starts, and how much of
    /// its velocity its level takes. As the sampler comes, nothing changes.
    fn refine(&mut self, p: &Plugin, vel: f32, struck: f32) {
        self.cubic = p.get(sampler::INTERPOLATION) >= 0.5;
        if let Some((a, b, false)) = self.looped {
            self.cross = crossfade(p, (a, b), f64::from(self.buf.sample_rate));
        }
        let (room, forwards) = (self.span.1 - self.span.0, self.step.signum());
        let into = f64::from(p.get(sampler::VEL_START) * (1.0 - vel)) * room;
        if into > 0.0 {
            self.pos += forwards * into;
        }
        self.home = self.pos;
        self.roam = forwards * f64::from(p.get(sampler::RANDOM_START)) * (room - into).max(0.0);
        self.wobble = p.get(sampler::DETUNE);
        let heeded = p.get(sampler::VEL_VOLUME);
        if heeded < 1.0 && struck > 0.0 {
            // The mixer takes the whole velocity: what is not to count is made up here.
            self.gain *= (1.0 - heeded + heeded * struck) / struck;
        }
    }

    /// Draws from `seed` where the note starts and how far it is off its pitch, where the
    /// sampler asks for either. Before the note's first frame.
    fn scatter(&mut self, seed: u32) {
        if self.roam != 0.0 {
            self.pos = self.home + self.roam * f64::from(drawn(seed));
        }
        if self.wobble != 0.0 {
            self.step = self.pace * detune(self.wobble, seed);
        }
    }

    #[inline]
    fn read(&self, pos: f64) -> (f32, f32) {
        if self.cubic { cubic(&self.buf, pos) } else { self.buf.frame_at(pos) }
    }

    /// Turns the read head around for a clip that is `age` output frames in and has `left` to go:
    /// it plays what the clip would have played of the region, from where that would have ended
    /// (the clip's end or the region's, whichever comes first) back to where it began, and no
    /// further. A clip that begins outside the region stays as silent as it was. `ratio` is the
    /// speed the voice plays the head at (a repitched clip's, half speed's), which sets how far
    /// through the region an output frame goes.
    fn flip(&mut self, age: f64, left: f64, ratio: f64) {
        let step = self.step * ratio;
        let mut begun = self.pos - age * step;
        if begun < self.span.0 && self.span.0 - begun < 1e-6 {
            begun = self.span.0;
        }
        if (self.span.0..self.span.1).contains(&begun) {
            let end = (self.pos + left * step).clamp(self.span.0 - 1.0, self.span.1);
            self.span = if step > 0.0 { (begun, end) } else { (end + 1.0, begun + 1.0) };
            let start = end - step.signum();
            // A head that starts past the loop runs away from it: it would be taken to have crossed
            // the loop's edge, and be moved into it.
            self.looped = self.looped.filter(|(a, b, _)| if step > 0.0 { start >= *a } else { start < *b });
            self.pos = start - age * step;
        }
        self.step = -self.step;
    }

    /// Plays all of `buf` instead, once and forwards from `secs` in, at the pitch and level it had.
    fn swap(&mut self, buf: Arc<AudioBuffer>, secs: f64) {
        let rate = f64::from(buf.sample_rate);
        self.step = self.step.abs() * rate / f64::from(self.buf.sample_rate.max(1));
        (self.span, self.pos, self.looped) = ((0.0, buf.frames() as f64), secs.max(0.0) * rate, None);
        self.fade_out = if self.step > 0.0 { f64::from(self.fade) / self.step } else { 0.0 };
        self.buf = buf;
    }

    /// `ratio` is the pitch as a speed (1 = the audio as recorded).
    fn new(buf: Arc<AudioBuffer>, cut: Cut, ratio: f32, sr: f32, skip_secs: f64) -> Self {
        let Cut { span, reverse, rate, .. } = cut;
        let speed = rate / f64::from(sr) * f64::from(ratio);
        let skip = skip_secs.max(0.0) * rate;
        let fade = match cut.declick {
            ms if ms > 0.0 => 1000.0 / (ms * sr),
            _ => 0.0,
        };
        let (pos, step) = if reverse { (span.1 - 1.0 - skip, -speed) } else { (span.0 + skip, speed) };
        Playhead {
            buf,
            pos,
            step,
            span,
            looped: cut.looped.filter(|(a, b, _)| b - a >= MIN_LOOP),
            gain: cut.gain,
            last: (0.0, 0.0),
            seam: (0.0, 0.0, 0.0),
            seam_dec: 1.0 / (SEAM_SECS * sr),
            age: 0.0,
            fade,
            fade_out: if speed > 0.0 { f64::from(fade) / speed } else { 0.0 },
            cubic: false,
            cross: 0.0,
            home: pos,
            roam: 0.0,
            pace: step,
            wobble: 0.0,
        }
    }

    fn next(&mut self, bend: f32) -> Option<(f32, f32)> {
        if let Some((a, b, bounce)) = self.looped {
            let (over, under) = (self.step > 0.0 && self.pos >= b, self.step < 0.0 && self.pos < a);
            if over || under {
                let edge = if over { b } else { a };
                if bounce {
                    self.pos = 2.0 * edge - self.pos;
                    self.step = -self.step;
                } else {
                    // What crossed over has been played: the loop goes on behind it.
                    let around = b - a - self.cross;
                    self.pos += if over { -around } else { around };
                }
                self.pos = self.pos.clamp(a, b - 1.0);
                if !bounce && self.cross == 0.0 {
                    let (l, r) = self.read(self.pos);
                    self.seam = (self.last.0 - l, self.last.1 - r, 1.0);
                }
            }
        }
        // `!(..)` also ends a voice whose position is not a number.
        if !(self.pos >= self.span.0 && self.pos < self.span.1) {
            return None;
        }
        let (mut l, mut r) = self.read(self.pos);
        if self.cross > 0.0
            && let Some((a, b, _)) = self.looped
        {
            // How far into the end of the loop the read head is: there the start of the loop
            // comes up under it at equal power, and is where the loop goes on.
            let into = if self.step > 0.0 { self.pos - (b - self.cross) } else { a + self.cross - self.pos };
            if into > 0.0 {
                let (down, up) = (((into / self.cross) as f32).min(1.0) * FRAC_PI_2).sin_cos();
                let (from_l, from_r) = self.read(if self.step > 0.0 { a + into } else { b - into });
                (l, r) = (l * up + from_l * down, r * up + from_r * down);
            }
        }
        if self.seam.2 > 0.0 {
            l += self.seam.0 * self.seam.2;
            r += self.seam.1 * self.seam.2;
            self.seam.2 -= self.seam_dec;
        }
        self.last = (l, r);
        let mut gain = self.gain;
        if self.fade > 0.0 {
            let left = if self.step > 0.0 { self.span.1 - self.pos } else { self.pos - self.span.0 };
            let out = if self.looped.is_some() { 1.0 } else { (left * self.fade_out) as f32 };
            gain *= (self.age * self.fade).min(out).min(1.0);
            self.age += 1.0;
        }
        self.pos += self.step * f64::from(bend);
        Some((l * gain, r * gain))
    }
}

enum Source {
    Osc3 {
        oscs: [(Osc, Wave, f32, f32); 3],
        filter: Option<(Svf, f32, f32)>,
    },
    Drum {
        kind: usize,
        t: f32,
        phase: f32,
        noise: Noise,
        svf: Svf,
        /// The frequency the filter was last tuned to, as bits, and its coefficient there.
        tuned: Option<(u32, f32)>,
        ratio: f32,
        decay: f32,
        tone: f32,
        /// The share of the snare wires in the snare.
        snap: f32,
        /// The Drum Machine's output stage: how hard it rounds the peaks off. The Drum Synth has none.
        drive: Option<f32>,
    },
    /// The Bass Line: one oscillator through a ladder filter that its own envelope sweeps.
    Bass {
        osc: Osc,
        wave: Wave,
        inc: f32,
        ladder: Ladder,
        /// The filter's coefficient and the samples until it is next worked out.
        g: f32,
        tick: u8,
        /// The filter envelope: its level (from 1 down) and what is left of it a sample later.
        contour: f32,
        fall: f32,
        /// The cutoff in Hz with the envelope at rest, and the octaves the envelope adds.
        base: f32,
        sweep: f32,
        feedback: f32,
        drive: f32,
        /// `drive.tanh()`: what the output stage divides by.
        driven: f32,
        level: f32,
    },
    Sample(Playhead),
    /// A pad of the Drum Pads: its region once, under its own short envelope, whatever the note's
    /// length: the level (up to 1), what a frame of the attack adds (0 once it is up) and what a frame leaves of it after.
    Pad(Playhead, f32, f32, f32),
    Pluck {
        line: Vec<f32>,
        idx: usize,
        feedback: f32,
        damp: f32,
        /// Steps of the string per frame at the note's own pitch (near 1): what tunes the loop.
        rate: f32,
        last: f32,
        /// How far the output is between the string's last two steps (0..1), and those steps.
        phase: f32,
        out: (f32, f32),
    },
    /// Two-operator FM: phases and increments of carrier and modulator.
    Fm {
        carrier: f32,
        modulator: f32,
        inc: f32,
        ratio: f32,
        amount: f32,
    },
    /// Seven detuned saws through a low-pass.
    SuperSaw {
        oscs: [(Osc, f32); 7],
        filter: (Svf, f32, f32),
    },
    /// A wavetable scanner through an optional low-pass per side.
    Wavetable(Scanner, Option<([Svf; 2], f32, f32)>),
    /// A bank of sine partials.
    Additive(Box<Partials>),
    /// The Piano: a bank of sine partials as a struck string.
    Piano(Box<Partials>, Strike),
    /// The regions of a SoundFont preset a note sounds, each with its left and right gain.
    Font(Box<Layers>),
    /// A cloud of grains of a sample.
    Granular(Box<Grains>),
    /// The String Ensemble: its ranks, its body and its three swept delays.
    Strings(Box<Ensemble>),
    /// Noise & Tone.
    Tone(Tone),
    /// A voice that has ended and given its heap back ([`Voice::reclaim`]).
    Done,
}

type Layers = [Option<(Playhead, f32, f32)>; MAX_LAYERS];

/// The heap that finished voices leave behind, kept for the notes to come: once as many notes
/// have sounded together before, a note neither allocates as it starts nor frees as it ends.
// The boxes are what is kept: a note takes one as it is, with nothing to allocate.
#[allow(clippy::vec_box)]
#[derive(Default)]
pub(crate) struct Spare {
    lines: Vec<Vec<f32>>,
    partials: Vec<Box<Partials>>,
    layers: Vec<Box<Layers>>,
    grains: Vec<Box<Grains>>,
    ensembles: Vec<Box<Ensemble>>,
    sculpts: Vec<Box<Sculpt>>,
    /// How often there was nothing to reuse: the allocations made as notes started.
    pub made: u32,
    /// The next voice plays an audio clip: it ends with the clip however short that is, where a
    /// short note of a one-shot sampler rings on.
    pub clip: bool,
    /// A marker continuation starts immediately, past the sampler envelope delay.
    pub continued: bool,
}

impl Spare {
    /// Room for what `voices` voices leave behind.
    pub fn new(voices: usize) -> Self {
        let (grains, ensembles) = (Vec::with_capacity(voices), Vec::with_capacity(voices));
        let sculpts = Vec::with_capacity(voices);
        Spare {
            lines: Vec::with_capacity(voices),
            partials: Vec::with_capacity(voices),
            layers: Vec::with_capacity(voices),
            grains,
            ensembles,
            sculpts,
            made: 0,
            clip: false,
            continued: false,
        }
    }

    /// `value` in a box that was used before, or in a new one.
    fn boxed<T>(pool: &mut Vec<Box<T>>, made: &mut u32, value: T) -> Box<T> {
        match pool.pop() {
            Some(mut used) => {
                *used = value;
                used
            }
            None => {
                *made += 1;
                Box::new(value)
            }
        }
    }

    /// Keeps `part` for a later note while there is room, which there is for every voice the renderer runs.
    fn keep<T>(pool: &mut Vec<T>, part: T) {
        if pool.len() < pool.capacity() {
            pool.push(part);
        }
    }
}

/// The most parameters of an instrument a voice remembers having followed ([`Heard`]).
const MAX_HEARD: usize = 32;

/// What a voice last took its tone from: the channel's instrument, its pitch and its parameters
/// as they are stored, bit for bit. While the channel still reads the same, following it again
/// would work out the same increments and coefficients (powers and tangents, a block), so it is left.
#[derive(Clone, Copy, PartialEq)]
struct Heard {
    kind: PluginKind,
    pitch: u32,
    count: usize,
    params: [u32; MAX_HEARD],
}

impl Heard {
    /// `None` for an instrument with more parameters than are remembered: it is followed every block.
    fn of(ch: &Channel) -> Option<Heard> {
        let stored = &ch.plugin.params;
        let mut params = [0; MAX_HEARD];
        for (kept, value) in params.iter_mut().zip(stored) {
            *kept = value.to_bits();
        }
        (stored.len() <= MAX_HEARD).then_some(Heard { kind: ch.plugin.kind, pitch: ch.pitch.to_bits(), count: stored.len(), params })
    }
}

/// What an audio clip asks of its voice: a gain, and a fade at each end of the clip. Counted in
/// output frames: how far into the clip the voice is and how much of it is left.
struct ClipShape {
    gain: f32,
    age: f64,
    fade_in: f64,
    left: f64,
    fade_out: f64,
    /// How far past the clip's end the fade out reaches silence.
    past: f64,
    /// The shape of the fade in and of the fade out.
    curves: (FadeCurve, FadeCurve),
}

impl ClipShape {
    fn next(&mut self) -> f32 {
        // (A straight fade is the ramp itself, to the bit.)
        let ramp = |at: f64, fade: f64, curve: FadeCurve| curve.level(if fade > 0.0 { (at / fade).clamp(0.0, 1.0) } else { 1.0 });
        let level = ramp(self.age, self.fade_in, self.curves.0).min(ramp(self.left + self.past, self.fade_out, self.curves.1));
        self.age += 1.0;
        self.left -= 1.0;
        self.gain * level as f32
    }
}

pub(crate) struct Voice {
    /// Which voice of the renderer's this is, for what waits for it there (a legato note's filter).
    pub id: u64,
    /// The index of its channel in the rack, and that channel's [`Channel::id`], which a rack edit leaves as it is.
    pub channel: usize,
    pub channel_id: u32,
    pub key: u8,
    pub vel: f32,
    pub pan: f32,
    /// Frames to wait before the note starts.
    pub delay: usize,
    /// The block frame its `gate` and `choke` count from: `delay` until it plays, then the frame
    /// it has played the block up to ([`Voice::played_to`]).
    counted: usize,
    /// It started in a block before this one ([`Voice::started_before`]).
    carried: bool,
    /// Frames until note-off; infinite for held notes.
    pub gate: f64,
    /// End at an interior marker without a release tail over the next part.
    pub cut_at_gate: bool,
    /// The originating channel ID and key a player holds down for it; `None` for a note of the song.
    pub played: Option<crate::LiveKey>,
    /// The performance lane (playlist track) whose launched clip started it, counted from 1; 0
    /// for every other note ([`crate::perform`]).
    pub lane: usize,
    /// The order its note was started in, which the Envelope Controllers know it by (the
    /// renderer's gate of it); 0 for a voice no controller hears (an audio clip's).
    pub cue: u64,
    /// A note's voice whose first frame is still to come: there the renderer notes its pitch for
    /// the portamento notes after it, and a portamento note glides in from the note before it
    /// ([`Voice::glide_in`]).
    pub onset: bool,
    /// A portamento note's glide in: the frames it takes ([`loopcraft_project::Note::porta`]).
    pub porta_in: Option<f64>,
    /// Started at a frame of the block that has been played already (a legato note whose voice
    /// ended before it): the renderer plays it from its own frame all the same.
    pub late: bool,
    /// Frames until another note cuts it off (mono, a cut group, the polyphony limit).
    choke: f64,
    env: Option<Env>,
    /// Fast fade-out (transport stop): current gain and its per-sample decrement.
    fade: Option<(f32, f32)>,
    /// How far above its key the voice sounds unbent, in semitones, beyond what its key says: a
    /// plucked string has no length for a pitch under its lowest one. 0 for every other.
    tuned: f32,
    /// Pitch bend: semitones from the note's own key and the ratio that makes.
    bend: f32,
    /// The bend of the last frame it played ([`Voice::heard_pitch`]); none before its first.
    rendered: Option<f32>,
    ratio: f32,
    /// The glide under way: frames until it starts, where it ends and semitones per frame (0 = none).
    glide: (usize, f32, f32),
    /// A hat of the Drum Machine: an open one (`true`), which a closed one (`false`) cuts off.
    hat: Option<bool>,
    /// The choke group of a pad of the Drum Pads (0 = none): a hit cuts off the others of its group.
    group: u8,
    sample_rate: f32,
    src: Source,
    clip: Option<ClipShape>,
    /// The channel as [`Voice::follow`] last read it.
    heard: Option<Heard>,
    /// What a sampler makes of the note beyond playing it back; `None` for a plain one.
    sculpt: Option<Box<Sculpt>>,
    /// An audio clip's voice: it keeps the pitch its audio was recorded at, whatever the master pitch.
    recorded: bool,
    /// What the note adds to its instrument's filter cutoff and resonance, as fractions of the knobs' travel.
    filter_shift: (f32, f32),
    /// The channel's pitch as the note started, and the speed that takes the note from there to
    /// the channel's pitch now, for an instrument that [`HeldPitch::Speeds`] up a held note.
    started_pitch: f32,
    retune: f32,
}

/// How a built-in instrument's held note takes a change of its channel's pitch (a pitch curve
/// playing, or a pitch wheel being written into one).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HeldPitch {
    /// The note reads its pitch from the channel again ([`Voice::follow`]).
    Reads,
    /// The note is sped up or slowed down by the change.
    Speeds,
    /// The note keeps the pitch it started at: the sample players and the drums.
    Keeps,
}

impl HeldPitch {
    pub fn of(kind: PluginKind) -> HeldPitch {
        match kind {
            PluginKind::TripleOsc | PluginKind::BassLine | PluginKind::Fm | PluginKind::SuperSaw => HeldPitch::Reads,
            PluginKind::Wavetable | PluginKind::Additive | PluginKind::Piano | PluginKind::Pluck | PluginKind::Strings | PluginKind::ToneGen => {
                HeldPitch::Speeds
            }
            _ => HeldPitch::Keeps,
        }
    }
}

impl Voice {
    /// A voice that owes nothing to earlier ones.
    #[cfg(test)]
    pub fn new(
        channel: usize,
        ch: &Channel,
        bank: &SampleBank,
        stretched: Option<&Arc<AudioBuffer>>,
        sr: f32,
        key: u8,
        vel: f32,
        pan: f32,
        delay: usize,
        gate: f64,
        skip_secs: f64,
    ) -> Option<Voice> {
        Voice::start(channel, ch, bank, stretched, sr, key, vel, pan, delay, gate, skip_secs, &mut Spare::default())
    }

    /// Starts a note; what it needs on the heap comes out of `spare` when something is there.
    pub fn start(
        channel: usize,
        ch: &Channel,
        bank: &SampleBank,
        stretched: Option<&Arc<AudioBuffer>>,
        sr: f32,
        key: u8,
        vel: f32,
        pan: f32,
        delay: usize,
        gate: f64,
        skip_secs: f64,
        spare: &mut Spare,
    ) -> Option<Voice> {
        let p = &ch.plugin;
        let semis = f32::from(key) + ch.pitch;
        let adsr =
            |a: usize, d: usize, s: usize, r: usize| Some(Env::new(Adsr { attack: p.get(a), decay: p.get(d), sustain: p.get(s), release: p.get(r) }, sr));
        let hit = |kind: usize, semis: f32, decay: f32, tone: f32, snap: f32, drive: Option<f32>| Source::Drum {
            kind,
            t: 0.0,
            phase: 0.0,
            noise: Noise::default(),
            svf: Svf::default(),
            tuned: None,
            ratio: key_ratio(semis),
            decay: decay.max(0.05),
            tone,
            snap,
            drive,
        };
        let (mut hat, mut sculpt, mut delay) = (None, None, delay);
        let (mut group, mut pan, mut recorded, mut tuned) = (0, pan, false, 0.0);
        let (src, env) = match p.kind {
            PluginKind::TripleOsc => {
                let oscs = std::array::from_fn(|i| (Osc::with_phase(i as f32 * 0.31), Wave::Saw, 0.0, 0.0));
                (Source::Osc3 { oscs, filter: None }, adsr(osc3::ATTACK, osc3::DECAY, osc3::SUSTAIN, osc3::RELEASE))
            }
            PluginKind::DrumSynth => {
                (hit(p.get(drum::KIND) as usize, semis - 60.0 + p.get(drum::TUNE), p.get(drum::DECAY), p.get(drum::TONE), 0.5, None), None)
            }
            PluginKind::DrumMachine => {
                // The key picks the piece, not its pitch: only the channel's own pitch tunes the kit.
                let piece = (i32::from(key) - i32::from(ROOT_KEY)).rem_euclid(KIT.len() as i32) as usize;
                let (kind, offset) = KIT.get(piece).copied()?;
                let (tune, decay, tone) = match kind {
                    KICK => (p.get(kit::KICK_TUNE), p.get(kit::KICK_DECAY), 0.5),
                    SNARE => (0.0, 1.0, p.get(kit::SNARE_TONE)),
                    CLOSED_HAT | OPEN_HAT => (0.0, p.get(kit::HAT_DECAY), 0.5),
                    _ => (0.0, 1.0, 0.5),
                };
                hat = match kind {
                    CLOSED_HAT => Some(false),
                    OPEN_HAT => Some(true),
                    _ => None,
                };
                (hit(kind, ch.pitch + offset + tune, decay, tone, p.get(kit::SNARE_SNAP), Some(p.get(kit::DRIVE))), None)
            }
            PluginKind::BassLine => {
                let (osc, ladder) = (Osc::default(), Ladder::default());
                let src = Source::Bass {
                    osc,
                    wave: Wave::Saw,
                    inc: 0.0,
                    ladder,
                    g: 0.0,
                    tick: 0,
                    contour: 1.0,
                    fall: 0.0,
                    base: 0.0,
                    sweep: 0.0,
                    feedback: 0.0,
                    drive: 1.0,
                    driven: 1.0,
                    level: 0.0,
                };
                (src, Some(Env::new(Adsr { attack: 0.003, decay: 2.0, sustain: 0.6, release: 0.03 }, sr)))
            }
            PluginKind::Sampler => {
                let buf = stretched.or_else(|| bank.get(&p.sample))?.clone();
                // With stretch on the pitch shift is in the stretched audio, where it costs no length.
                let shift = if p.get(sampler::STRETCH) < 0.5 { p.get(sampler::PITCH) } else { 0.0 };
                let soft = 1.0 - vel.clamp(0.0, 1.0);
                let ratio = key_ratio(semis - p.get(sampler::ROOT) + p.get(sampler::TUNE) / 100.0 + shift - p.get(sampler::VEL_PITCH) * soft);
                // One-shots ignore note length; audio clips, held notes and loops follow the gate.
                let clip = std::mem::take(&mut spare.clip);
                recorded = clip;
                let one_shot =
                    !clip && p.get(sampler::ONE_SHOT) >= 0.5 && gate.is_finite() && gate < f64::from(sr) && skip_secs == 0.0 && p.get(sampler::LOOP) < 0.5;
                sculpt = Sculpt::of(p, semis, 1.0 - soft, one_shot, sr).map(|sculpt| Spare::boxed(&mut spare.sculpts, &mut spare.made, sculpt));
                let enveloped = sculpt.as_ref().is_some_and(|sculpt| sculpt.enveloped());
                let env = if one_shot || enveloped { None } else { adsr(sampler::ATTACK, sampler::DECAY, sampler::SUSTAIN, sampler::RELEASE) };
                // The envelope's delay is the note's: nothing of it plays before.
                if !spare.continued {
                    delay += (p.get(sampler::ENV_DELAY) * sr) as usize;
                }
                let cut = Cut::of_sampler(p, &buf);
                let mut head = Playhead::new(buf, cut, ratio, sr, skip_secs);
                head.refine(p, 1.0 - soft, vel.clamp(0.0, 1.5));
                // A note nobody gave a seed (an audio clip) draws from its key ([`Voice::seed`]).
                head.scatter(u32::from(key));
                (Source::Sample(head), env)
            }
            PluginKind::DrumPads => {
                // The key picks the pad, not its pitch: the channel's pitch and the pad's tune it.
                let pad = pads::pad_of(key)?;
                let base = pad * pads::STRIDE;
                // (Audio at no rate at all would never move on.)
                let buf = bank.get(p.samples.get(pad)?).filter(|buf| buf.sample_rate > 0 && p.get(base + pads::MUTE) < 0.5)?.clone();
                (group, pan) = (p.get(base + pads::CHOKE) as u8, (pan + p.get(base + pads::PAN)).clamp(-1.0, 1.0));
                let cut = Cut::of_pad(p, base, &buf, vel.clamp(0.0, 1.5));
                let mut head = Playhead::new(buf, cut, key_ratio(ch.pitch + p.get(base + pads::TUNE) + p.get(base + pads::FINE) / 100.0), sr, 0.0);
                // Through four points whatever its pitch: on a frame that is the frame itself.
                head.cubic = true;
                let (attack, decay) = (p.get(base + pads::ATTACK), p.get(base + pads::DECAY));
                let rise = if attack > 0.0 { 1.0 / (attack * sr).max(1.0) } else { 1.0 };
                let fall = if decay < pads::RINGS { (-5.0 / (decay * sr)).exp() } else { 1.0 };
                (Source::Pad(head, 0.0, rise, fall), None)
            }
            PluginKind::Slicer => {
                let (buf, slicing) = crate::slices(p, bank)?;
                let (from, to) = slicing.bounds(buf.frames(), usize::from(key.checked_sub(ROOT_KEY)?))?;
                let fade = p.get(slicer::FADE);
                let cut = Cut { span: (from as f64, to as f64), looped: None, reverse: false, rate: f64::from(buf.sample_rate), gain: 1.0, declick: fade };
                // Held, the slice ends with its note, over the same fade.
                let held = (p.get(slicer::PLAY) >= 0.5).then(|| Env::new(Adsr { attack: 0.0, decay: 0.0, sustain: 1.0, release: fade / 1000.0 }, sr));
                (Source::Sample(Playhead::new(buf.clone(), cut, key_ratio(ch.pitch), sr, 0.0)), held)
            }
            PluginKind::SoundFont => {
                let font = bank.fonts.get(&p.sample)?;
                let mut regions = font.regions(p.get(sf::PRESET).round() as usize, key, (vel.clamp(0.0, 1.0) * 127.0).round() as u8).peekable();
                // One envelope for the note: the first region's, unless the plugin overrides it.
                let own = Env::new(regions.peek()?.envelope, sr);
                let env = if p.get(sf::ENVELOPE) >= 0.5 { adsr(sf::ATTACK, sf::DECAY, sf::SUSTAIN, sf::RELEASE) } else { Some(own) };
                let layer = |r: &Region| {
                    let (left, right) = pan_gains(r.pan);
                    (Playhead::new(font.pool.clone(), Cut::of_region(r), key_ratio(semis - r.root), sr, 0.0), left, right)
                };
                (Source::Font(Spare::boxed(&mut spare.layers, &mut spare.made, std::array::from_fn(|_| regions.next().map(layer)))), env)
            }
            PluginKind::Additive => {
                let partials = Spare::boxed(&mut spare.partials, &mut spare.made, Partials::new(p, note_hz(semis) / sr, sr));
                (Source::Additive(partials), adsr(add::ATTACK, add::DECAY, add::SUSTAIN, add::RELEASE))
            }
            PluginKind::Piano => {
                // The strike rings away by itself; the envelope only lifts the dampers' release.
                let (partials, strike) = Strike::new(p, semis, vel, sr, u32::from(key));
                let env = Env::new(Adsr { attack: 0.001, decay: 0.1, sustain: 1.0, release: p.get(piano::RELEASE) }, sr);
                (Source::Piano(Spare::boxed(&mut spare.partials, &mut spare.made, partials), strike), Some(env))
            }
            PluginKind::Wavetable => {
                (Source::Wavetable(Scanner::new(p, note_hz(semis) / sr, sr)?, None), adsr(wt::ATTACK, wt::DECAY, wt::SUSTAIN, wt::RELEASE))
            }
            PluginKind::Pluck => {
                // The loop is not the line's length long: averaging two neighbours takes half a
                // step off it and the damping filter adds its own delay. The line is cut to the
                // nearest whole length and stepped at the rate that makes up the rest.
                let (period, damp) = (sr / note_hz(semis).max(20.0), 0.1 + p.get(1) * 0.8);
                let lag = damp * 0.5 / (1.0 - damp * 0.5) - 0.5;
                let len = ((period - lag).round() as usize).clamp(2, MAX_LINE);
                // A pitch out of all range leaves no period to divide by: the string then runs as cut.
                let rate = Some((len as f32 + lag) / period).filter(|r| r.is_finite()).map_or(1.0, |r| r.clamp(0.5, 2.0));
                // What it sounds at: `rate` steps a frame round a loop of `len + lag` steps.
                tuned = Some(12.0 * (sr * rate / (len as f32 + lag) / note_hz(semis)).log2()).filter(|t| t.is_finite()).unwrap_or(0.0);
                let mut noise = Noise(u32::from(key) * 7919 + 1);
                let mut line = spare.lines.pop().unwrap_or_else(|| {
                    spare.made += 1;
                    Vec::with_capacity(MAX_LINE)
                });
                line.clear();
                line.extend((0..len).map(|_| noise.next()));
                let env = Env::new(Adsr { attack: 0.0, decay: 1.0, sustain: 1.0, release: 0.08 + p.get(0) * 1.5 }, sr);
                (Source::Pluck { line, idx: 0, feedback: 0.985 + p.get(0) * 0.0145, damp, rate, last: 0.0, phase: 0.0, out: (0.0, 0.0) }, Some(env))
            }
            PluginKind::Fm => (Source::Fm { carrier: 0.0, modulator: 0.0, inc: 0.0, ratio: 0.0, amount: 0.0 }, adsr(2, 3, 4, 5)),
            PluginKind::SuperSaw => {
                let oscs = std::array::from_fn(|i| (Osc::with_phase(i as f32 * 0.137), 0.0));
                (Source::SuperSaw { oscs, filter: (Svf::default(), 0.0, 0.0) }, adsr(3, 4, 5, 6))
            }
            PluginKind::Granular => {
                let sample = bank.get(&p.sample).filter(|sample| sample.frames() > 0)?.clone();
                // The sample plays at its own pitch on the root key; the note's own seed follows ([`Voice::seed`]).
                let grains = Grains::new(p, sample, key_ratio(semis - f32::from(ROOT_KEY)), sr, u32::from(key));
                (Source::Granular(Spare::boxed(&mut spare.grains, &mut spare.made, grains)), adsr(gr::ATTACK, gr::DECAY, gr::SUSTAIN, gr::RELEASE))
            }
            PluginKind::Strings => {
                let env = Env::new(Adsr { attack: p.get(sg::ATTACK), decay: 0.1, sustain: 1.0, release: p.get(sg::RELEASE) }, sr);
                (Source::Strings(Spare::boxed(&mut spare.ensembles, &mut spare.made, Ensemble::new(p, note_hz(semis) / sr, sr))), Some(env))
            }
            PluginKind::ToneGen => {
                // Just enough of an envelope that a note neither starts nor ends on a click.
                let env = Env::new(Adsr { attack: 0.005, decay: 0.1, sustain: 1.0, release: 0.02 }, sr);
                (Source::Tone(Tone::new(p, note_hz(semis) / sr, sr, u32::from(key) * 7919 + 1)), Some(env))
            }
            _ => return None,
        };
        let mut voice = Voice {
            id: 0,
            channel,
            channel_id: ch.id,
            key,
            vel: vel.clamp(0.0, 1.5),
            pan,
            delay,
            counted: delay,
            cut_at_gate: false,
            carried: false,
            gate,
            played: None,
            lane: 0,
            cue: 0,
            onset: false,
            porta_in: None,
            late: false,
            choke: f64::INFINITY,
            env,
            fade: None,
            tuned,
            bend: 0.0,
            rendered: None,
            ratio: 1.0,
            glide: (0, 0.0, 0.0),
            hat,
            group,
            sample_rate: sr,
            src,
            clip: None,
            heard: None,
            sculpt,
            recorded,
            filter_shift: (0.0, 0.0),
            started_pitch: ch.pitch,
            retune: 1.0,
        };
        voice.follow(ch);
        Some(voice)
    }

    /// Takes the note's tone from its channel as that is now: once as the note starts and once
    /// a block from then on, so a parameter that is automated or turned by hand moves a held note.
    /// Oscillators and filters keep their state: the tone moves, nothing restarts.
    /// shortcut: the tone moves in steps of a block and only for the Triple Osc, Bass Line, FM,
    /// SuperSaw, the Wavetable's position, LFO and filter and the String Ensemble's vibrato depth (every other instrument still reads
    /// its parameters as a note starts); ramp inside the block if a sweep is heard to step. The
    /// channel's pitch moves a held note of every built-in synth ([`HeldPitch`]).
    pub fn follow(&mut self, ch: &Channel) {
        const SPREAD: [f32; 7] = [-0.11, -0.063, -0.02, 0.0, 0.02, 0.063, 0.11];
        if HeldPitch::of(ch.plugin.kind) == HeldPitch::Speeds {
            let moved = ch.pitch - self.started_pitch;
            self.retune = if moved.is_finite() { key_ratio(moved.clamp(-MAX_HELD_MOVE, MAX_HELD_MOVE)) } else { 1.0 };
        }
        let heard = Heard::of(ch);
        if heard.is_some() && heard == self.heard {
            return;
        }
        self.heard = heard;
        let (p, sr, vel) = (&ch.plugin, self.sample_rate, self.vel);
        let semis = f32::from(self.key) + ch.pitch;
        // The knobs as the note shifts them.
        let shift = self.filter_shift;
        let (cut, res) = (|i: usize| (p.get(i) + shift.0).clamp(0.0, 1.0), |i: usize| (p.get(i) + shift.1).clamp(0.0, 1.0));
        let low_pass = |cutoff: usize, resonance: usize| (svf_g(cutoff_hz(cut(cutoff)), sr), 2.0 - 1.9 * res(resonance));
        // A filter that is all the way open is left out, unless the note shifts its resonance.
        let open = |cutoff: usize, resonance: usize| cut(cutoff) >= 0.995 && res(resonance) == p.get(resonance).clamp(0.0, 1.0);
        match (&mut self.src, p.kind) {
            (Source::Osc3 { oscs, filter }, PluginKind::TripleOsc) => {
                for (i, (_, wave, inc, level)) in oscs.iter_mut().enumerate() {
                    let base = i * osc3::OSC_STRIDE;
                    *wave = Wave::from_index(p.get(base + osc3::WAVE) as usize);
                    *inc = note_hz(semis + p.get(base + osc3::COARSE) + p.get(base + osc3::FINE) / 100.0) / sr;
                    *level = p.get(base + osc3::LEVEL);
                }
                let (g, k) = low_pass(osc3::CUTOFF, osc3::RESONANCE);
                *filter = (!open(osc3::CUTOFF, osc3::RESONANCE)).then(|| (filter.map_or_else(Svf::default, |f| f.0), g, k));
            }
            (Source::Bass { wave, inc, fall, base, sweep, feedback, drive, driven, level, .. }, PluginKind::BassLine) => {
                // How far over the accent's threshold the note was struck, by the accent's amount.
                let accent = ((vel - bass::ACCENT_FROM) / (1.0 - bass::ACCENT_FROM)).clamp(0.0, 1.0) * p.get(bass::ACCENT);
                *wave = if p.get(bass::WAVE) >= 0.5 { Wave::Square } else { Wave::Saw };
                *inc = note_hz(semis + p.get(bass::TUNE)) / sr;
                // An accented note opens the filter further and closes it sooner.
                *fall = (-5.0 / (p.get(bass::DECAY) * (1.0 - 0.5 * accent) * sr)).exp();
                *base = BASS_CUTOFF.0 * (BASS_CUTOFF.1 / BASS_CUTOFF.0).powf(cut(bass::CUTOFF));
                *sweep = p.get(bass::ENV_MOD) * BASS_SWEEP + accent * ACCENT_SWEEP;
                *feedback = res(bass::RESONANCE) * 3.6 + accent * ACCENT_FEEDBACK;
                *drive = 1.0 + p.get(bass::DRIVE) * 8.0;
                *driven = drive.tanh();
                *level = 0.6 * (1.0 + accent * ACCENT_LEVEL);
            }
            (Source::Wavetable(scanner, filter), PluginKind::Wavetable) => {
                scanner.follow(p, sr);
                let (g, k) = low_pass(wt::CUTOFF, wt::RESONANCE);
                *filter = (!open(wt::CUTOFF, wt::RESONANCE)).then(|| (filter.map_or_else(Default::default, |f| f.0), g, k));
            }
            (Source::Fm { inc, ratio, amount, .. }, PluginKind::Fm) => (*inc, *ratio, *amount) = (note_hz(semis) / sr, p.get(0), p.get(1)),
            (Source::SuperSaw { oscs, filter }, PluginKind::SuperSaw) => {
                let base = note_hz(semis) / sr;
                for ((_, inc), spread) in oscs.iter_mut().zip(SPREAD) {
                    *inc = base * (1.0 + spread * p.get(0) * 0.5);
                }
                (filter.1, filter.2) = low_pass(1, 2);
            }
            (Source::Strings(ensemble), PluginKind::Strings) => ensemble.follow(p),
            (Source::Sample(_), PluginKind::Sampler) => {
                if let Some(sculpt) = &mut self.sculpt {
                    sculpt.follow(p, shift);
                }
            }
            _ => {}
        }
    }

    /// Hands what the voice holds on the heap to `spare`, as it ends: it is silent from here on.
    pub fn reclaim(&mut self, spare: &mut Spare) {
        if let Some(sculpt) = self.sculpt.take() {
            Spare::keep(&mut spare.sculpts, sculpt);
        }
        match std::mem::replace(&mut self.src, Source::Done) {
            Source::Pluck { line, .. } => Spare::keep(&mut spare.lines, line),
            Source::Additive(partials) | Source::Piano(partials, _) => Spare::keep(&mut spare.partials, partials),
            Source::Font(mut layers) => {
                // The font's samples are not kept alive by a voice that has ended.
                layers.fill_with(|| None);
                Spare::keep(&mut spare.layers, layers);
            }
            Source::Granular(mut grains) => {
                grains.end();
                Spare::keep(&mut spare.grains, grains);
            }
            Source::Strings(ensemble) => Spare::keep(&mut spare.ensembles, ensemble),
            _ => {}
        }
    }

    /// Plays as the audio clip asks: at `gain` (linear), with fades of `fades` (in, out) frames,
    /// the fade out reaching silence `fades.2` frames past the clip's end, shaped as `curves` say,
    /// at the ends of a clip that is `age` frames in and has `left` to go (each counted from the
    /// fade `trimmed` frames beyond it), and `reversed` what it would have played of the sample,
    /// backwards: the mirror image of the clip played forwards.
    pub fn shape(&mut self, gain: f32, fades: (f64, f64, f64), curves: (FadeCurve, FadeCurve), (age, left): (f64, f64), trimmed: (f64, f64), reversed: bool) {
        if reversed && let Source::Sample(head) = &mut self.src {
            head.flip(age, left, f64::from(self.ratio));
        }
        self.clip = Some(ClipShape { gain, age: age + trimmed.0, fade_in: fades.0, left: left + trimmed.1, fade_out: fades.1, past: fades.2, curves });
    }

    /// The audio of a frozen track is the sound itself, to the frame: it starts at full level,
    /// without the ramp a note's envelope would put on its first half millisecond.
    pub fn open(&mut self) {
        if let Some(env) = &mut self.env {
            env.open();
        }
    }

    /// Resumes the sampler declick fade and envelopes after the given number of audible frames.
    pub fn resume_sample(&mut self, frames: f64) {
        let frames = frames.max(0.0) as usize;
        if let Source::Sample(head) = &mut self.src {
            head.age = frames as f32;
        }
        if let Some(env) = &mut self.env {
            let mut last = f32::NAN;
            for _ in 0..frames {
                let level = env.next();
                // Settled on its sustain: the rest of the frames change nothing.
                if level == last {
                    break;
                }
                last = level;
            }
        }
        if let Some(sculpt) = &mut self.sculpt {
            sculpt.skip(frames);
        }
    }

    /// An audio clip under a tempo curve: the voice plays `copy`, the clip's own audio made along
    /// the curve, from `secs` into it.
    pub fn play_copy(&mut self, copy: Arc<AudioBuffer>, secs: f64) {
        if let Source::Sample(head) = &mut self.src {
            head.swap(copy, secs);
        }
    }

    /// A tempo change: what the voice counts in frames (its length, its clip's fades) takes `by` times as many.
    pub fn stretch(&mut self, by: f64) {
        self.gate *= by;
        if let Some(c) = &mut self.clip {
            for frames in [&mut c.age, &mut c.fade_in, &mut c.left, &mut c.fade_out, &mut c.past] {
                *frames *= by;
            }
        }
    }

    /// Note-off. `fast` also fades sources that ignore the gate (drums, one-shots) within 5 ms.
    pub fn release(&mut self, fast: bool) {
        self.gate = 0.0;
        if fast {
            self.fade_out(0);
        }
    }

    /// Fades the voice out within 5 ms, from `after` frames into what it has yet to play.
    pub fn fade_out(&mut self, after: usize) {
        if self.fade.is_none() {
            let dec = 1.0 / (0.005 * self.sample_rate);
            // The gain counts down from above 1 and is heard only once it is below.
            self.fade = Some((1.0 + after as f32 * dec, dec));
        }
    }

    /// A hat of the Drum Machine: an open one (`true`), which a closed one (`false`) cuts off.
    pub fn hat(&self) -> Option<bool> {
        self.hat
    }

    /// The choke group of a pad of the Drum Pads; 0 for none, and for every other voice.
    pub fn group(&self) -> u8 {
        self.group
    }

    /// Whether the note has started and is still held at block frame `at`.
    pub fn held_at(&self, at: usize) -> bool {
        self.fade.is_none() && self.delay <= at && self.counted as f64 + self.gate.min(self.choke) > at as f64
    }

    /// The block frame where another note cuts it off (a choke or a fade out), or infinity.
    pub fn cut_at(&self) -> f64 {
        let faded = self.fade.map_or(f64::INFINITY, |(gain, dec)| if dec > 0.0 { f64::from((gain - 1.0).max(0.0) / dec) } else { 0.0 });
        self.counted as f64 + self.choke.min(faded).max(0.0)
    }

    /// Cuts the note off at block frame `at`, with the fade of a fast release; a note that starts
    /// later is left alone.
    pub fn choke(&mut self, at: usize) {
        if at >= self.delay {
            self.choke = self.choke.min(at.saturating_sub(self.counted) as f64);
        }
    }

    /// Whether it started in a block before this one, though its `delay` is 0 as a voice's
    /// starting at this block's first frame is.
    pub fn started_before(&self) -> bool {
        self.carried
    }

    /// The voice has played the block up to block frame `at` (from its first frame, or from
    /// where it had got to): what it is held for and cut off at counts from there.
    pub fn played_to(&mut self, at: usize) {
        self.counted = self.counted.max(at);
    }

    /// A new block starts, `frames` after the last: the voice's frames count from its first, or
    /// from the new block's first.
    pub fn next_block(&mut self, frames: usize) {
        self.carried |= self.delay < frames;
        self.delay -= self.delay.min(frames);
        self.counted = self.delay;
    }

    /// Mono legato: instead of a new note starting at block frame `at`, this one is held for the
    /// new note's `gate`. The glide to the new note's pitch and its filter wait in the renderer
    /// for its frame ([`Voice::glide`], [`Voice::hand_over`]).
    pub fn legato(&mut self, at: usize, gate: f64, played: Option<crate::LiveKey>) {
        self.gate = at.saturating_sub(self.counted) as f64 + gate;
        self.played = played;
    }

    /// Hands the filter over to a legato note this one glides into, as its frame comes: from
    /// now on it is shifted by that note's `shift` (cutoff, resonance).
    pub fn hand_over(&mut self, ch: &Channel, shift: (f32, f32)) {
        if shift != self.filter_shift {
            self.shift_filter(ch, shift.0, shift.1);
        }
    }

    /// Gives the note a seed of its own, for what a source draws at random (the Granular's grains):
    /// the same note of a song then sounds the same in every render. Before its first frame.
    pub fn seed(&mut self, seed: u32) {
        let seed = seed ^ (u32::from(self.key) << 16);
        match &mut self.src {
            Source::Granular(grains) => grains.seed(seed),
            Source::Sample(head) => head.scatter(seed),
            _ => {}
        }
        if let Some(sculpt) = &mut self.sculpt {
            sculpt.seed(seed);
        }
    }

    /// Where the song is as a block starts (`pos` in ticks, moving `tps` ticks a frame at
    /// `tempo`), for what of a note keeps time with it: a sampler's LFO ([`Sculpt::clock`]).
    pub fn clock(&mut self, pos: f64, tps: f64, tempo: f32) {
        if let Some(sculpt) = &mut self.sculpt {
            sculpt.clock(pos, tps, tempo, self.delay);
        }
    }

    /// Shifts the filter of the note's instrument (Sampler, Triple Osc, Bass Line, SuperSaw,
    /// Wavetable) by `cutoff` and `resonance`, fractions of the knobs' travel (-1..1), from now
    /// on; an instrument without a filter takes no notice.
    pub fn shift_filter(&mut self, ch: &Channel, cutoff: f32, resonance: f32) {
        let clean = |x: f32| if x.is_finite() { x.clamp(-1.0, 1.0) } else { 0.0 };
        self.filter_shift = (clean(cutoff), clean(resonance));
        // Read the channel again, now through the shifted knobs.
        self.heard = None;
        self.follow(ch);
    }

    /// Makes the release of the note's amplitude envelope (the instrument's, or the Sampler's own)
    /// `2^(2 × release)` times as long: `release` is -1..1, a quarter to four times
    /// ([`loopcraft_project::Note::release`]). A voice without a release stage takes no notice.
    pub fn stretch_release(&mut self, release: f32) {
        let release = if release.is_finite() { release.clamp(-1.0, 1.0) } else { 0.0 };
        let by = 2f32.powf(2.0 * release);
        if let Some(env) = &mut self.env {
            env.stretch_release(by);
        }
        if let Some(sculpt) = &mut self.sculpt {
            sculpt.stretch_release(by);
        }
    }

    /// The pitch it plays, in semitones (its key and the bend it has, as it sounds).
    pub fn pitch(&self) -> f32 {
        f32::from(self.key) + self.tuned + self.bend
    }

    /// A plucked string's place in its line (steps, with the step under way), the line's length
    /// and the steps once round its loop: how far it goes in a frame is the pitch it plays.
    #[cfg(test)]
    pub fn string(&self) -> Option<(f32, f32, f32)> {
        match &self.src {
            Source::Pluck { line, idx, damp, phase, .. } => {
                Some((*idx as f32 + *phase, line.len() as f32, line.len() as f32 + damp * 0.5 / (1.0 - damp * 0.5) - 0.5))
            }
            _ => None,
        }
    }

    /// The pitch (semitones, as it sounds) a glide to `semis` from its key arrives at ([`Voice::glide`]).
    pub fn reached(&self, semis: f32) -> f32 {
        f32::from(self.key) + self.tuned + semis.clamp(-MAX_BEND, MAX_BEND)
    }

    /// At its first frame, the voice of a portamento note ([`Voice::porta_in`]) starts at `from`
    /// (semitones, as it sounds; none when not finite), as far as the whole keyboard lies from its
    /// key ([`MAX_GLIDE_IN`]), and glides to the pitch it was given.
    pub fn glide_in(&mut self, from: f32) {
        let Some(frames) = self.porta_in.take().filter(|_| from.is_finite()) else { return };
        let to = self.bend;
        self.bend = (from - f32::from(self.key) - self.tuned).clamp(-MAX_GLIDE_IN, MAX_GLIDE_IN);
        self.ratio = key_ratio(self.bend);
        self.glide(self.delay, to, frames);
    }

    /// Whether the voice plays an audio clip.
    pub fn recorded(&self) -> bool {
        self.recorded
    }

    /// Sets the pitch `semis` semitones from the note's own key.
    pub fn tune(&mut self, semis: f32) {
        self.bend = semis.clamp(-MAX_BEND, MAX_BEND);
        self.ratio = key_ratio(self.bend);
    }

    /// Glides the pitch to `semis` semitones from the note's own key over `frames`, starting at
    /// block frame `at`. The pitch moves, the phase never jumps: no click.
    pub fn glide(&mut self, at: usize, semis: f32, frames: f64) {
        let to = semis.clamp(-MAX_BEND, MAX_BEND);
        self.glide = (at.saturating_sub(self.delay), to, (to - self.bend) / frames.max(1.0) as f32);
    }

    /// The next frame at the project's own pitch.
    #[cfg(test)]
    pub fn next(&mut self) -> Option<(f32, f32)> {
        self.next_at(1.0)
    }

    /// The next frame, every note `master` times as fast as its own pitch (the master pitch as
    /// a speed; an audio clip's voice ignores it). At 1 every frame is what it was without one.
    pub fn next_at(&mut self, master: f32) -> Option<(f32, f32)> {
        let out = self.frame_at(master);
        // (A frame that ends the voice is no frame heard, whatever pitch it moved to.)
        if out.is_some() {
            self.rendered = Some(self.bend);
        }
        out
    }

    /// The pitch (semitones, as it sounds) of the last frame it played; before its first, the
    /// pitch it starts at.
    pub fn heard_pitch(&self) -> f32 {
        f32::from(self.key) + self.tuned + self.rendered.unwrap_or(self.bend)
    }

    /// [`Voice::next_at`], but for what it last played.
    fn frame_at(&mut self, master: f32) -> Option<(f32, f32)> {
        let (wait, to, step) = &mut self.glide;
        if *wait > 0 {
            *wait -= 1;
        } else if *step != 0.0 {
            let arrived = (*to - self.bend).abs() <= step.abs();
            let bend = if arrived { *to } else { self.bend + *step };
            if arrived {
                *step = 0.0;
            }
            // (Between where it was, which [`Voice::glide_in`] may have put past [`MAX_BEND`], and where it goes.)
            self.bend = bend;
            self.ratio = key_ratio(bend);
        }
        if self.choke <= 0.0 {
            self.release(true);
        }
        self.choke -= 1.0;
        let mut level = 1.0;
        // Every voice counts its note down, so one without an envelope also knows when it is held.
        let held = self.gate > 0.0;
        if self.cut_at_gate && !held {
            return None;
        }
        self.gate -= 1.0;
        if let Some(env) = &mut self.env {
            if !held {
                env.release();
            }
            level = env.next();
            if env.done() {
                return None;
            }
        }
        let mut ratio = if self.recorded { self.ratio } else { self.ratio * master * self.retune };
        if let Some(sculpt) = &mut self.sculpt {
            if !held {
                sculpt.release();
            }
            ratio *= sculpt.step()?;
        }
        let (mut l, mut r) = self.src.next(self.sample_rate, ratio, level)?;
        if let Some(sculpt) = &mut self.sculpt {
            (l, r) = sculpt.apply((l, r));
        }
        l *= level;
        r *= level;
        if let Some(clip) = &mut self.clip {
            let gain = clip.next();
            l *= gain;
            r *= gain;
        }
        if let Some((gain, dec)) = &mut self.fade {
            *gain -= *dec;
            if *gain <= 0.0 {
                return None;
            }
            l *= gain.min(1.0);
            r *= gain.min(1.0);
        }
        Some((l, r))
    }
}

impl Source {
    /// `bend` is the pitch ratio of a glide (1 = the note's own pitch), `env` the level of the
    /// note's envelope, for a source whose tone follows it (the caller applies it to the output).
    fn next(&mut self, sr: f32, bend: f32, env: f32) -> Option<(f32, f32)> {
        let mono = match self {
            Source::Osc3 { oscs, filter } => {
                let mut x = oscs.iter_mut().map(|(osc, wave, inc, level)| osc.next(*wave, *inc * bend) * *level).sum::<f32>() * 0.4;
                if let Some((svf, g, k)) = filter {
                    x = svf.process(x, *g, *k).0;
                }
                x
            }
            Source::Drum { kind, t, phase, noise, svf, tuned, ratio, decay, tone, snap, drive } => {
                let (time, d, ratio) = (*t, *decay, *ratio * bend);
                *t += 1.0 / sr;
                // The oscillator's phase in cycles, moved on a sample at `hz`.
                let mut turn = |hz: f32| {
                    *phase = fract(*phase + hz * ratio / sr);
                    *phase
                };
                let square = |cycles: f32| if fract(cycles) < 0.5 { 1.0 } else { -1.0 };
                // The filter's coefficient at `hz`: a tangent, worked out again only when `hz` is another.
                let mut svf_g = |hz: f32, sr: f32| match *tuned {
                    Some((at, g)) if at == hz.to_bits() => g,
                    _ => {
                        let g = svf_g(hz, sr);
                        *tuned = Some((hz.to_bits(), g));
                        g
                    }
                };
                // (sample, amplitude-envelope rate): the voice ends once the envelope is inaudible.
                let (x, rate) = match *kind {
                    KICK => {
                        let body = (turn(48.0 + 180.0 * (-time * 38.0).exp()) * TAU).sin() * (-time * 6.0 / d).exp();
                        (body + noise.next() * (-time * 400.0).exp() * 0.4 * *tone, 6.0)
                    }
                    SNARE => {
                        let body = (turn(190.0 + 80.0 * (-time * 40.0).exp()) * TAU).sin() * (-time * 22.0 / d).exp() * 0.6;
                        let snares = svf.process(noise.next(), svf_g(1500.0 + *tone * 3000.0, sr), 1.2).2 * (-time * 16.0 / d).exp() * 1.6 * *snap;
                        (body + snares, 16.0)
                    }
                    CLAP => {
                        let env = if time < 0.03 { (-(time % 0.011) * 300.0).exp() } else { (-(time - 0.03) * 28.0 / d).exp() };
                        (svf.process(noise.next(), svf_g((900.0 + *tone * 600.0) * ratio, sr), 0.7).1 * env * 0.9, 28.0)
                    }
                    CLOSED_HAT | OPEN_HAT => {
                        let rate = if *kind == CLOSED_HAT { 70.0 } else { 9.0 };
                        (svf.process(noise.next(), svf_g((6000.0 + *tone * 4000.0) * ratio, sr), 1.0).2 * (-time * rate / d).exp() * 0.5, rate)
                    }
                    RIMSHOT => {
                        // A short knock on the shell under a click of noise.
                        let knock = (turn(820.0) * TAU).sin() * (-time * 60.0 / d).exp() * 0.7;
                        let click = svf.process(noise.next(), svf_g(2500.0 * ratio, sr), 0.8).1 * (-time * 180.0).exp() * (0.3 + 0.6 * *tone);
                        (knock + click, 60.0)
                    }
                    COWBELL => {
                        // Two square waves a fifth apart through a band-pass: a hard start, then a longer ring.
                        let cycles = turn(270.0);
                        let pair = (square(cycles * 2.0) + square(cycles * 3.0)) * 0.5;
                        let env = 0.7 * (-time * 40.0 / d).exp() + 0.3 * (-time * 9.0 / d).exp();
                        (svf.process(pair, svf_g((2000.0 + *tone * 1500.0) * ratio, sr), 0.7).1 * env * 0.6, 9.0)
                    }
                    CYMBAL => {
                        // A cluster of high square partials and noise, high-passed and left to ring.
                        let cycles = turn(47.0);
                        let metal = CYMBAL_PARTIALS.iter().map(|n| square(cycles * n)).sum::<f32>() / CYMBAL_PARTIALS.len() as f32;
                        let hiss = svf.process(metal * 0.6 + noise.next() * 0.4, svf_g((5000.0 + *tone * 4000.0) * ratio, sr), 1.0).2;
                        (hiss * (-time * 3.5 / d).exp() * 0.6, 3.5)
                    }
                    _ => ((turn(110.0 + 90.0 * (-time * 20.0).exp()) * TAU).sin() * (-time * 7.0 / d).exp(), 7.0),
                };
                if time * rate / d > 8.0 {
                    return None;
                }
                match drive {
                    Some(drive) => (x * (1.0 + *drive * 6.0)).tanh(),
                    None => x,
                }
            }
            Source::Bass { osc, wave, inc, ladder, g, tick, contour, fall, base, sweep, feedback, drive, driven, level } => {
                if *tick == 0 {
                    *g = svf_g(*base * 2f32.powf(*sweep * *contour), sr);
                }
                *tick = (*tick + 1) % BASS_CONTROL;
                *contour *= *fall;
                // Feedback takes level off the pass band: it is made up going in.
                let y = ladder.process(osc.next(*wave, *inc * bend) * 0.5 * (1.0 + 0.5 * *feedback), *g, *feedback);
                (y * *drive).tanh() / *driven * *level
            }
            Source::Done => return None,
            Source::Granular(grains) => return Some(grains.next(bend)),
            Source::Strings(ensemble) => return Some(ensemble.next(bend)),
            Source::Tone(tone) => tone.next(bend),
            Source::Sample(head) => return head.next(bend),
            Source::Pad(head, level, rise, fall) => {
                let (l, r) = head.next(bend)?;
                // Up in a line, then down as a decay falls; once it has died away the hit is over.
                if *rise > 0.0 {
                    *level += *rise;
                    if *level >= 1.0 {
                        (*level, *rise) = (1.0, 0.0);
                    }
                } else {
                    *level *= *fall;
                    if *level < 1e-4 {
                        return None;
                    }
                }
                return Some((l * *level, r * *level));
            }
            Source::Wavetable(scanner, filter) => {
                let (l, r) = scanner.next(bend);
                return Some(match filter {
                    Some(([left, right], g, k)) => (left.process(l, *g, *k).0, right.process(r, *g, *k).0),
                    None => (l, r),
                });
            }
            Source::Additive(partials) => partials.next(bend, env),
            Source::Piano(partials, strike) => strike.next(partials, bend)?,
            Source::Font(layers) => {
                let (mut l, mut r, mut sounding) = (0.0, 0.0, false);
                for layer in layers.iter_mut() {
                    let Some((head, left, right)) = layer else { continue };
                    match head.next(bend) {
                        Some((x, _)) => {
                            // The pool is 16-bit audio: only the fade of a loop seam can leave full scale.
                            let x = x.clamp(-1.0, 1.0);
                            l += x * *left;
                            r += x * *right;
                            sounding = true;
                        }
                        None => *layer = None,
                    }
                }
                return sounding.then_some((l, r));
            }
            Source::Fm { carrier, modulator, inc, ratio, amount } => {
                *modulator = fract(*modulator + *inc * bend * *ratio);
                *carrier = fract(*carrier + *inc * bend);
                ((*carrier * TAU + *amount * (*modulator * TAU).sin()).sin()) * 0.5
            }
            Source::SuperSaw { oscs, filter } => {
                let x = oscs.iter_mut().map(|(osc, inc)| osc.next(Wave::Saw, *inc * bend)).sum::<f32>() * 0.16;
                filter.0.process(x, filter.1, filter.2).0
            }
            Source::Pluck { line, idx, feedback, damp, rate, last, phase, out } => {
                // The string takes `bend` steps a frame; the output is read between its last two.
                // Past [`PLUCK_STEPS`] a frame (a portamento note starting far above its key:
                // [`Voice::glide_in`]) the read place jumps the rest, so a frame's work is bounded.
                let n = line.len();
                *phase += bend * *rate;
                if n > 0 && *phase > PLUCK_STEPS {
                    let skip = (*phase - PLUCK_STEPS).floor();
                    *idx = (*idx + skip as usize % n) % n;
                    *phase -= skip;
                }
                while *phase >= 1.0 {
                    *phase -= 1.0;
                    // (`idx` is inside the line, so the place after it is the next or the first.)
                    let after = if *idx + 1 < n { *idx + 1 } else { (*idx + 1) % n };
                    let cur = line.get(*idx).copied().unwrap_or(0.0);
                    let next = line.get(after).copied().unwrap_or(0.0);
                    *last = ((cur + next) * 0.5) * (1.0 - *damp * 0.5) + *last * (*damp * 0.5);
                    if let Some(s) = line.get_mut(*idx) {
                        *s = *last * *feedback;
                    }
                    *idx = after;
                    *out = (out.1, cur);
                }
                out.0 + (out.1 - out.0) * *phase
            }
        };
        Some((mono, mono))
    }
}
