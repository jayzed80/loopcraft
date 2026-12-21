//! Mixer insert effects: per-slot state kept across blocks, rebuilt when the slot list changes.

use std::f32::consts::{FRAC_PI_4, PI, SQRT_2, TAU};
use std::sync::Arc;

use loopcraft_dsp::{
    Biquad, BiquadKind, Compressor, Convolver, Crossover, DelayLine, Hilbert, Impulse, Reverb, Squeeze, Svf, db_to_gain, follow_by, follow_kept, fract,
    gain_to_db, settle, svf_g, wrap,
};
use loopcraft_project::{
    EffectSlot, PluginKind, analyser as an, auto_pan, convolution as cv, freq_shifter as fs, imager as im, multiband as mb, parametric_eq as peq,
    pitch_shifter as ps,
};

use crate::analyser::Analyser;
use crate::hosted::Hosts;
use crate::impulse::Impulses;
use crate::more::{Ctx, Envelope, More, Song, run};
use crate::{cost, cutoff_hz, key_ratio, played_tempo};

enum State {
    Reverb(Box<Reverb>),
    Delay(Box<[DelayLine; 2]>),
    Eq([[Biquad; 3]; 2]),
    ParametricEq([[Biquad; peq::BANDS]; 2]),
    Dynamics(Compressor),
    Filter([Svf; 2]),
    /// Noise gate: the detector's peak follower, the gain and the hold time left, in samples.
    Gate(f32, f32, f32),
    /// Multiband compressor: three crossovers per side (see `three_bands`) and a compressor per band.
    Multiband([[Crossover; 3]; 2], [Compressor; mb::BANDS]),
    /// Transient shaper: the fast, slow and long followers.
    Shaper([f32; 3]),
    /// Distortion: the tone filter's memory per side.
    Tone([f32; 2]),
    /// Chorus, flanger and vibrato: a short modulated delay per side and the phase of its sweep.
    Modulated(Box<[DelayLine; 2]>, f32),
    /// Pitch shifter: the delay per side, the phase of its sweep and how much further back each
    /// of its two taps reads to stay in step with the other.
    Shift(Box<[DelayLine; 2]>, f32, [f32; 2]),
    /// Convolution reverb, per side: the convolution's memory, the pre-delay and the low and high
    /// cut; and the responses it plays.
    Convolve(Box<[(Convolver, DelayLine, [Svf; 2]); 2]>, Box<Fade>),
    /// Frequency shifter: the quadrature pair per side and the carrier's phase.
    Sideband([Hilbert; 2], f32),
    /// Stereo imager: the crossover per side under which the sound is made mono.
    Imager([Crossover; 2]),
    Analyser(Box<Analyser>),
    /// The effects with a module of their own (see [`crate::more`]).
    More(More),
    /// Phaser: four first-order all-pass states per side, feedback memory and the LFO phase.
    Phaser([[f32; 4]; 2], [f32; 2], f32),
    /// Bitcrusher: the held sample per side and the hold counter.
    Crush([f32; 2], f32),
    /// Tremolo, auto-pan and the ring modulator: the oscillator phase.
    Lfo(f32),
    /// An installed effect ([`crate::hosted`]): the dry sound kept for the slot's mix.
    Hosted(Box<[Vec<f32>; 2]>),
    Stateless,
}

/// Whether every answer was yes, after asking all.
fn all(rest: impl Iterator<Item = bool>) -> bool {
    rest.fold(true, |all, rest| all & rest)
}

impl State {
    /// Whether the effect makes nothing of nothing and is left as it was by it, once its memory
    /// is empty: no oscillator of its own that runs on, no noise, no counter. A block of nothing
    /// then need not be worked out.
    fn restful(&self) -> bool {
        use State::*;
        matches!(self, Reverb(_) | Delay(_) | Eq(_) | ParametricEq(_) | Dynamics(_) | Filter(_) | Multiband(..) | Shaper(_) | Tone(_) | Imager(_))
    }

    /// Lets what has died away in the effect's memory be nothing ([`settle`]), after a block
    /// that came in as nothing at all. Answers whether that memory is empty now.
    fn settle(&mut self, floor: f32) -> bool {
        match self {
            State::Reverb(reverb) => reverb.settle(floor),
            State::Delay(lines) => all(lines.iter_mut().map(|line| line.settle(floor))),
            State::Eq(bands) => all(bands.as_flattened_mut().iter_mut().map(|band| band.settle(floor))),
            State::ParametricEq(bands) => all(bands.as_flattened_mut().iter_mut().map(|band| band.settle(floor))),
            State::Dynamics(compressor) => compressor.settle(floor),
            State::Filter(filters) => all(filters.iter_mut().map(|filter| filter.settle(floor))),
            State::Multiband(splits, compressors) => {
                all(splits.as_flattened_mut().iter_mut().map(|split| split.settle(floor))) & all(compressors.iter_mut().map(|c| c.settle(floor)))
            }
            State::Shaper(followers) => settle(followers, floor),
            State::Tone(memory) => settle(memory, floor),
            State::Imager(splits) => all(splits.iter_mut().map(|split| split.settle(floor))),
            State::Gate(env, ..) => settle(std::slice::from_mut(env), floor),
            State::Modulated(lines, _) => all(lines.iter_mut().map(|line| line.settle(floor))),
            State::Convolve(sides, _) => all(sides.iter_mut().flat_map(|(_, _, cuts)| cuts).map(|cut| cut.settle(floor))),
            State::Sideband(pairs, _) => all(pairs.iter_mut().map(|pair| pair.settle(floor))),
            State::Phaser(stages, memory, _) => settle(stages.as_flattened_mut(), floor) & settle(memory, floor),
            State::Analyser(analyser) => analyser.settle(floor),
            State::More(more) => more.settle(floor),
            // What these hold is not sound that dies away.
            State::Shift(..) | State::Crush(..) | State::Lfo(_) | State::Stateless => true,
            // What a plugin holds is its own: it is never taken for nothing.
            State::Hosted(_) => false,
        }
    }

    /// About how many samples [`State::settle`] looks through: how many frames of nothing an
    /// effect is given between two looks, so that looking costs next to nothing a frame.
    fn size(&self) -> usize {
        match self {
            State::Reverb(reverb) => reverb.size(),
            State::Delay(lines) | State::Modulated(lines, _) => lines.iter().map(DelayLine::size).sum(),
            State::Analyser(_) => crate::analyser::SIZE,
            State::More(more) => more.size(),
            _ => 64,
        }
    }

    /// Whether a Peak Controller still follows a level down: it brings its target back to its base
    /// only by hearing the silence, so smart disable does not stand it still before then.
    fn letting_go(&self) -> bool {
        matches!(self, State::More(More::Peak(peak)) if peak.level() > SILENT)
    }

    /// Lets the last of a Peak Controller's level go as it is left out, so its target stands at its
    /// base while it sleeps rather than a hair off it.
    fn let_go(&mut self) {
        if let State::More(More::Peak(peak)) = self {
            peak.settle(f32::INFINITY);
        }
    }

    /// Moves an effect at rest on by `frames` of nothing: only where its delay lines write moves.
    fn pass(&mut self, frames: usize) {
        match self {
            State::Reverb(reverb) => reverb.advance(frames),
            State::Delay(lines) => lines.iter_mut().for_each(|line| line.advance(frames)),
            _ => {}
        }
    }
}

/// How long a slot has been handed nothing at all, and what came of it.
#[derive(Clone, Copy)]
struct Rest {
    /// Frames in a row that came in as exact zeros, on the sidechain bus too.
    still: usize,
    /// At how many of those its memory is next looked through.
    look: usize,
    /// Its memory is empty and it is [`State::restful`]: blocks of nothing pass it by.
    asleep: bool,
}

impl Rest {
    /// For an effect whose memory is as it was made (`empty`), or has just been handed sound.
    fn of(state: &State, empty: bool) -> Rest {
        Rest { still: 0, look: state.size(), asleep: empty && state.restful() }
    }
}

#[derive(Default)]
pub(crate) struct FxChain {
    slots: Vec<(PluginKind, State)>,
    /// Per slot, the frames it has had silence both going in and coming out (smart disable).
    quiet: Vec<usize>,
    /// Per slot, what it has made of the nothing it was handed.
    rest: Vec<Rest>,
    sample_rate: f32,
}

/// The memory of an effect under which it is taken for nothing once nothing comes in
/// ([`settle`]): 300 dB below full scale, where squares and products of what is left are still
/// ordinary numbers. Zero would leave every tail to die away on its own, through the denormals.
pub(crate) const FAINT: f32 = 1e-15;

/// Whether a block is nothing at all: zeros to the bit, which is what an insert nothing plays into holds.
fn nothing(block: &[f32]) -> bool {
    block.iter().all(|x| x.to_bits() == 0)
}

/// What smart disable takes for silence: 120 dB below full scale.
pub(crate) const SILENT: f32 = 1e-6;
/// How long a smart-disabled effect stays silent before it is left out, in seconds.
const SLEEP_SECS: f32 = 0.5;

fn silent(l: &[f32], r: &[f32]) -> bool {
    l.iter().chain(r).all(|x| x.abs() <= SILENT)
}

/// Longest delay time kept in memory, in seconds: twice the 8 a song at its own tempo may set, so
/// what fits that still fits at half speed ([`crate::Renderer::set_half_speed`]); a beat at the
/// slowest tempo played (5 BPM: [`crate::played_tempo`]) is 12.
const MAX_DELAY_SECS: f32 = 16.0;

/// The longest delay time `song` may set, in frames at `sr`: the whole line only at half speed, so
/// a project keeps the 8 s it has at its own tempo (and in its exports).
fn longest_delay(song: Song, sr: f32) -> f32 {
    sr * MAX_DELAY_SECS * if song.slowed { 1.0 } else { 0.5 } - 2.0
}

/// The most a transient shaper moves the level either way, in dB.
const SHAPER_DB: f32 = 12.0;

/// The longest grain of the pitch shifter, in seconds: the range of its window.
const MAX_GRAIN_SECS: f32 = 0.1;
/// How far back a grain of the pitch shifter may start to fall in step with the other one, and
/// how much sound the two are compared over, in seconds and at most in samples: a period of 80 Hz.
const ALIGN_SECS: (f32, f32) = (0.0125, 0.008);
const ALIGN_MAX: (usize, usize) = (2048, 1024);
/// The first pass of that search looks at every `ALIGN_COARSE`th lag and sample.
const ALIGN_COARSE: usize = 4;
/// How long the convolution reverb takes to go over from one response to another, in seconds.
const FADE_SECS: f32 = 0.05;

/// The responses a convolution reverb plays: the one it has, and while its space, size or decay
/// has just changed the one it is going over to and how far it has come (0..1).
/// shortcut: the response left behind is let go here, on the audio thread; [`Impulses`] holds on
/// to the last few it replaced so that this frees nothing, which a reverb asleep through more
/// changes than that outlasts. Hand them back to the owner if that free is ever measured.
#[derive(Default)]
pub(crate) struct Fade {
    now: Option<Arc<[Impulse; 2]>>,
    next: Option<Arc<[Impulse; 2]>>,
    gone: f32,
}

/// How many samples further back than `base` the pitch shifter's lines sound most like they do
/// `like` samples back: the lag that keeps a grain starting there in step with the one playing.
/// Its cost is bounded by [`ALIGN_MAX`] and it allocates nothing.
fn aligned(lines: &[DelayLine; 2], like: usize, base: usize, sr: f32) -> usize {
    let (reach, span) = (((sr * ALIGN_SECS.0) as usize).min(ALIGN_MAX.0), ((sr * ALIGN_SECS.1) as usize).min(ALIGN_MAX.1));
    let heard = |delay: usize| lines.iter().map(|line| line.tap(delay)).sum::<f32>();
    let mut playing = [0.0f32; ALIGN_MAX.1];
    for (k, s) in playing.iter_mut().enumerate().take(span) {
        *s = heard(like + k);
    }
    let unlike = |lag: usize, every: usize| playing.iter().take(span).enumerate().step_by(every).map(|(k, s)| (s - heard(base + lag + k)).powi(2)).sum::<f32>();
    // The lag in `lags` that sounds most alike; the smallest of equals.
    let best = |lags: std::ops::RangeInclusive<usize>, every: usize| {
        lags.step_by(every).map(|lag| (unlike(lag, every), lag)).min_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1))).map_or(0, |(_, lag)| lag)
    };
    let near = best(0..=reach, ALIGN_COARSE);
    best(near.saturating_sub(ALIGN_COARSE - 1)..=(near + ALIGN_COARSE - 1).min(reach), 1)
}
/// The longest response and pre-delay of the convolution reverb, in seconds.
const MAX_IMPULSE_SECS: f32 = cv::MAX_DECAY;
const MAX_PRE_DELAY_SECS: f32 = cv::MAX_PRE_DELAY_MS / 1000.0;

/// What a dynamics effect listens to, frame by frame: the insert itself or, `keyed`, what the
/// sidechain sends bring in.
fn detector(keyed: bool, key: &[Vec<f32>; 2]) -> impl FnMut(f32, f32) -> (f32, f32) {
    let mut key = keyed.then(|| key[0].iter().zip(&key[1]));
    move |l, r| key.as_mut().map_or((l, r), |k| k.next().map_or((0.0, 0.0), |(a, b)| (*a, *b)))
}

/// Low, mid and high. The low band also goes through the upper crossover and is summed again, so
/// it carries the same phase shift as the other two and the three add up flat.
/// `low` and `high` are the two crossovers' coefficients (`Svf::coefs(svf_g(hz, sr), SQRT_2)`).
#[inline]
fn three_bands([low_mid, mid_high, align]: &mut [Crossover; 3], x: f32, low: [f32; 3], high: [f32; 3]) -> [f32; mb::BANDS] {
    let (bottom, rest) = low_mid.split_by(x, low);
    let (mid, top) = mid_high.split_by(rest, high);
    let (a, b) = align.split_by(bottom, high);
    [a + b, mid, top]
}

/// An LFO shape (sine, triangle, square) as 0..1 at `phase` in cycles.
#[inline]
fn lfo(shape: usize, phase: f32) -> f32 {
    let t = fract(phase);
    match shape {
        1 => 1.0 - (2.0 * t - 1.0).abs(),
        2 => f32::from(t < 0.5),
        _ => 0.5 * (1.0 + (t * TAU).sin()),
    }
}

/// The distortion curves: a symmetric soft clip, a tube-like one that rounds the negative half
/// earlier (even harmonics), and a hard clip. All stay within ±1.
#[inline]
fn saturate(curve: usize, x: f32) -> f32 {
    match curve {
        1 if x < 0.0 => x / (1.0 - x),
        2 => x.clamp(-1.0, 1.0),
        _ => x.tanh(),
    }
}

/// What each of `effects` is: a chain keeps its memory for as long as these stay the same.
pub(crate) fn kinds(effects: &[EffectSlot]) -> impl Iterator<Item = PluginKind> {
    effects.iter().map(|e| e.plugin.kind)
}

impl FxChain {
    /// Whether the chain was made for some effects ([`FxChain::new`]) and is not just a place for one.
    pub fn built(&self) -> bool {
        self.sample_rate != 0.0
    }

    /// Makes the chain again when it is not the one `effects` need at `sr`, and says so. That
    /// allocates, so whoever changes the effects or the rate has it made ahead ([`FxChain::new`]).
    fn sync(&mut self, effects: &[EffectSlot], sr: f32) -> bool {
        let fits = self.sample_rate == sr && self.slots.iter().map(|s| s.0).eq(kinds(effects));
        if !fits {
            *self = FxChain::new(effects, sr);
        }
        !fits
    }

    /// The chain for `effects` at `sr`, its memory empty. This is where the delay lines and
    /// convolution buffers are allocated: never call it from the audio callback.
    pub fn new(effects: &[EffectSlot], sr: f32) -> Self {
        let slots: Vec<(PluginKind, State)> = effects
            .iter()
            .map(|e| {
                let state = match e.plugin.kind {
                    PluginKind::Reverb => State::Reverb(Box::new(Reverb::new(sr))),
                    PluginKind::Delay => {
                        let n = (sr * MAX_DELAY_SECS) as usize;
                        State::Delay(Box::new([DelayLine::new(n), DelayLine::new(n)]))
                    }
                    PluginKind::Eq => State::Eq(Default::default()),
                    PluginKind::ParametricEq => State::ParametricEq(Default::default()),
                    PluginKind::Compressor | PluginKind::Limiter => State::Dynamics(Compressor::default()),
                    PluginKind::Gate => State::Gate(0.0, 0.0, 0.0),
                    PluginKind::Multiband => State::Multiband(Default::default(), Default::default()),
                    PluginKind::TransientShaper => State::Shaper([0.0; 3]),
                    PluginKind::Distortion => State::Tone([0.0; 2]),
                    PluginKind::Filter => State::Filter(Default::default()),
                    PluginKind::Chorus | PluginKind::Flanger | PluginKind::Vibrato => {
                        let n = (sr * 0.05) as usize + 8;
                        State::Modulated(Box::new([DelayLine::new(n), DelayLine::new(n)]), 0.0)
                    }
                    PluginKind::Phaser => State::Phaser(Default::default(), [0.0; 2], 0.0),
                    PluginKind::Bitcrusher => State::Crush([0.0; 2], 0.0),
                    PluginKind::Tremolo | PluginKind::AutoPan | PluginKind::RingMod => State::Lfo(0.0),
                    PluginKind::PitchShifter => {
                        // Room for the longest grain, the search behind it and what the search compares.
                        let n = (sr * MAX_GRAIN_SECS) as usize
                            + ((sr * ALIGN_SECS.0) as usize).min(ALIGN_MAX.0)
                            + ((sr * ALIGN_SECS.1) as usize).min(ALIGN_MAX.1)
                            + 8;
                        State::Shift(Box::new([DelayLine::new(n), DelayLine::new(n)]), 0.0, [0.0; 2])
                    }
                    PluginKind::Convolution => {
                        let side =
                            || (Convolver::new((sr * MAX_IMPULSE_SECS) as usize), DelayLine::new((sr * MAX_PRE_DELAY_SECS) as usize + 8), Default::default());
                        State::Convolve(Box::new([side(), side()]), Box::default())
                    }
                    PluginKind::FreqShifter => State::Sideband(Default::default(), 0.0),
                    PluginKind::Widener => State::Imager(Default::default()),
                    PluginKind::Analyser => State::Analyser(Box::new(Analyser::new())),
                    PluginKind::HostedEffect => State::Hosted(Box::default()),
                    kind => More::new(kind, sr).map_or(State::Stateless, State::More),
                };
                (e.plugin.kind, state)
            })
            .collect();
        let rest = slots.iter().map(|(_, state)| Rest::of(state, true)).collect();
        FxChain { slots, quiet: vec![0; effects.len()], rest, sample_rate: sr }
    }

    /// Whether nothing is left in any effect's memory.
    #[cfg(test)]
    pub fn empty(&mut self) -> bool {
        all(self.slots.iter_mut().map(|(_, state)| state.settle(0.0)))
    }

    /// [`FxChain::process_at`] with the song standing still.
    #[cfg(test)]
    pub fn process(&mut self, effects: &[EffectSlot], l: &mut [f32], r: &mut [f32], key: &[Vec<f32>; 2], impulses: &Impulses, sr: f32, tempo: f32) -> bool {
        self.process_at(effects, l, r, key, impulses, &Hosts::default(), &crate::hosted::Sent::NONE, &[], sr, tempo, Song::default())
    }

    /// How many of `effects` smart disable has asleep: left out of the render until sound reaches them.
    pub fn asleep(&self, effects: &[EffectSlot]) -> usize {
        self.quiet
            .iter()
            .zip(&self.slots)
            .zip(effects)
            .filter(|((quiet, (_, state)), slot)| slot.enabled && slot.smart_disable && **quiet >= sleep_after(slot, self.sample_rate) && !state.letting_go())
            .count()
    }

    /// What the spectrum analyser in `slot` measures: the level of each bin from 0 Hz to half the
    /// sample rate. For a loudness meter or a tuner there, its readings instead. `None` when that
    /// slot holds something that measures nothing.
    pub fn spectrum(&self, slot: usize) -> Option<&[f32]> {
        match self.slots.get(slot) {
            Some((_, State::Analyser(analyser))) => Some(analyser.levels()),
            Some((_, State::More(more))) => more.readings(),
            _ => None,
        }
    }

    /// The Envelope Controller in `slot`, for the renderer to run over the notes of a block.
    pub(crate) fn envelope(&mut self, slot: usize) -> Option<&mut Envelope> {
        match self.slots.get_mut(slot) {
            Some((_, State::More(More::Envelope(envelope)))) => Some(envelope),
            _ => None,
        }
    }

    /// The level the controller in `slot` has followed its input or its notes to, as of the last block.
    pub fn level(&self, slot: usize) -> Option<f32> {
        match self.slots.get(slot) {
            Some((_, State::More(more))) => more.level(),
            _ => None,
        }
    }

    /// Runs the insert's effects over `l` and `r`; `key` is its sidechain bus, `impulses` what the
    /// convolution reverbs convolve with, `hosts` the loaded installed effects, `song` where the song is as the block starts, for the
    /// effects that go by it. `transports` is where the song is as installed effects are told it,
    /// at the start of each part of the block, by the frame it starts at ([`crate::hosted::parts`]);
    /// none noted, standing still at the start at `tempo`. Answers whether the chain had to be made
    /// first (see [`FxChain::new`]): an allocation on the caller's thread.
    pub fn process_at(
        &mut self,
        effects: &[EffectSlot],
        l: &mut [f32],
        r: &mut [f32],
        key: &[Vec<f32>; 2],
        impulses: &Impulses,
        hosts: &Hosts,
        sent: &crate::hosted::Sent,
        transports: &[(usize, crate::hosted::Transport)],
        sr: f32,
        tempo: f32,
        song: Song,
    ) -> bool {
        let made = self.sync(effects, sr);
        // Whether the sidechain bus is nothing at all: asked at most once a block.
        let mut bus = None;
        for ((((kind, state), quiet), rest), slot) in self.slots.iter_mut().zip(&mut self.quiet).zip(&mut self.rest).zip(effects) {
            let kind = *kind;
            if !slot.enabled {
                continue;
            }
            // Smart disable: silence in and, for long enough, silence out is passed through as it
            // is, and the first block with sound in it is processed whole. The effect's memory
            // stays as it was (a free-running LFO stands still meanwhile).
            // A Lo-Fi with hiss or crackle sounds on its own while the song runs: it wakes as the
            // song starts, whatever comes in.
            if slot.smart_disable {
                if !silent(l, r) || (kind == PluginKind::LoFi && crate::lofi::LoFi::sounds(&slot.plugin, &song)) {
                    *quiet = 0;
                } else if *quiet >= sleep_after(slot, sr) && !state.letting_go() {
                    state.let_go();
                    continue;
                }
            }
            let p = |i: usize| slot.plugin.get(i);
            let mix = slot.mix.clamp(0.0, 1.0);
            // Nothing in, and nothing left in its memory: nothing comes out, and nothing in it
            // changes. That block is not worked out. Until then its memory is looked through now
            // and then, and what has died away is let go.
            let idle = nothing(l) && nothing(r) && *bus.get_or_insert_with(|| key.iter().all(|side| nothing(side)));
            if !idle {
                *rest = Rest::of(state, false);
            } else if rest.asleep && mix.is_finite() && cost::may_rest() {
                state.pass(l.len());
                *quiet = if slot.smart_disable { quiet.saturating_add(l.len()) } else { 0 };
                continue;
            }
            cost::effect_frames(l.len());
            // Each arm maps a dry stereo frame to its processed frame ([`run`]). What a frame needs
            // that the block already settles (a coefficient, a rate, a gain) is worked out before
            // the frames, by the expression that would work it out inside them.
            match (kind, &mut *state) {
                (PluginKind::HostedEffect, State::Hosted(dry)) => {
                    // One that is not loaded, or that its editor holds this block, passes the sound through.
                    let shared = slot.plugin.hosted.as_deref().and_then(|h| hosts.get(h.uid));
                    let Some(Ok(mut plugin)) = shared.map(|shared| shared.try_lock()) else { continue };
                    // What automation sends it, for the block it processes now.
                    // (Only for the plugin they were meant for, as for an instrument.)
                    let sent = slot.plugin.hosted.as_deref().filter(|h| hosts.plays(h)).map_or(&[][..], |h| sent.of(h.uid));
                    if !sent.is_empty() {
                        plugin.automate(sent);
                    }
                    if mix < 1.0 {
                        for (keep, side) in dry.iter_mut().zip([&*l, &*r]) {
                            keep.clear();
                            keep.extend_from_slice(side);
                        }
                    }
                    let still = crate::hosted::Transport { tempo: f64::from(tempo), ..Default::default() };
                    for (start, end, transport) in crate::hosted::parts(transports, l.len(), &still) {
                        let (Some(bl), Some(br)) = (l.get_mut(start..end), r.get_mut(start..end)) else { break };
                        plugin.process(&[], transport, bl, br);
                    }
                    if mix < 1.0 {
                        for (side, keep) in [&mut *l, &mut *r].into_iter().zip(dry.iter()) {
                            for (x, d) in side.iter_mut().zip(keep) {
                                *x = d + (*x - d) * mix;
                            }
                        }
                    }
                }
                (PluginKind::Reverb, State::Reverb(rv)) => {
                    let (size, damp, wet, dry) = (p(0), p(1), p(2), p(3));
                    run(l, r, mix, |_, l, r| {
                        let (a, b) = rv.process(l, r, size, damp);
                        (l * dry + a * wet, r * dry + b * wet)
                    });
                }
                (PluginKind::Delay, State::Delay(lines)) => {
                    let samples = (p(0) * 60.0 / played_tempo(tempo) * sr).min(longest_delay(song, sr));
                    let (feedback, wet, ping_pong) = (p(1), p(2), p(3) >= 0.5);
                    let [dl, dr] = lines.as_mut();
                    run(l, r, mix, |_, l, r| {
                        let (a, b) = (dl.read(samples), dr.read(samples));
                        if ping_pong {
                            dl.write((l + r) * 0.5 + b * feedback);
                            dr.write(a * feedback);
                        } else {
                            dl.write(l + a * feedback);
                            dr.write(r + b * feedback);
                        }
                        (l + a * wet, r + b * wet)
                    });
                }
                (PluginKind::Eq, State::Eq(bands)) => {
                    for side in bands.iter_mut() {
                        cost::coefficients(side[0].set(BiquadKind::LowShelf, 120.0, 0.7, p(0), sr));
                        cost::coefficients(side[1].set(BiquadKind::Peak, p(2), 0.9, p(1), sr));
                        cost::coefficients(side[2].set(BiquadKind::HighShelf, 8000.0, 0.7, p(3), sr));
                    }
                    let [bl, br] = bands;
                    run(l, r, mix, |_, l, r| (bl.iter_mut().fold(l, |x, b| b.process(x)), br.iter_mut().fold(r, |x, b| b.process(x))));
                }
                (PluginKind::ParametricEq, State::ParametricEq(bands)) => {
                    for side in bands.iter_mut() {
                        for (n, band) in side.iter_mut().enumerate() {
                            cost::coefficients(band.set(BiquadKind::eq_band(n, peq::BANDS), p(peq::FREQ + n), p(peq::Q + n), p(peq::GAIN + n), sr));
                        }
                    }
                    let [bl, br] = bands;
                    run(l, r, mix, |_, l, r| (bl.iter_mut().fold(l, |x, b| b.process(x)), br.iter_mut().fold(r, |x, b| b.process(x))));
                }
                (PluginKind::Compressor, State::Dynamics(c)) => {
                    let (makeup, set) = (db_to_gain(p(4)), Squeeze::new(p(0), p(1), p(2) / 1000.0, p(3) / 1000.0, sr));
                    let mut detect = detector(p(5) >= 0.5, key);
                    run(l, r, mix, |_, l, r| {
                        let (a, b) = detect(l, r);
                        let g = c.gain_by(a, b, &set) * makeup;
                        (l * g, r * g)
                    });
                }
                (PluginKind::Gate, State::Gate(env, gain, hold)) => {
                    let (threshold, floor) = (db_to_gain(p(0)), db_to_gain(p(4)));
                    let (attack, hold_len, release) = (follow_kept(p(1) / 1000.0, sr), p(2) / 1000.0 * sr, follow_kept(p(3) / 1000.0, sr));
                    let (up, down) = (follow_kept(0.0, sr), follow_kept(0.01, sr));
                    let mut detect = detector(p(5) >= 0.5, key);
                    run(l, r, mix, |_, l, r| {
                        let (a, b) = detect(l, r);
                        // A short peak follower, so the gate doesn't chatter inside one cycle of a low note.
                        *env = follow_by(*env, a.abs().max(b.abs()), up, down);
                        *hold = if *env > threshold { hold_len } else { (*hold - 1.0).max(0.0) };
                        let open = *env > threshold || *hold > 0.0;
                        *gain = follow_by(*gain, if open { 1.0 } else { floor }, attack, release);
                        (l * *gain, r * *gain)
                    });
                }
                (PluginKind::Multiband, State::Multiband(splits, comps)) => {
                    let coefs = |hz: usize| Svf::coefs(svf_g(p(hz), sr), SQRT_2);
                    let (low, high) = (coefs(mb::LOW_FREQ), coefs(mb::HIGH_FREQ));
                    let (attack, release) = (p(mb::ATTACK) / 1000.0, p(mb::RELEASE) / 1000.0);
                    // Per band: how it is squeezed, and its gain.
                    let set: [(Squeeze, f32); mb::BANDS] = std::array::from_fn(|n| {
                        let band = n * mb::BAND_STRIDE;
                        (Squeeze::new(p(band + mb::THRESHOLD), p(band + mb::RATIO), attack, release, sr), db_to_gain(p(band + mb::GAIN)))
                    });
                    let [left, right] = splits;
                    run(l, r, mix, |_, l, r| {
                        let (bl, br) = (three_bands(left, l, low, high), three_bands(right, r, low, high));
                        let mut out = (0.0, 0.0);
                        for ((c, (set, gain)), (a, b)) in comps.iter_mut().zip(&set).zip(bl.into_iter().zip(br)) {
                            let g = c.gain_by(a, b, set) * *gain;
                            out = (out.0 + a * g, out.1 + b * g);
                        }
                        out
                    });
                }
                (PluginKind::TransientShaper, State::Shaper([fast, slow, long])) => {
                    let (attack, sustain, output) = (p(0), p(1), p(2));
                    let kept = |secs: f32| follow_kept(secs, sr);
                    let (quick, lag, fall, at_once, linger) = (kept(0.0005), kept(0.02), kept(0.03), kept(0.0), kept(0.3));
                    run(l, r, mix, |_, l, r| {
                        // `slow` lags the level on an onset and `long` outlasts it on a tail: the
                        // two gaps say which part of a hit this is. Both close on a steady signal.
                        *fast = follow_by(*fast, l.abs().max(r.abs()), quick, fall);
                        *slow = follow_by(*slow, *fast, lag, fall);
                        *long = follow_by(*long, *fast, at_once, linger);
                        let level = gain_to_db(*fast);
                        let (onset, tail) = ((level - gain_to_db(*slow)).max(0.0), (gain_to_db(*long) - level).max(0.0));
                        let g = db_to_gain(output + (attack * onset + sustain * tail).clamp(-SHAPER_DB, SHAPER_DB));
                        (l * g, r * g)
                    });
                }
                (PluginKind::Limiter, State::Dynamics(c)) => {
                    let (pre, ceiling, set) = (db_to_gain(p(0)), db_to_gain(p(1)), Squeeze::new(p(1), 100.0, 0.0005, p(2) / 1000.0, sr));
                    run(l, r, mix, |_, l, r| {
                        let (l, r) = (l * pre, r * pre);
                        let g = c.gain_by(l, r, &set);
                        ((l * g).clamp(-ceiling, ceiling), (r * g).clamp(-ceiling, ceiling))
                    });
                }
                (PluginKind::Filter, State::Filter(svfs)) => {
                    let (mode, g, k) = (p(0) as usize, svf_g(cutoff_hz(p(1)), sr), 2.0 - 1.9 * p(2));
                    let coefs = Svf::coefs(g, k);
                    let pick = |(lo, band, hi): (f32, f32, f32)| [lo, hi, band].get(mode).copied().unwrap_or(lo);
                    let [left, right] = svfs;
                    run(l, r, mix, |_, l, r| (pick(left.step(l, k, coefs)), pick(right.step(r, k, coefs))));
                }
                (PluginKind::Chorus | PluginKind::Flanger | PluginKind::Vibrato, State::Modulated(lines, phase)) => {
                    let rate = p(0);
                    // Chorus sweeps around 18 ms with no feedback and the flanger around 3 ms with it,
                    // the two sides a quarter cycle apart. Vibrato is the delayed signal alone, swept
                    // as far as bends the pitch by its depth in cents at this rate.
                    let (centre, sweep, spread, feedback, wet) = match kind {
                        PluginKind::Flanger => (0.003, 0.0025 * p(1), 0.25, p(2), p(3)),
                        PluginKind::Chorus => (0.018, 0.006 * p(1), 0.25, 0.0, p(2)),
                        _ => {
                            let sweep = (2f32.powf(p(1) / 1200.0) - 1.0) / (TAU * rate);
                            (sweep + 0.001, sweep, 0.0, 0.0, 1.0)
                        }
                    };
                    let [dl, dr] = lines.as_mut();
                    run(l, r, mix, |_, l, r| {
                        *phase = fract(*phase + rate / sr);
                        let lfo = |offset: f32| ((*phase + offset) * TAU).sin();
                        let (a, b) = (dl.read((centre + sweep * lfo(0.0)) * sr), dr.read((centre + sweep * lfo(spread)) * sr));
                        dl.write(l + a * feedback);
                        dr.write(r + b * feedback);
                        (l + (a - l) * wet, r + (b - r) * wet)
                    });
                }
                (PluginKind::Phaser, State::Phaser(stages, memory, phase)) => {
                    let (rate, depth, feedback, wet) = (p(0), p(1), p(2), p(3));
                    run(l, r, mix, |_, l, r| {
                        *phase = fract(*phase + rate / sr);
                        // Sweep the all-pass corner between 300 Hz and 3 kHz.
                        let hz = 300.0 * 10f32.powf(depth * 0.5 * (1.0 + (*phase * TAU).sin()));
                        let t = (std::f32::consts::PI * hz / sr).tan();
                        let a = (t - 1.0) / (t + 1.0);
                        let mut out = [l, r];
                        for (side, x) in out.iter_mut().enumerate() {
                            let mut y = *x + memory[side] * feedback;
                            for z in stages[side].iter_mut() {
                                let v = a * y + *z;
                                *z = y - a * v;
                                y = v;
                            }
                            memory[side] = if y.is_finite() { y } else { 0.0 };
                            // Dry plus phase-shifted copy: the notches are where they cancel.
                            *x = (*x + y * wet) * (1.0 - wet * 0.25);
                        }
                        (out[0], out[1])
                    });
                }
                (PluginKind::Bitcrusher, State::Crush(held, count)) => {
                    let (levels, every) = (2f32.powf(p(0)) / 2.0, p(1));
                    run(l, r, mix, |_, l, r| {
                        *count += 1.0;
                        if *count >= every {
                            *count = 0.0;
                            *held = [(l * levels).round() / levels, (r * levels).round() / levels];
                        }
                        (held[0], held[1])
                    });
                }
                (PluginKind::Tremolo | PluginKind::AutoPan, State::Lfo(phase)) => {
                    // Both dip each side's level with an LFO; `offset` is how far the right side
                    // trails the left, in cycles (half a cycle is a pan, none a tremolo).
                    let (rate, depth, shape, offset) = if kind == PluginKind::AutoPan {
                        let beats = auto_pan::SYNC_BEATS.get(p(auto_pan::SYNC) as usize).copied().unwrap_or(0.0);
                        let rate = if beats > 0.0 { played_tempo(tempo) / 60.0 / beats } else { p(auto_pan::RATE) };
                        (rate, p(auto_pan::DEPTH), p(auto_pan::SHAPE) as usize, p(auto_pan::PHASE) / 360.0)
                    } else {
                        (p(0), p(1), 0, if p(2) >= 0.5 { 0.5 } else { 0.0 })
                    };
                    run(l, r, mix, |_, l, r| {
                        *phase = fract(*phase + rate / sr);
                        (l * (1.0 - depth * lfo(shape, *phase)), r * (1.0 - depth * lfo(shape, *phase + offset)))
                    });
                }
                (PluginKind::RingMod, State::Lfo(phase)) => {
                    let (hz, wet) = (p(0), p(1));
                    run(l, r, mix, |_, l, r| {
                        *phase = fract(*phase + hz / sr);
                        let carrier = 1.0 + ((*phase * TAU).sin() - 1.0) * wet;
                        (l * carrier, r * carrier)
                    });
                }
                (PluginKind::Widener, State::Imager(splits)) => {
                    let (width, swap) = (p(im::WIDTH), p(im::SWAP) >= 0.5);
                    let flip = |side: usize| if p(side) >= 0.5 { -1.0 } else { 1.0 };
                    let (flip_l, flip_r) = (flip(im::INVERT_LEFT), flip(im::INVERT_RIGHT));
                    // A constant-power pan, scaled to leave the centre at unity.
                    let (pan_r, pan_l) = ((p(im::PAN) + 1.0) * FRAC_PI_4).sin_cos();
                    let gain = db_to_gain(p(im::GAIN)) * SQRT_2;
                    let bass = (p(im::MONO_BELOW) >= 1.0).then(|| Svf::coefs(svf_g(p(im::MONO_BELOW), sr), SQRT_2));
                    let [left, right] = splits;
                    run(l, r, mix, |_, l, r| {
                        let (l, r) = if swap { (r * flip_l, l * flip_r) } else { (l * flip_l, r * flip_r) };
                        let (mid, side) = ((l + r) * 0.5, (l - r) * 0.5 * width);
                        let (mut l, mut r) = (mid + side, mid - side);
                        if let Some(g) = bass {
                            let ((low_l, high_l), (low_r, high_r)) = (left.split_by(l, g), right.split_by(r, g));
                            let low = (low_l + low_r) * 0.5;
                            (l, r) = (low + high_l, low + high_r);
                        }
                        (l * pan_l * gain, r * pan_r * gain)
                    });
                }
                (PluginKind::PitchShifter, State::Shift(lines, phase, lags)) => {
                    let (ratio, grain, wet) = (key_ratio(p(ps::SEMITONES) + p(ps::CENTS) / 100.0), p(ps::WINDOW) / 1000.0 * sr, p(ps::MIX));
                    let step = (1.0 - ratio) / grain;
                    run(l, r, mix, |_, l, r| {
                        // Two taps half a grain apart, their delay sweeping at the rate that reads the
                        // line `ratio` times as fast; each is faded out while it jumps back to the start.
                        let was = *phase;
                        *phase = wrap(was + step);
                        for (line, x) in lines.iter_mut().zip([l, r]) {
                            line.write(x);
                        }
                        let mut out = (0.0, 0.0);
                        for (tap, half) in [0.0, 0.5].into_iter().enumerate() {
                            let (at, other) = (fract(*phase + half), fract(*phase + 0.5 - half));
                            let base = 1.0 + at * grain;
                            // A tap that has just jumped starts where the sound is in step with what the
                            // other one, now at its loudest, is playing: a steady tone stays whole and on pitch.
                            if !(0.0..1.0).contains(&(fract(was + half) + step)) {
                                let like = 1.0 + other * grain + lags.get(1 - tap).copied().unwrap_or(0.0);
                                let lag = aligned(lines, like.round() as usize, base.round() as usize, sr);
                                if let Some(kept) = lags.get_mut(tap) {
                                    *kept = like - like.round() + base.round() + lag as f32 - base;
                                }
                            }
                            let (delay, gain) = (base + lags.get(tap).copied().unwrap_or(0.0), (at * PI).sin().powi(2));
                            let [dl, dr] = lines.as_ref();
                            out = (out.0 + dl.read(delay) * gain, out.1 + dr.read(delay) * gain);
                        }
                        (l + (out.0 - l) * wet, r + (out.1 - r) * wet)
                    });
                }
                (PluginKind::FreqShifter, State::Sideband(pairs, phase)) => {
                    let (hz, wet) = (p(fs::SHIFT) + p(fs::FINE), p(fs::MIX));
                    let [left, right] = pairs;
                    run(l, r, mix, |_, l, r| {
                        *phase = wrap(*phase + hz / sr);
                        let (sin, cos) = (*phase * TAU).sin_cos();
                        // The signal and its quadrature copy, each times its phase of the carrier: one
                        // sideband adds up and the other cancels, so every partial moves by `hz`.
                        let shift = |(i, q): (f32, f32)| i * cos + q * sin;
                        let (a, b) = (shift(left.process(l)), shift(right.process(r)));
                        (l + (a - l) * wet, r + (b - r) * wet)
                    });
                }
                (PluginKind::Convolution, State::Convolve(sides, fade)) => {
                    // Until its response has been made, the reverb passes the dry signal on.
                    if let Some(wanted) = impulses.get(&slot.plugin) {
                        // Another response than the one playing is gone over to, not switched to: one at a time.
                        match &fade.now {
                            None => fade.now = Some(wanted.clone()),
                            Some(now) if fade.next.is_none() && !Arc::ptr_eq(now, wanted) => {
                                for ((convolver, ..), to) in sides.iter_mut().zip(wanted.iter()) {
                                    convolver.fade_in(to);
                                }
                                (fade.next, fade.gone) = (Some(wanted.clone()), 0.0);
                            }
                            Some(_) => {}
                        }
                        let (delay, wet, faster) = (p(cv::PRE_DELAY) / 1000.0 * sr, p(cv::MIX), 1.0 / (FADE_SECS * sr));
                        // A cut at the end of its range is out of the path.
                        let low = (p(cv::LOW_CUT) > 20.5).then(|| Svf::coefs(svf_g(p(cv::LOW_CUT), sr), SQRT_2));
                        let high = (p(cv::HIGH_CUT) < 19999.0).then(|| Svf::coefs(svf_g(p(cv::HIGH_CUT), sr), SQRT_2));
                        let Fade { now, next, gone } = &mut **fade;
                        let (playing, rising) = (now.as_deref().map_or(&[][..], |now| &now[..]), |side: usize| next.as_ref().and_then(|next| next.get(side)));
                        run(l, r, mix, |_, l, r| {
                            let mut out = [l, r];
                            for (side, ((x, (convolver, line, [rumble, hiss])), response)) in out.iter_mut().zip(sides.iter_mut()).zip(playing).enumerate() {
                                // The mix is how much is sent in, so turning it down leaves the tail to ring out.
                                let sent = *x * wet;
                                let fed = if delay >= 1.0 { line.read(delay) } else { sent };
                                line.write(sent);
                                let mut y = match rising(side) {
                                    Some(to) => convolver.process_fading(response, to, *gone, fed),
                                    None => convolver.process(response, fed),
                                };
                                if let Some(g) = low {
                                    y = rumble.step(y, SQRT_2, g).2;
                                }
                                if let Some(g) = high {
                                    y = hiss.step(y, SQRT_2, g).0;
                                }
                                *x = *x * (1.0 - wet) + y;
                            }
                            *gone = (*gone + faster).min(1.0);
                            (out[0], out[1])
                        });
                        if fade.next.is_some() && fade.gone >= 1.0 {
                            fade.now = fade.next.take();
                            sides.iter_mut().for_each(|(convolver, ..)| convolver.faded());
                        }
                    }
                }
                (PluginKind::Analyser, State::Analyser(analyser)) => {
                    // It only listens: the audio goes on as it came.
                    let smoothing = p(an::SMOOTHING);
                    for (l, r) in l.iter().zip(r.iter()) {
                        analyser.push((l + r) * 0.5, smoothing);
                    }
                }
                (_, State::More(more)) => more.process(&slot.plugin, l, r, &Ctx { key, sr, tempo, song, mix }),
                (PluginKind::Distortion, State::Tone(memory)) => {
                    let (drive, level, curve, wet) = (1.0 + p(0) * 24.0, p(1), p(2) as usize, p(4));
                    // A one-pole low pass from 500 Hz up; fully open it is out of the path.
                    let tone = (p(3) < 1.0).then(|| 1.0 - (-TAU * 500.0 * 40f32.powf(p(3)) / sr).exp());
                    run(l, r, mix, |_, l, r| {
                        let mut out = [l, r].map(|x| saturate(curve, x * drive));
                        if let Some(k) = tone {
                            for (x, z) in out.iter_mut().zip(memory.iter_mut()) {
                                *z += (*x - *z) * k;
                                *z = if z.is_finite() { *z } else { 0.0 };
                                *x = *z;
                            }
                        }
                        (l + (out[0] * level - l) * wet, r + (out[1] * level - r) * wet)
                    });
                }
                _ => {}
            }
            *quiet = if slot.smart_disable && silent(l, r) { quiet.saturating_add(l.len()) } else { 0 };
            if idle {
                rest.still = rest.still.saturating_add(l.len());
                if rest.still >= rest.look {
                    rest.asleep = state.settle(FAINT) && state.restful();
                    rest.look = rest.still.saturating_add(state.size());
                }
            }
        }
        made
    }
}

/// The frames of silence after which a smart-disabled `slot` sleeps. A delay holds sound it has
/// yet to play for as long as its line is, a convolution reverb for as long as its longest
/// response and pre-delay, and a stutter for as long as the slice it may be holding, so they wait
/// that much longer.
fn sleep_after(slot: &EffectSlot, sr: f32) -> usize {
    let memory = match slot.plugin.kind {
        PluginKind::Delay => MAX_DELAY_SECS,
        PluginKind::Convolution => MAX_IMPULSE_SECS + MAX_PRE_DELAY_SECS,
        PluginKind::Stutter => crate::timefx::MAX_SLICE_SECS,
        _ => 0.0,
    };
    ((SLEEP_SECS + memory) * sr) as usize
}

/// The frames by which `slot` delays what passes through it, as it is set: what the mixer makes
/// up for on the paths beside it ([`crate::pdc`]). Only an effect that looks ahead has any, and
/// an installed effect the delay it reports.
pub(crate) fn latency(slot: &EffectSlot, sr: f32, hosts: &crate::Hosts) -> usize {
    match slot.plugin.kind {
        PluginKind::Maximizer if slot.enabled => crate::meter::lookahead(&slot.plugin, sr),
        PluginKind::HostedEffect if slot.enabled => slot.plugin.hosted.as_deref().map_or(0, |h| hosts.delay(h.uid)),
        _ => 0,
    }
}
