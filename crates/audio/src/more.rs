//! The effects with a module of their own ([`crate::timefx`], [`crate::vocoder`], [`crate::lofi`],
//! [`crate::meter`]): what an effect chain keeps of each, what a block tells them, and the one
//! place that hands a block to the right one. Like every effect's memory, theirs is made with the
//! chain ([`More::new`], off the audio thread) and nothing is allocated as they run.

use loopcraft_project::{PPQ, Plugin, PluginKind, envelope_controller as ev};

use crate::lofi::LoFi;
use crate::meter::{Loudness, Maximizer, Peak, Tuner};
use crate::timefx::{Shaper, Stutter};
use crate::vocoder::{Vocoder, Vowel};

/// Where the song is as a block starts, for the effects that follow it rather than a clock of
/// their own: a bounce and the live output then agree, and so do two passes over the same bar.
/// shortcut: a block is taken to run straight on from its first frame, so the one block in which
/// the playhead wraps or a count-in ends is off until its end; hand the effects the block's
/// stretches (as `Renderer::advance` walks them) if that is ever heard.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Song {
    /// The playhead at the block's first frame, in ticks from where the time signature in force
    /// there begins (the start of the song, until a signature marker changes it).
    pub pos: f64,
    /// Ticks a frame; 0 while the song stands still.
    pub tps: f64,
    /// Ticks a bar of that signature.
    pub bar: f64,
    /// Whether the mixer plays with its transport stopped (or counting in), rather than the song
    /// playing or a selection being rendered offline: what makes a sound of its own only while
    /// the song runs (the Lo-Fi's hiss and crackle) is silent then.
    pub stopped: bool,
    /// Whether the song plays at half its tempo ([`crate::Renderer::set_half_speed`]).
    pub slowed: bool,
}

impl Default for Song {
    fn default() -> Self {
        Song { pos: 0.0, tps: 0.0, bar: f64::from(PPQ * 4), stopped: false, slowed: false }
    }
}

/// What a block brings an effect besides its sound.
pub(crate) struct Ctx<'a> {
    /// The insert's sidechain bus.
    pub key: &'a [Vec<f32>; 2],
    pub sr: f32,
    pub tempo: f32,
    pub song: Song,
    /// The slot's own dry/wet.
    pub mix: f32,
}

/// Maps every frame of a block (its index, left, right) to its processed frame, at a dry/wet of
/// `mix`. The one loop every effect runs in, and `f` is compiled into it: no call a frame. Each
/// effect's loop is a function of its own: measured, that is faster than all of them inside the
/// one function that picks the effect.
#[inline(never)]
pub(crate) fn run(l: &mut [f32], r: &mut [f32], mix: f32, mut f: impl FnMut(usize, f32, f32) -> (f32, f32)) {
    for (i, (l, r)) in l.iter_mut().zip(r.iter_mut()).enumerate() {
        let (a, b) = f(i, *l, *r);
        *l += (a - *l) * mix;
        *r += (b - *r) * mix;
    }
}

impl Ctx<'_> {
    /// [`run`] at the slot's mix.
    #[inline]
    pub fn run(&self, l: &mut [f32], r: &mut [f32], f: impl FnMut(usize, f32, f32) -> (f32, f32)) {
        run(l, r, self.mix, f);
    }

    /// Seconds a bar takes at the block's tempo.
    pub fn bar_secs(&self) -> f32 {
        (self.song.bar / f64::from(PPQ)) as f32 * 60.0 / crate::played_tempo(self.tempo)
    }
}

pub(crate) enum More {
    Shaper(Shaper),
    Stutter(Box<Stutter>),
    Vocoder(Box<Vocoder>),
    Vowel(Box<Vowel>),
    LoFi(Box<LoFi>),
    Maximizer(Box<Maximizer>),
    Loudness(Box<Loudness>),
    Tuner(Box<Tuner>),
    Peak(Peak),
    Envelope(Envelope),
}

impl More {
    /// The memory of an effect of `kind` at `sr`; `None` for a kind that is not one of these.
    pub fn new(kind: PluginKind, sr: f32) -> Option<More> {
        Some(match kind {
            PluginKind::VolumeShaper => More::Shaper(Shaper::default()),
            PluginKind::Stutter => More::Stutter(Box::new(Stutter::new(sr))),
            PluginKind::Vocoder => More::Vocoder(Box::default()),
            PluginKind::Formant => More::Vowel(Box::default()),
            PluginKind::LoFi => More::LoFi(Box::new(LoFi::new(sr))),
            PluginKind::Maximizer => More::Maximizer(Box::new(Maximizer::new(sr))),
            PluginKind::Loudness => More::Loudness(Box::new(Loudness::new(sr))),
            PluginKind::Tuner => More::Tuner(Box::new(Tuner::new(sr))),
            PluginKind::PeakController => More::Peak(Peak::default()),
            PluginKind::EnvelopeController => More::Envelope(Envelope::default()),
            _ => return None,
        })
    }

    pub fn process(&mut self, p: &Plugin, l: &mut [f32], r: &mut [f32], ctx: &Ctx) {
        match self {
            More::Shaper(fx) => fx.process(p, l, r, ctx),
            More::Stutter(fx) => fx.process(p, l, r, ctx),
            More::Vocoder(fx) => fx.process(p, l, r, ctx),
            More::Vowel(fx) => fx.process(p, l, r, ctx),
            More::LoFi(fx) => fx.process(p, l, r, ctx),
            More::Maximizer(fx) => fx.process(p, l, r, ctx),
            More::Loudness(fx) => fx.process(l, r, ctx),
            More::Tuner(fx) => fx.process(p, l, r),
            More::Peak(fx) => fx.process(p, l, r, ctx),
            // The notes move it ([`Envelope::follow`]); the sound passes as it is.
            More::Envelope(_) => {}
        }
    }

    /// Lets what has died away in the effect's memory be nothing ([`loopcraft_dsp::settle`]).
    /// Answers whether that memory is empty now.
    pub fn settle(&mut self, floor: f32) -> bool {
        match self {
            More::Vocoder(fx) => fx.settle(floor),
            More::Vowel(fx) => fx.settle(floor),
            More::LoFi(fx) => fx.settle(floor),
            More::Maximizer(fx) => fx.settle(floor),
            More::Loudness(fx) => fx.settle(floor),
            More::Peak(fx) => fx.settle(floor),
            More::Shaper(_) | More::Stutter(_) | More::Tuner(_) | More::Envelope(_) => true,
        }
    }

    /// About how many samples [`More::settle`] looks through.
    pub fn size(&self) -> usize {
        match self {
            More::Vocoder(_) => 512,
            _ => 64,
        }
    }

    /// What a meter has measured up to the last block (see `loopcraft_project::loudness` and
    /// `tuner` for what the numbers are); `None` for an effect that measures nothing.
    pub fn readings(&self) -> Option<&[f32]> {
        match self {
            More::Loudness(fx) => Some(fx.readings()),
            More::Tuner(fx) => Some(fx.readings()),
            _ => None,
        }
    }

    /// The level a controller has followed its input or its notes to; `None` for any other effect.
    pub fn level(&self) -> Option<f32> {
        match self {
            More::Peak(fx) => Some(fx.level()),
            More::Envelope(fx) => Some(fx.level()),
            _ => None,
        }
    }
}

/// The Envelope Controller: an attack, decay, sustain and release that each triggering note starts
/// from where the envelope stands, read once a block by the renderer as the Peak Controller is.
#[derive(Clone, Copy, Default)]
pub(crate) struct Envelope {
    level: f32,
    /// Rising toward the top, until it gets there or the notes are let go.
    rising: bool,
    /// What it listens to ([`Trigger`]), and the frame of the renderer's clock it began to: a note
    /// that started before it, which it never heard start, is not its own ([`Envelope::listen`]).
    listening: Option<(Trigger, f64)>,
}

/// What an Envelope Controller listens to: every note (`None`), or the notes of one channel, by
/// its id (`Some(None)`: a channel that is not there).
pub(crate) type Trigger = Option<Option<u32>>;

impl Envelope {
    /// The level as the last block left it, 0..1.
    pub fn level(&self) -> f32 {
        self.level
    }

    /// Listens to `trigger` from here on, and answers with the frame of the renderer's clock its
    /// notes start from: the one it began to listen to `trigger` at, or `now` as it begins (it is
    /// new, or set to another channel). Notes that started before then never start it or hold it;
    /// those that start from then on (a step or an echo that was waiting included) do.
    pub fn listen(&mut self, trigger: Trigger, now: f64) -> f64 {
        match self.listening {
            Some((heard, since)) if heard == trigger => since,
            _ => {
                (self.listening, self.rising) = (Some((trigger, now)), false);
                now
            }
        }
    }

    /// Runs the envelope over a block of `frames`: `starts(i)` whether a triggering note starts at
    /// frame `i`, `held(i)` whether one is held there.
    pub fn follow(&mut self, p: &Plugin, sr: f32, frames: usize, mut starts: impl FnMut(usize) -> bool, mut held: impl FnMut(usize) -> bool) {
        let frames_of = |ms: f32| (ms / 1000.0 * sr).max(1.0);
        let toward = |ms: f32| 1.0 - (-1.0 / frames_of(ms)).exp();
        let rise = 1.0 / frames_of(p.get(ev::ATTACK));
        let (decay, release, sustain) = (toward(p.get(ev::DECAY)), toward(p.get(ev::RELEASE)), p.get(ev::SUSTAIN).clamp(0.0, 1.0));
        for i in 0..frames {
            // A note may be held from a little after it starts (a sampler's delay): it rises then.
            self.rising |= starts(i);
            if !held(i) {
                self.level -= self.level * release;
            } else if self.rising {
                // The top is where the attack ends, on the frame it gets there.
                self.level = (self.level + rise).min(1.0);
                self.rising = self.level < 1.0;
            } else {
                self.level += (sustain - self.level) * decay;
            }
        }
        self.level = if self.level.is_finite() { self.level.clamp(0.0, 1.0) } else { 0.0 };
    }
}
