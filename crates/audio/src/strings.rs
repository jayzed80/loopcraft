//! The voices of the String Ensemble and of Noise & Tone.
//!
//! A string machine divides one oscillator down for every octave, so its ranks stay in step: here
//! the 4' rank runs at exactly twice the 8' one, each a saw or (two saws half a cycle apart) a
//! pulse. Two fixed resonances stand for the body of an instrument, and the ensemble is the
//! classic three delay lines swept a third of a cycle apart by a slow and a fast LFO together,
//! which turns one oscillator into a section. The test instrument's pink noise is white noise
//! through Paul Kellett's filter (his "refined" one, published into the public domain).

use std::f32::consts::TAU;

use loopcraft_dsp::{Noise, Osc, Svf, Wave, db_to_gain, fract, fract_from, svf_g};
use loopcraft_project::{Plugin, strings as sg, tone_gen as tg};

/// The samples the ensemble's delay holds: its longest sweep at the highest sample rate.
const LINE: usize = 4096;
/// The ensemble's delay at rest and how far the slow and the fast LFO swing it, in seconds, then their rates in Hz.
const DELAY: (f32, f32, f32) = (0.005, 0.0015, 0.0002);
const SWEEPS: (f32, f32) = (0.6, 6.0);
/// The body's two resonances in Hz, and what the delays let through at the top.
const BODY_HZ: [f32; 2] = [520.0, 1650.0];
const BRIGHT_HZ: f32 = 7000.0;
/// How narrow the body's resonances are (the filter's `k`).
const BODY_K: f32 = 0.5;

/// A sine and its cosine, turned by a fixed angle a frame: an LFO without a sine a frame.
#[derive(Clone, Copy)]
struct Turn {
    cos: f32,
    sin: f32,
    by: (f32, f32),
}

impl Turn {
    fn new(hz: f32, sr: f32) -> Self {
        let (sin, cos) = (TAU * hz / sr).sin_cos();
        Turn { cos: 1.0, sin: 0.0, by: (cos, sin) }
    }

    /// Moves on a frame.
    fn step(&mut self) {
        let (cos, sin) = (self.cos * self.by.0 - self.sin * self.by.1, self.sin * self.by.0 + self.cos * self.by.1);
        // Rounding would let the pair grow or shrink over minutes: pulled back to length one.
        let keep = 1.5 - 0.5 * (cos * cos + sin * sin);
        (self.cos, self.sin) = (cos * keep, sin * keep);
    }

    /// The sine as it is and one and two thirds of a cycle ahead: one for each of the three delays.
    fn thirds(&self) -> [f32; 3] {
        const THIRD: (f32, f32) = (-0.5, 0.866_025_4);
        [self.sin, self.sin * THIRD.0 + self.cos * THIRD.1, self.sin * THIRD.0 - self.cos * THIRD.1]
    }
}

pub(crate) struct Ensemble {
    /// The 8' rank's two saws half a cycle apart, then the 4' rank's.
    oscs: [Osc; 4],
    inc: f32,
    shape: f32,
    octave: f32,
    vibrato: Turn,
    /// How far the vibrato bends the pitch either way, as a share of it.
    bend: f32,
    body: [Svf; 2],
    /// The coefficients of the body's two resonances ([`Svf::coefs`] at [`BODY_K`]).
    tuned: [[f32; 3]; 2],
    resonance: f32,
    /// The ensemble: its delay, where the next sample goes, the two LFOs and its depth.
    line: [f32; LINE],
    at: usize,
    slow: Turn,
    fast: Turn,
    depth: f32,
    sr: f32,
    /// The top taken off what the delays play, per side.
    bright: f32,
    dulled: [f32; 2],
}

impl Ensemble {
    /// A note whose 8' rank moves `inc` cycles a frame.
    pub fn new(p: &Plugin, inc: f32, sr: f32) -> Self {
        Ensemble {
            oscs: [Osc::default(), Osc::with_phase(0.5), Osc::default(), Osc::with_phase(0.5)],
            inc,
            shape: p.get(sg::SHAPE),
            octave: p.get(sg::OCTAVE),
            vibrato: Turn::new(p.get(sg::VIBRATO_RATE), sr),
            bend: 2f32.powf(p.get(sg::VIBRATO) / 1200.0) - 1.0,
            body: Default::default(),
            tuned: BODY_HZ.map(|hz| Svf::coefs(svf_g(hz, sr), BODY_K)),
            resonance: p.get(sg::BODY),
            line: [0.0; LINE],
            at: 0,
            slow: Turn::new(SWEEPS.0, sr),
            fast: Turn::new(SWEEPS.1, sr),
            depth: p.get(sg::ENSEMBLE),
            sr,
            bright: 1.0 - (-TAU * BRIGHT_HZ / sr).exp(),
            dulled: [0.0; 2],
        }
    }

    /// Takes the vibrato's depth from the instrument as it is now, so the modulation moves a held note.
    pub fn follow(&mut self, p: &Plugin) {
        self.bend = 2f32.powf(p.get(sg::VIBRATO) / 1200.0) - 1.0;
    }

    /// The sample `back` samples before the one just written, read between two.
    fn tap(&self, back: f32) -> f32 {
        let back = back.clamp(1.0, (LINE - 2) as f32);
        let whole = back as usize;
        let part = fract_from(back, whole);
        let read = |back: usize| self.line.get((self.at + LINE - back) % LINE).copied().unwrap_or(0.0);
        read(whole) + (read(whole + 1) - read(whole)) * part
    }

    /// The next frame; `bend` is the pitch ratio of a glide.
    pub fn next(&mut self, bend: f32) -> (f32, f32) {
        self.vibrato.step();
        let inc = self.inc * bend * (1.0 + self.bend * self.vibrato.sin);
        let [a, b, c, d] = &mut self.oscs;
        let shape = self.shape;
        // A saw, and the pulse that it and the saw half a cycle behind it make.
        let rank = |saw: &mut Osc, late: &mut Osc, inc: f32| {
            let (saw, late) = (saw.next(Wave::Saw, inc), late.next(Wave::Saw, inc));
            saw * (1.0 - shape) + (saw - late) * shape
        };
        let x = (rank(a, b, inc) + rank(c, d, inc * 2.0) * self.octave) / (1.0 + self.octave) * 0.45;
        // The body: two resonances on top of the plain tone.
        let k = BODY_K;
        let rings = self.body.iter_mut().zip(self.tuned).zip([1.0, 0.6]).map(|((band, coefs), level)| band.step(x, k, coefs).1 * k * level).sum::<f32>();
        let x = x + rings * self.resonance;
        if self.depth <= 0.0 {
            return (x.clamp(-1.0, 1.0), x.clamp(-1.0, 1.0));
        }
        if let Some(slot) = self.line.get_mut(self.at) {
            *slot = if x.is_finite() { x } else { 0.0 };
        }
        self.slow.step();
        self.fast.step();
        let (slow, fast) = (self.slow.thirds(), self.fast.thirds());
        let taps: [f32; 3] = std::array::from_fn(|n| self.tap((DELAY.0 + self.depth * (DELAY.1 * slow[n] + DELAY.2 * fast[n])) * self.sr));
        self.at = (self.at + 1) % LINE;
        // The first delay to the left, the third to the right, the second to both.
        let wet = [taps[0] * 0.6 + taps[1] * 0.4, taps[2] * 0.6 + taps[1] * 0.4];
        let (dry, share) = (x * (1.0 - 0.6 * self.depth), 0.6 * self.depth);
        let mut out = [0.0; 2];
        for ((out, wet), dulled) in out.iter_mut().zip(wet).zip(&mut self.dulled) {
            *dulled += (wet - *dulled) * self.bright;
            if !dulled.is_finite() {
                *dulled = 0.0;
            }
            *out = (dry + *dulled * share).clamp(-1.0, 1.0);
        }
        (out[0], out[1])
    }
}

const SINE: usize = 3;
const SWEEP: usize = 4;
/// Where a sweep starts, and how many times that it ends: 20 Hz to 20 kHz.
const SWEEP_FROM: (f32, f32) = (20.0, 1000.0);

/// The test instrument: noise of three colours, a sine at the key and a sine sweep. Pink and
/// brown noise are levelled to leave room for their peaks, so they carry less power than the white.
pub(crate) struct Tone {
    signal: usize,
    level: f32,
    noise: Noise,
    /// The memory of the pink filter, and of the brown noise's sum.
    pink: [f32; 7],
    brown: f32,
    /// The sine's phase and what the key moves it by a frame, in cycles.
    phase: f32,
    inc: f32,
    /// How far through its sweep it is (0..1), and how much of it a frame is.
    swept: f32,
    pace: f32,
    sr: f32,
}

impl Tone {
    /// A note whose sine moves `inc` cycles a frame.
    pub fn new(p: &Plugin, inc: f32, sr: f32, seed: u32) -> Self {
        Tone {
            signal: p.get(tg::SIGNAL) as usize,
            level: db_to_gain(p.get(tg::LEVEL)),
            noise: Noise(seed | 1),
            pink: [0.0; 7],
            brown: 0.0,
            phase: 0.0,
            inc,
            swept: 0.0,
            pace: 1.0 / (p.get(tg::SWEEP) * sr).max(1.0),
            sr,
        }
    }

    /// The next sample; `bend` is the pitch ratio of a glide, which noise has no use for.
    pub fn next(&mut self, bend: f32) -> f32 {
        let x = match self.signal {
            0 => self.noise.next(),
            1 => {
                let (white, b) = (self.noise.next(), &mut self.pink);
                b[0] = 0.998_86 * b[0] + white * 0.055_517_9;
                b[1] = 0.993_320 * b[1] + white * 0.075_075_9;
                b[2] = 0.969_00 * b[2] + white * 0.153_852;
                b[3] = 0.866_50 * b[3] + white * 0.310_485_6;
                b[4] = 0.550_00 * b[4] + white * 0.532_952_2;
                b[5] = -0.761_6 * b[5] - white * 0.016_898;
                let pink = b.iter().sum::<f32>() + white * 0.536_2;
                b[6] = white * 0.115_926;
                pink * 0.11
            }
            2 => {
                // A sum of white noise that leaks, so that it stays around nothing: 6 dB an octave down from a few Hz up.
                self.brown = self.brown * 0.999 + self.noise.next() * 0.015;
                self.brown
            }
            SINE | SWEEP => {
                let hz = if self.signal == SWEEP {
                    self.swept = fract(self.swept + self.pace);
                    SWEEP_FROM.0 * SWEEP_FROM.1.powf(self.swept) / self.sr
                } else {
                    self.inc
                };
                self.phase = fract(self.phase + (hz * bend).clamp(0.0, 0.5));
                (self.phase * TAU).sin()
            }
            _ => 0.0,
        };
        if x.is_finite() { (x * self.level).clamp(-1.0, 1.0) } else { 0.0 }
    }
}
