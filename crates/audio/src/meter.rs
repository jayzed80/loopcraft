//! The Maximizer, the Peak Controller, the Loudness Meter and the Tuner: what measures the sound,
//! and the limiter and the controller that act on a measurement.
//!
//! Loudness is measured as ITU-R BS.1770-4 says (`loopcraft_dsp::loudness` holds the
//! K-weighting, shared with the audio editor): both sides through the weighting, their mean
//! squares summed over blocks of 400 ms that start every 100 ms, and for the integrated figure the
//! blocks under -70 LUFS and those more than 10 LU under the mean of the rest left out (here
//! counted into bins of a tenth of an LU, so a running song costs no memory). True peak is the highest sample
//! of the sound at four times the rate, read through the interpolating filter Annex 2 gives, and
//! never less than the highest sample itself. The
//! Tuner finds the period by the YIN difference function (de Cheveigné and Kawahara, "YIN, a
//! fundamental frequency estimator for speech and music", JASA 111, 2002) on a copy thinned to
//! about 11 kHz, a few lags a frame so that no block pays for a whole measurement.

use std::collections::VecDeque;
use std::f32::consts::PI;

use loopcraft_dsp::loudness::{GATE, Section, k_weighting, lufs};
use loopcraft_dsp::{db_to_gain, gain_to_db, settle};
use loopcraft_project::{Plugin, loudness as ld, maximizer as mx, peak_controller as pk, tuner as tn};

use crate::more::Ctx;

const TAPS: usize = 12;
const PHASES: usize = 4;

/// The peak of one side between its samples: the last [`TAPS`] samples, and the weights that
/// read them at each quarter of a sample in their middle.
pub(crate) struct TruePeak {
    weights: [[f32; TAPS]; PHASES],
    recent: [f32; TAPS],
    at: usize,
}

impl Default for TruePeak {
    fn default() -> Self {
        // A sinc under a Hann window half the taps wide either way, read between the two samples
        // in the middle; each quarter's weights add up to one, so a steady level reads as it is.
        let half = (TAPS / 2) as f32;
        let weight = |phase: usize, tap: usize| {
            let t = tap as f32 - (half - 1.0) - phase as f32 / PHASES as f32;
            let sinc = if t.abs() < 1e-6 { 1.0 } else { (PI * t).sin() / (PI * t) };
            if t.abs() < half { sinc * (0.5 + 0.5 * (PI * t / half).cos()) } else { 0.0 }
        };
        let weights = std::array::from_fn(|phase| {
            let raw: [f32; TAPS] = std::array::from_fn(|tap| weight(phase, tap));
            let sum = raw.iter().sum::<f32>();
            raw.map(|w| w / sum)
        });
        TruePeak { weights, recent: [0.0; TAPS], at: 0 }
    }
}

impl TruePeak {
    /// Takes in a sample and answers with the peak around the sample half the taps back.
    pub fn push(&mut self, x: f32) -> f32 {
        if let Some(s) = self.recent.get_mut(self.at) {
            *s = if x.is_finite() { x } else { 0.0 };
        }
        self.at = (self.at + 1) % TAPS;
        let oldest_first = || self.recent.iter().cycle().skip(self.at);
        self.weights.iter().map(|phase| phase.iter().zip(oldest_first()).map(|(w, x)| w * x).sum::<f32>().abs()).fold(0.0, f32::max)
    }
}

/// The interpolating filter of ITU-R BS.1770-5, Annex 2 (order 48, four phases of twelve taps),
/// in 8192ths, which every coefficient there is a whole number of: each row reads the sound at
/// one point between the sixth and seventh newest samples. Each row reversed is another row, so
/// the four readings are the same whichever end the taps count from.
const ANNEX_2: [[i16; TAPS]; PHASES] = [
    [14, 90, -161, 272, -487, 1125, 7964, -838, 390, -218, 122, -68],
    [-239, 240, -424, 730, -1364, 3810, 6388, -1641, 832, -477, 271, -155],
    [-155, 271, -477, 832, -1641, 6388, 3810, -1364, 730, -424, 240, -239],
    [-68, 122, -218, 390, -838, 7964, 1125, -487, 272, -161, 90, 14],
];

/// The true peak of one side between its samples, as the Loudness Meter reads it: the last
/// [`TAPS`] samples, read through [`ANNEX_2`] between the sixth and seventh newest. None of the four
/// phases falls on a sample, so the meter also counts each sample as it arrives
/// ([`Loudness::process`]). (The Maximizer reads its input through [`TruePeak`].)
#[derive(Default)]
pub(crate) struct MeterPeak {
    recent: [f32; TAPS],
    at: usize,
}

impl MeterPeak {
    /// Takes in a sample and answers with the peak around the sample half the taps back.
    pub fn push(&mut self, x: f32) -> f32 {
        if let Some(s) = self.recent.get_mut(self.at) {
            *s = if x.is_finite() { x } else { 0.0 };
        }
        self.at = (self.at + 1) % TAPS;
        let oldest_first = || self.recent.iter().cycle().skip(self.at);
        ANNEX_2.iter().map(|phase| phase.iter().zip(oldest_first()).map(|(w, x)| f32::from(*w) * x).sum::<f32>().abs() / 8192.0).fold(0.0, f32::max)
    }
}

/// The longest the Maximizer looks ahead, in seconds (the top of its parameter), and the fewest
/// samples when it does at all: the interpolator's six, and a few to glide over.
const MAX_AHEAD_SECS: f32 = 0.02;
const MIN_AHEAD: usize = 8;
/// The samples the gain's glide is shorter than the look-ahead: a peak between the samples is seen
/// that much after the sample before it.
const SEEN_LATE: usize = TAPS / 2 - 1;

/// The samples a Maximizer set as `p` looks ahead at `sr`, which is the delay it reports
/// ([`crate::fx::latency`]); 0 when it does not.
pub(crate) fn lookahead(p: &Plugin, sr: f32) -> usize {
    let ms = p.get(mx::LOOKAHEAD);
    if ms > 0.0 { ((ms / 1000.0 * sr).round() as usize).clamp(MIN_AHEAD, longest_ahead(sr)) } else { 0 }
}

fn longest_ahead(sr: f32) -> usize {
    (MAX_AHEAD_SECS * sr) as usize + MIN_AHEAD
}

/// What the Maximizer keeps to look ahead, made for the longest look-ahead when the chain is.
struct Ahead {
    /// The samples it looks ahead now; the memory below is laid out for that many.
    frames: usize,
    /// The sound on its way out, per side: a ring of `frames`.
    line: [Vec<f32>; 2],
    at: usize,
    /// The lowest gains asked for over the last `frames` samples, each with when: rising, so the
    /// first is the lowest of them all (a sliding minimum).
    lows: VecDeque<(u64, f32)>,
    clock: u64,
    /// The last of those minima, a ring, and their sum: the gain is their mean, a straight glide
    /// down to a peak that is there when the peak is.
    glide: Vec<f32>,
    glide_at: usize,
    sum: f64,
}

impl Ahead {
    fn new(sr: f32) -> Self {
        let longest = longest_ahead(sr);
        let line = || vec![0.0; longest];
        Ahead { frames: 0, line: [line(), line()], at: 0, lows: VecDeque::with_capacity(longest + 2), clock: 0, glide: line(), glide_at: 0, sum: 0.0 }
    }

    /// Looks `frames` ahead from here on: what it held was laid out for another length and goes.
    fn set(&mut self, frames: usize) {
        let frames = frames.min(self.glide.len());
        if std::mem::replace(&mut self.frames, frames) == frames {
            return;
        }
        self.line.iter_mut().for_each(|side| side.fill(0.0));
        self.glide.fill(1.0);
        self.lows.clear();
        (self.at, self.glide_at, self.clock, self.sum) = (0, 0, 0, self.glided() as f64);
    }

    /// The samples the gain glides over.
    fn glided(&self) -> usize {
        self.frames.saturating_sub(SEEN_LATE).max(1)
    }

    /// Takes in a frame and the gain it asks for, and answers with the frame of `frames` ago and
    /// the gain for it: no higher than that frame asked for, nor any since.
    fn push(&mut self, frame: [f32; 2], down: f32) -> ([f32; 2], f32) {
        while self.lows.back().is_some_and(|(_, low)| *low >= down) {
            self.lows.pop_back();
        }
        // (Never more than the room made for them: one a sample of the window.)
        if self.lows.len() < self.lows.capacity() {
            self.lows.push_back((self.clock, down));
        }
        while self.lows.front().is_some_and(|(at, _)| at + (self.frames as u64) < self.clock) {
            self.lows.pop_front();
        }
        self.clock += 1;
        let low = self.lows.front().map_or(down, |(_, low)| *low);
        let glided = self.glided();
        if let Some(old) = self.glide.get_mut(self.glide_at) {
            self.sum += f64::from(low) - f64::from(std::mem::replace(old, low));
        }
        self.glide_at = (self.glide_at + 1) % glided;
        let mut out = frame;
        for (side, x) in self.line.iter_mut().zip(&mut out) {
            if let Some(held) = side.get_mut(self.at) {
                std::mem::swap(held, x);
            }
        }
        self.at = (self.at + 1) % self.frames.max(1);
        (out, ((self.sum / glided as f64) as f32).clamp(0.0, 1.0))
    }
}

/// The Maximizer: gain into a limiter that lets nothing over its ceiling. Without look-ahead its
/// gain comes down the moment a sample is over (which no sample then is), and for a peak between
/// the samples as soon as the interpolator has seen it, six samples later: the gain steps down on
/// a peak, and a true peak may pass the ceiling for those six samples. With look-ahead it delays
/// the sound by that long (the mixer makes up for it: [`crate::pdc`]) and has the gain glide down
/// ahead of every peak, the ones between the samples included.
pub(crate) struct Maximizer {
    peaks: [TruePeak; 2],
    /// The peak the gain is set by: up at once, down over the release.
    held: f32,
    ahead: Ahead,
}

impl Maximizer {
    pub fn new(sr: f32) -> Self {
        Maximizer { peaks: Default::default(), held: 0.0, ahead: Ahead::new(sr) }
    }

    /// Lets a held peak that has fallen away be nothing ([`settle`]).
    pub fn settle(&mut self, floor: f32) -> bool {
        settle(std::slice::from_mut(&mut self.held), floor)
    }

    pub fn process(&mut self, p: &Plugin, l: &mut [f32], r: &mut [f32], ctx: &Ctx) {
        let (gain, ceiling) = (db_to_gain(p.get(mx::GAIN)), db_to_gain(p.get(mx::CEILING)));
        let fall = (-1.0 / (p.get(mx::RELEASE) / 1000.0 * ctx.sr).max(1.0)).exp();
        // The gain a frame at this level asks for, once the frame has been heard.
        let mut heard = |[a, b]: [f32; 2]| {
            let peak = a.abs().max(b.abs()).max(self.peaks[0].push(a)).max(self.peaks[1].push(b));
            self.held = peak.max(self.held * fall);
            if !self.held.is_finite() {
                self.held = 0.0;
            }
            if self.held > ceiling { ceiling / self.held } else { 1.0 }
        };
        self.ahead.set(lookahead(p, ctx.sr));
        if self.ahead.frames == 0 {
            return ctx.run(l, r, |_, a, b| {
                let [a, b] = [a, b].map(|x| if x.is_finite() { x * gain } else { 0.0 });
                let down = heard([a, b]);
                ((a * down).clamp(-ceiling, ceiling), (b * down).clamp(-ceiling, ceiling))
            });
        }
        // Delayed, the dry sound too: mixed with what is not, it would comb.
        for (l, r) in l.iter_mut().zip(r.iter_mut()) {
            let dry = [*l, *r].map(|x| if x.is_finite() { x } else { 0.0 });
            let down = heard(dry.map(|x| x * gain));
            let (dry, down) = self.ahead.push(dry, down);
            let wet = dry.map(|x| (x * gain * down).clamp(-ceiling, ceiling));
            (*l, *r) = (dry[0] + (wet[0] - dry[0]) * ctx.mix, dry[1] + (wet[1] - dry[1]) * ctx.mix);
        }
    }
}

/// The Peak Controller: a follower of its input's level, read once a block by the renderer, which
/// writes it to the slot's link (`Live::automate`). The sound passes as it is, or not at all.
#[derive(Default)]
pub(crate) struct Peak {
    level: f32,
}

impl Peak {
    /// The level as the last block left it, 0..1.
    pub fn level(&self) -> f32 {
        self.level
    }

    /// Lets a level that has fallen away be nothing ([`settle`]).
    pub fn settle(&mut self, floor: f32) -> bool {
        settle(std::slice::from_mut(&mut self.level), floor)
    }

    pub fn process(&mut self, p: &Plugin, l: &mut [f32], r: &mut [f32], ctx: &Ctx) {
        let toward = |ms: f32| 1.0 - (-1.0 / (ms / 1000.0 * ctx.sr).max(1e-3)).exp();
        let (attack, release) = (toward(p.get(pk::ATTACK)), toward(p.get(pk::RELEASE)));
        for (a, b) in l.iter().zip(r.iter()) {
            let peak = a.abs().max(b.abs());
            let peak = if peak.is_finite() { peak.min(1.0) } else { 0.0 };
            self.level += (peak - self.level) * if peak > self.level { attack } else { release };
        }
        if !self.level.is_finite() {
            self.level = 0.0;
        }
        if p.get(pk::MUTE) >= 0.5 {
            ctx.run(l, r, |_, _, _| (0.0, 0.0));
        }
    }
}

/// The steps of 100 ms a momentary and a short-term reading span.
const MOMENTARY: usize = 4;
const SHORT_TERM: usize = 30;
/// The integrated reading keeps its blocks as counts by loudness: tenths of an LU from -70 LUFS up.
const BINS: usize = 800;

pub(crate) struct Loudness {
    weighting: [[Section; 2]; 2],
    peaks: [MeterPeak; 2],
    /// Frames in a step of 100 ms, how many of the current one have passed and their squares summed.
    step: usize,
    passed: usize,
    sum: f64,
    /// The mean squares of the last steps, the newest at `at - 1`, and how many there have been.
    recent: [f64; SHORT_TERM],
    at: usize,
    steps: usize,
    /// Per bin of loudness, the blocks that fell in it and their mean squares summed.
    blocks: [u32; BINS],
    energy: [f64; BINS],
    peak: f32,
    moving: bool,
    readings: [f32; ld::READINGS],
}

impl Loudness {
    pub fn new(sr: f32) -> Self {
        Loudness {
            weighting: [k_weighting(sr); 2],
            peaks: Default::default(),
            step: ((sr / 10.0) as usize).max(1),
            passed: 0,
            sum: 0.0,
            recent: [0.0; SHORT_TERM],
            at: 0,
            steps: 0,
            blocks: [0; BINS],
            energy: [0.0; BINS],
            peak: 0.0,
            moving: false,
            readings: [ld::FLOOR; ld::READINGS],
        }
    }

    pub fn readings(&self) -> &[f32] {
        &self.readings
    }

    /// Lets what has died away in the weighting filters be nothing, as [`settle`] does (theirs
    /// is in double precision, which falls for longer and is as slow at the bottom).
    pub fn settle(&mut self, floor: f32) -> bool {
        let faint = |z: &f64| z.abs() < f64::from(floor) || *z == 0.0;
        self.weighting.as_flattened_mut().iter_mut().fold(true, |rest, section| {
            let settled = section.z.iter().all(faint);
            if settled {
                section.z = [0.0; 2];
            }
            settled & rest
        })
    }

    /// The mean square over the last `steps` steps, or as many as there have been.
    fn mean(&self, steps: usize) -> f64 {
        let n = steps.min(self.steps).min(SHORT_TERM);
        (1..=n).map(|back| self.recent.get((self.at + SHORT_TERM - back) % SHORT_TERM).copied().unwrap_or(0.0)).sum::<f64>() / n.max(1) as f64
    }

    /// The integrated loudness: the mean of the blocks over the gate, and of those the ones no
    /// more than 10 LU under that mean.
    fn integrated(&self) -> f64 {
        let over = |from: usize| {
            let (blocks, energy) =
                self.blocks.iter().zip(&self.energy).skip(from).fold((0u64, 0.0), |(n, e), (blocks, energy)| (n + u64::from(*blocks), e + energy));
            lufs(if blocks > 0 { energy / blocks as f64 } else { 0.0 })
        };
        let relative = over(0) - 10.0;
        if relative.is_finite() { over((((relative - GATE) * 10.0).ceil().max(0.0) as usize).min(BINS)) } else { relative }
    }

    /// It only listens: the audio goes on as it came.
    pub fn process(&mut self, l: &[f32], r: &[f32], ctx: &Ctx) {
        // The integrated loudness and the peak are those of the song since it last started.
        let moving = ctx.song.tps > 0.0;
        if moving && !self.moving {
            (self.blocks, self.energy, self.peak) = ([0; BINS], [0.0; BINS], 0.0);
            // (and what the filter still holds from before, or its first readings would be of that)
            self.peaks = Default::default();
            (self.steps, self.passed, self.sum) = (0, 0, 0.0);
        }
        self.moving = moving;
        for (l, r) in l.iter().zip(r) {
            for ((x, sections), peak) in [l, r].into_iter().zip(&mut self.weighting).zip(&mut self.peaks) {
                let x = if x.is_finite() { *x } else { 0.0 };
                // The sample counts as it arrives: the filter reads between samples six behind, and a
                // true peak is never below a sample (a tone near half the rate whose samples catch its
                // crests reads lower between them than on them).
                self.peak = self.peak.max(x.abs()).max(peak.push(x));
                let weighted = sections.iter_mut().fold(f64::from(x), |x, section| section.process(x));
                self.sum += weighted * weighted;
            }
            self.passed += 1;
            if self.passed < self.step {
                continue;
            }
            if let Some(slot) = self.recent.get_mut(self.at) {
                *slot = self.sum / self.step as f64;
            }
            (self.at, self.steps, self.passed, self.sum) = ((self.at + 1) % SHORT_TERM, self.steps.saturating_add(1), 0, 0.0);
            let block = self.mean(MOMENTARY);
            let momentary = lufs(block);
            // A block of 400 ms every 100 ms, once there is a whole one.
            if self.steps >= MOMENTARY && momentary > GATE {
                let bin = (((momentary - GATE) * 10.0) as usize).min(BINS - 1);
                if let (Some(blocks), Some(energy)) = (self.blocks.get_mut(bin), self.energy.get_mut(bin)) {
                    *blocks = blocks.saturating_add(1);
                    *energy += block;
                }
            }
            let shown = |lufs: f64| if lufs.is_finite() { (lufs as f32).max(ld::FLOOR) } else { ld::FLOOR };
            self.readings = [shown(momentary), shown(lufs(self.mean(SHORT_TERM))), shown(self.integrated()), gain_to_db(self.peak).max(ld::FLOOR)];
        }
    }
}

/// The samples of the thinned copy a difference is summed over, and the longest lag tried: at
/// about 11 kHz, 46 ms and notes down to some 21 Hz.
const WINDOW: usize = 512;
const LAGS: usize = 512;
/// The rate the copy is thinned to, about.
const THIN_HZ: f32 = 11025.0;
/// Lags worked out per sample of the copy while a measurement is under way.
const LAGS_A_SAMPLE: usize = 2;
/// How deep the dip of the normalised difference must be to count as the period (YIN's threshold).
const DIP: f32 = 0.15;
/// The mean square under which the Tuner hears nothing: 80 dB below full scale.
const QUIET: f32 = 1e-8;

pub(crate) struct Tuner {
    /// How many frames make one sample of the thinned copy, those gathered for the next and their sum.
    thin: usize,
    gathered: usize,
    sum: f32,
    /// The thinned copy, and how much of it is filled.
    copy: [f32; WINDOW + LAGS],
    filled: usize,
    /// The difference per lag, and the next lag to work out (from 1).
    difference: [f32; LAGS + 1],
    lag: usize,
    rate: f32,
    readings: [f32; tn::READINGS],
}

impl Tuner {
    pub fn new(sr: f32) -> Self {
        let thin = ((sr / THIN_HZ).round() as usize).max(1);
        Tuner {
            thin,
            gathered: 0,
            sum: 0.0,
            copy: [0.0; WINDOW + LAGS],
            filled: 0,
            difference: [0.0; LAGS + 1],
            lag: 1,
            rate: sr / thin as f32,
            readings: [0.0; tn::READINGS],
        }
    }

    pub fn readings(&self) -> &[f32] {
        &self.readings
    }

    /// The period of the copy in its samples, from the differences of every lag; `None` for
    /// silence and for a sound with no period that stands out.
    fn period(&mut self) -> Option<f32> {
        let power = self.copy.iter().take(WINDOW).map(|x| x * x).sum::<f32>() / WINDOW as f32;
        // Each difference over the mean of those up to it: 1 for no likeness, towards 0 at the period.
        let mut sum = 0.0;
        for (lag, d) in self.difference.iter_mut().enumerate().skip(1) {
            sum += *d;
            *d = if sum > 0.0 { *d * lag as f32 / sum } else { 1.0 };
        }
        let d = |lag: usize| self.difference.get(lag).copied().unwrap_or(1.0);
        // The first dip under the threshold, followed down to its bottom.
        let mut lag = (2..LAGS).find(|lag| d(*lag) < DIP).filter(|_| power > QUIET)?;
        while lag + 1 < LAGS && d(lag + 1) < d(lag) {
            lag += 1;
        }
        // The bottom of the parabola through the dip and its two neighbours lies between the lags.
        let (before, at, after) = (d(lag - 1), d(lag), d(lag + 1));
        let bend = before - 2.0 * at + after;
        Some(lag as f32 + if bend > 0.0 { (0.5 * (before - after) / bend).clamp(-1.0, 1.0) } else { 0.0 })
    }

    /// It only listens: the audio goes on as it came.
    pub fn process(&mut self, p: &Plugin, l: &[f32], r: &[f32]) {
        let reference = p.get(tn::REFERENCE);
        for (l, r) in l.iter().zip(r) {
            let x = (l + r) * 0.5;
            self.sum += if x.is_finite() { x } else { 0.0 };
            self.gathered += 1;
            if self.gathered < self.thin {
                continue;
            }
            let sample = std::mem::take(&mut self.sum) / self.thin as f32;
            self.gathered = 0;
            if let Some(slot) = self.copy.get_mut(self.filled) {
                // The copy fills up; then, while what passes goes unheard, it is measured.
                *slot = sample;
                self.filled += 1;
                continue;
            }
            for lag in (self.lag..=LAGS).take(LAGS_A_SAMPLE) {
                let apart = self.copy.iter().zip(self.copy.iter().skip(lag)).take(WINDOW).map(|(a, b)| (a - b) * (a - b)).sum::<f32>();
                if let Some(d) = self.difference.get_mut(lag) {
                    *d = if apart.is_finite() { apart } else { 0.0 };
                }
            }
            self.lag += LAGS_A_SAMPLE;
            if self.lag <= LAGS {
                continue;
            }
            self.readings = match self.period().map(|period| self.rate / period).filter(|hz| hz.is_finite() && *hz > 0.0) {
                Some(hz) => {
                    let key = 69.0 + 12.0 * (hz / reference).log2();
                    [hz, key.round(), (key - key.round()) * 100.0]
                }
                None => [0.0; tn::READINGS],
            };
            (self.filled, self.lag) = (0, 1);
        }
    }
}
