//! What the sampler makes of a note beyond playing it back: an envelope with a hold and straight
//! lines, a filter with an envelope of its own, an LFO, and a pitch that falls into place. A
//! sampler that asks for none of it has no [`Sculpt`] and plays as it always did, bit for bit.
//!
//! What moves slowly (the LFO, the pitch, the filter's envelope and its coefficients) is worked
//! out every [`CONTROL`] frames; the level the LFO sets is ramped between. The filters are the
//! state-variable and the ladder filter of `loopcraft_dsp`; the envelope's exponential curve is
//! that of [`loopcraft_dsp::Env`], with a hold added.

use std::f32::consts::TAU;

use loopcraft_dsp::{Ladder, Svf, fract, pan_gains, svf_g};
use loopcraft_project::{PPQ, Plugin, PluginKind, sampler as sm};

use crate::{cutoff_hz, key_ratio};

/// Frames between two updates of what moves slowly.
const CONTROL: u8 = 16;
/// The shortest attack, as [`loopcraft_dsp::Env`] has it: a note never starts on a step.
const MIN_ATTACK: f32 = 0.0005;
/// The ladder filter rounds its input off: it is fed at half level and made up after.
const LADDER_DRIVE: f32 = 0.5;

/// A number in 0..1 drawn from `seed`: the same for the same seed, unlike for the next.
pub(crate) fn drawn(seed: u32) -> f32 {
    let mut x = seed.wrapping_mul(0x9E37_79B9) ^ 0x85EB_CA6B;
    x ^= x >> 16;
    x = x.wrapping_mul(0x7FEB_352D);
    x ^= x >> 15;
    x = x.wrapping_mul(0x846C_A68B);
    x ^= x >> 16;
    (x >> 8) as f32 / (1u32 << 24) as f32
}

/// Whether the pitch envelope of the sampler `p` moves its notes.
fn bends(p: &Plugin) -> bool {
    p.get(sm::PITCH_ENV) != 0.0 && p.get(sm::PITCH_DECAY) > 0.0
}

/// Whether its LFO moves their pitch.
fn sways(p: &Plugin) -> bool {
    p.get(sm::LFO_PITCH) > 0.0
}

/// Whether `p` is a sampler whose pitch moves as a note plays: how far through the sample the note
/// is then depends on when it started.
pub fn pitch_moves(p: &Plugin) -> bool {
    p.kind == PluginKind::Sampler && (bends(p) || sways(p))
}

#[derive(Clone, Copy, PartialEq)]
enum Stage {
    Attack,
    Hold,
    Decay,
    Release,
    Done,
}

/// An envelope: attack, hold, decay to the sustain level, release; the decay and the release
/// exponential (as [`loopcraft_dsp::Env`]'s) or straight lines that arrive on time.
#[derive(Clone, Copy)]
pub(crate) struct Stages {
    stage: Stage,
    level: f32,
    attack: f32,
    /// Frames left of the hold.
    hold: f32,
    /// What is kept a frame (exponential) or taken off a frame (linear).
    decay: f32,
    sustain: f32,
    /// What is kept a frame (exponential) or the frames it takes (linear), and what a frame takes off then.
    release: f32,
    fall: f32,
    linear: bool,
}

impl Stages {
    /// The attack, hold, decay and release in seconds; `rate` is the frames a second.
    pub fn new([attack, hold, decay, release]: [f32; 4], sustain: f32, linear: bool, rate: f32) -> Self {
        let sustain = sustain.clamp(0.0, 1.0);
        let by = |secs: f32| {
            let frames = secs.max(0.001) * rate;
            if linear { frames } else { (-5.0 / frames).exp() }
        };
        Stages {
            stage: Stage::Attack,
            level: 0.0,
            attack: 1.0 / (attack.max(MIN_ATTACK) * rate),
            hold: hold.max(0.0) * rate,
            decay: if linear { (1.0 - sustain) / by(decay) } else { by(decay) },
            sustain,
            release: by(release),
            fall: 0.0,
            linear,
        }
    }

    /// Makes the release `by` times as long; a `by` that is not a positive number leaves it.
    pub fn stretch_release(&mut self, by: f32) {
        if by.is_finite() && by > 0.0 {
            self.release = if self.linear { self.release * by } else { self.release.powf(by.recip()) };
        }
    }

    pub fn release(&mut self) {
        if !matches!(self.stage, Stage::Release | Stage::Done) {
            self.stage = Stage::Release;
            self.fall = self.level / self.release.max(1.0);
        }
    }

    pub fn done(&self) -> bool {
        self.stage == Stage::Done
    }

    /// Moves `frames` on while held, stopping once the level has settled on the sustain.
    pub fn skip(&mut self, frames: usize) {
        for _ in 0..frames {
            if !matches!(self.stage, Stage::Attack | Stage::Hold | Stage::Decay) || (self.stage == Stage::Decay && self.level == self.sustain) {
                break;
            }
            self.next();
        }
    }

    pub fn next(&mut self) -> f32 {
        match self.stage {
            Stage::Attack => {
                self.level += self.attack;
                if self.level >= 1.0 {
                    self.level = 1.0;
                    self.stage = Stage::Hold;
                }
            }
            Stage::Hold => {
                self.hold -= 1.0;
                if self.hold <= 0.0 {
                    self.stage = Stage::Decay;
                }
            }
            Stage::Decay if self.linear => self.level = (self.level - self.decay).max(self.sustain),
            Stage::Decay => self.level = self.sustain + (self.level - self.sustain) * self.decay,
            Stage::Release => {
                self.level = if self.linear { self.level - self.fall } else { self.level * self.release };
                if self.level < 1e-4 {
                    self.level = 0.0;
                    self.stage = Stage::Done;
                }
            }
            Stage::Done => {}
        }
        self.level
    }
}

/// The filter: one of each kind a side, of which the chosen one runs.
#[derive(Clone, Copy)]
struct Filter {
    /// [`sm::FILTER`]: 1 low-pass, 2 the ladder, 3 high-pass, 4 band-pass, 5 notch.
    mode: u8,
    svf: [Svf; 2],
    ladder: [Ladder; 2],
    env: Stages,
    /// The cutoff the knob sets (0..1), the octaves the key and the velocity move it for good,
    /// and the octaves the envelope and the LFO move it at their peaks.
    cutoff: f32,
    fixed: f32,
    amount: f32,
    lfo: f32,
    resonance: f32,
    /// The filter's coefficient where it is now, and the state-variable filter's three made of it.
    g: f32,
    coefs: [f32; 3],
}

impl Filter {
    /// What the state-variable filter damps by (2 = no resonance).
    fn k(&self) -> f32 {
        2.0 - 1.9 * self.resonance
    }

    fn tune(&mut self, lfo: f32, sr: f32) {
        let octaves = self.fixed + self.amount * self.env.next() + self.lfo * lfo;
        self.g = svf_g(cutoff_hz(self.cutoff) * 2f32.powf(octaves.clamp(-12.0, 12.0)), sr);
        self.coefs = Svf::coefs(self.g, self.k());
    }

    fn run(&mut self, side: usize, x: f32) -> f32 {
        let k = self.k();
        let (Some(svf), Some(ladder)) = (self.svf.get_mut(side), self.ladder.get_mut(side)) else { return x };
        if self.mode == 2 {
            // Feedback takes level off the pass band: it is made up going in.
            let feedback = 3.6 * self.resonance;
            return ladder.process(x * LADDER_DRIVE * (1.0 + 0.5 * feedback), self.g, feedback) / LADDER_DRIVE;
        }
        let (low, band, high) = svf.step(x, k, self.coefs);
        match self.mode {
            1 => low,
            3 => high,
            // At its centre the band comes through at the level it went in.
            4 => band * k,
            _ => low + high,
        }
    }
}

struct Lfo {
    shape: u8,
    phase: f32,
    /// Cycles a frame; for a synced one, the beats a cycle takes (0 = `hz` says).
    inc: f32,
    beats: f32,
    hz: f32,
    /// Whether the cycle runs with the song, and whether it has been told where the song is.
    free: bool,
    placed: bool,
    /// Which cycle this is and whose it is: what the random shape draws its level from.
    cycle: u32,
    seed: u32,
    /// Frames before it sets in and frames it fades in over.
    wait: f32,
    fade: f32,
    /// Semitones, and shares of the level and of the way to a side, at its peak.
    pitch: f32,
    volume: f32,
    pan: f32,
}

impl Lfo {
    /// How far the LFO has set in `age` frames into the note (0..1), and by that, where the cycle is now (-1..1).
    fn value(&self, age: f32) -> (f32, f32) {
        let depth = if self.fade > 0.0 { ((age - self.wait) / self.fade).clamp(0.0, 1.0) } else { f32::from(u8::from(age >= self.wait)) };
        let x = self.phase;
        let wave = match self.shape {
            0 => (x * TAU).sin(),
            // From nothing up, as the sine.
            1 => 1.0 - 4.0 * (fract(x + 0.25) - 0.5).abs(),
            2 => 1.0 - 2.0 * x,
            3 => f32::from(i8::from(x < 0.5) * 2 - 1),
            _ => drawn(self.seed ^ self.cycle.wrapping_mul(0x0100_0193)) * 2.0 - 1.0,
        };
        (depth, depth * wave)
    }

    fn advance(&mut self, frames: f32) {
        let on = self.phase + self.inc * frames;
        self.cycle = self.cycle.wrapping_add(on as u32);
        self.phase = on.fract();
    }
}

/// What shapes one note of a sampler.
pub(crate) struct Sculpt {
    /// The note's envelope, where the voice's own cannot do it (a hold, straight lines).
    amp: Option<Stages>,
    filter: Option<Filter>,
    lfo: Option<Lfo>,
    /// Semitones the note starts off its pitch and the frames it takes to arrive.
    bend: f32,
    bend_frames: f32,
    /// A one-shot: nothing here ends with its note.
    one_shot: bool,
    sr: f32,
    age: f32,
    tick: u8,
    /// The pitch as a ratio, and the semitones it was made of.
    ratio: f32,
    semis: f32,
    /// The level a side as the LFO has it, and what a frame adds to it.
    gain: [f32; 2],
    slope: [f32; 2],
    level: f32,
}

impl Sculpt {
    /// What `p` asks for of a note `semis` semitones up the keys at `vel` (0..1) that ignores its
    /// end (`one_shot`), or `None` when it asks for nothing: the plain sampler.
    pub fn of(p: &Plugin, semis: f32, vel: f32, one_shot: bool, sr: f32) -> Option<Sculpt> {
        let g = |index: usize| p.get(index);
        let linear = g(sm::CURVE) >= 0.5;
        let amp = (!one_shot && (g(sm::HOLD) > 0.0 || linear))
            .then(|| Stages::new([g(sm::ATTACK), g(sm::HOLD), g(sm::DECAY), g(sm::RELEASE)], g(sm::SUSTAIN), linear, sr));
        let mode = g(sm::FILTER) as u8;
        let filter = (mode > 0).then(|| Filter {
            mode,
            svf: Default::default(),
            ladder: Default::default(),
            env: Stages::new([g(sm::FILTER_ATTACK), 0.0, g(sm::FILTER_DECAY), g(sm::FILTER_RELEASE)], g(sm::FILTER_SUSTAIN), false, sr / f32::from(CONTROL)),
            cutoff: g(sm::CUTOFF),
            fixed: g(sm::KEY_TRACK) * (semis - g(sm::ROOT)) / 12.0 - g(sm::VEL_CUTOFF) * sm::VEL_OCTAVES * (1.0 - vel),
            amount: g(sm::FILTER_ENV),
            lfo: g(sm::LFO_CUTOFF),
            resonance: g(sm::RESONANCE),
            g: 0.0,
            coefs: [0.0; 3],
        });
        let swept = filter.is_some() && g(sm::LFO_CUTOFF) > 0.0;
        let lfo = (swept || sways(p) || g(sm::LFO_VOLUME) > 0.0 || g(sm::LFO_PAN) > 0.0).then(|| Lfo {
            shape: g(sm::LFO_SHAPE) as u8,
            phase: 0.0,
            inc: g(sm::LFO_RATE) / sr,
            beats: sm::LFO_BEATS.get(g(sm::LFO_SYNC) as usize).copied().unwrap_or(0.0),
            hz: g(sm::LFO_RATE),
            free: g(sm::LFO_RUN) >= 0.5,
            placed: false,
            cycle: 0,
            seed: 0,
            wait: g(sm::LFO_DELAY) * sr,
            fade: g(sm::LFO_FADE) * sr,
            pitch: g(sm::LFO_PITCH),
            volume: g(sm::LFO_VOLUME),
            pan: g(sm::LFO_PAN),
        });
        (amp.is_some() || filter.is_some() || lfo.is_some() || bends(p)).then(|| Sculpt {
            amp,
            filter,
            lfo,
            bend: g(sm::PITCH_ENV),
            bend_frames: g(sm::PITCH_DECAY) * sr,
            one_shot,
            sr,
            age: 0.0,
            tick: 0,
            ratio: 1.0,
            semis: 0.0,
            gain: [1.0; 2],
            slope: [0.0; 2],
            level: 1.0,
        })
    }

    /// Whether the note's envelope is made here, so the voice makes none.
    pub fn enveloped(&self) -> bool {
        self.amp.is_some()
    }

    /// The channel's parameters as they are now, for what a held note follows: the filter's
    /// cutoff and resonance (each shifted by the note's own `shift`), sweeps, and the LFO's depths.
    pub fn follow(&mut self, p: &Plugin, shift: (f32, f32)) {
        if let Some(f) = &mut self.filter {
            let (cutoff, resonance) = ((p.get(sm::CUTOFF) + shift.0).clamp(0.0, 1.0), (p.get(sm::RESONANCE) + shift.1).clamp(0.0, 1.0));
            (f.cutoff, f.resonance, f.amount, f.lfo) = (cutoff, resonance, p.get(sm::FILTER_ENV), p.get(sm::LFO_CUTOFF));
        }
        if let Some(lfo) = &mut self.lfo {
            (lfo.pitch, lfo.volume, lfo.pan) = (p.get(sm::LFO_PITCH), p.get(sm::LFO_VOLUME), p.get(sm::LFO_PAN));
        }
    }

    /// Whose note this is, for the random shape: its own levels, unless the cycle runs with the
    /// song, where every note has the song's.
    pub fn seed(&mut self, seed: u32) {
        if let Some(lfo) = self.lfo.as_mut().filter(|lfo| !lfo.free) {
            lfo.seed = seed;
        }
    }

    /// Where the song is as a block starts (`pos` in ticks, moving `tps` ticks a frame at `tempo`),
    /// for a note that starts `wait` frames into it: a synced LFO takes its rate from the tempo,
    /// and one that runs with the song takes its place in the cycle from the song, once, as the
    /// note starts. So the same note of a song has the same sweep in every render.
    /// Makes the release of the amplitude envelope `by` times as long ([`Stages::stretch_release`]).
    pub fn stretch_release(&mut self, by: f32) {
        if let Some(amp) = &mut self.amp {
            amp.stretch_release(by);
        }
    }

    /// shortcut: the place is worked out with the tempo as it is when the note starts; walk the
    /// tempo curve if a free LFO in Hz is heard to differ between passes under tempo automation.
    pub fn clock(&mut self, pos: f64, tps: f64, tempo: f32, wait: usize) {
        let Some(lfo) = &mut self.lfo else { return };
        if lfo.beats > 0.0 {
            lfo.inc = tempo / 60.0 / lfo.beats / self.sr;
        }
        if lfo.free && !lfo.placed && tps > 0.0 {
            let ticks = (pos + wait as f64 * tps).max(0.0);
            let cycles = if lfo.beats > 0.0 { ticks / (f64::from(lfo.beats) * f64::from(PPQ)) } else { ticks / tps / f64::from(self.sr) * f64::from(lfo.hz) };
            (lfo.cycle, lfo.phase) = (cycles as u32, cycles.fract() as f32);
        }
        lfo.placed = true;
    }

    /// Runs the amplitude envelope `frames` on ([`Stages::skip`]).
    pub fn skip(&mut self, frames: usize) {
        if let Some(amp) = &mut self.amp {
            amp.skip(frames);
        }
    }

    /// The note's end.
    pub fn release(&mut self) {
        if self.one_shot {
            return;
        }
        if let Some(amp) = &mut self.amp {
            amp.release();
        }
        if let Some(filter) = &mut self.filter {
            filter.env.release();
        }
    }

    /// Moves a frame on. The pitch to play it at, as a ratio; `None` once the envelope has ended.
    pub fn step(&mut self) -> Option<f32> {
        if let Some(amp) = &mut self.amp {
            self.level = amp.next();
            if amp.done() {
                return None;
            }
        }
        if self.tick == 0 {
            self.control();
        }
        self.tick = (self.tick + 1) % CONTROL;
        self.age += 1.0;
        Some(self.ratio)
    }

    /// What moves slowly, where it is now.
    fn control(&mut self) {
        let (mut wave, mut semis, mut gains) = (0.0, 0.0, [1.0; 2]);
        if let Some(lfo) = &mut self.lfo {
            let depth;
            (depth, wave) = lfo.value(self.age);
            lfo.advance(f32::from(CONTROL));
            semis = wave * lfo.pitch;
            // The level swings down from full and back.
            let level = 1.0 - lfo.volume * 0.5 * (depth - wave);
            let (l, r) = pan_gains(wave * lfo.pan);
            gains = [l * level, r * level];
        }
        for ((gain, slope), to) in self.gain.iter_mut().zip(&mut self.slope).zip(gains) {
            // A note starts where the level is; from then on the level is led to where it goes.
            if self.age == 0.0 {
                *gain = to;
            }
            *slope = (to - *gain) / f32::from(CONTROL);
        }
        if self.bend != 0.0 && self.age < self.bend_frames {
            semis += self.bend * (1.0 - self.age / self.bend_frames);
        }
        if semis != self.semis {
            (self.semis, self.ratio) = (semis, key_ratio(semis));
        }
        if let Some(filter) = &mut self.filter {
            filter.tune(wave, self.sr);
        }
    }

    /// What the frame `(l, r)` of the sample becomes.
    pub fn apply(&mut self, (mut l, mut r): (f32, f32)) -> (f32, f32) {
        if let Some(filter) = &mut self.filter {
            (l, r) = (filter.run(0, l), filter.run(1, r));
        }
        let [left, right] = self.gain;
        for (gain, slope) in self.gain.iter_mut().zip(self.slope) {
            *gain += slope;
        }
        (l * left * self.level, r * right * self.level)
    }
}
