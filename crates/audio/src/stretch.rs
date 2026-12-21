//! Sampler audio that follows the project tempo. A sampler with stretch on plays a copy of its
//! sample made as long as the same beats take at the project tempo, pitch-shifted (if asked) by
//! stretching it further by the pitch factor and reading it that much faster. Stretching is slow,
//! so the renderer never does it: whoever owns the renderer makes the copies ([`Stretched::build`];
//! the session does it on a worker, an offline render before its first block) and hands them over,
//! and until they arrive the renderer plays the nearest copy it has.
//!
//! The copies follow the tempo stored in the project, which is the tempo notes play at. An audio
//! clip that lies under a tempo automation clip gets a copy of its own: the part of the sample it
//! plays, stretched along the curve (each stretch of the clip takes the time the song takes
//! there), so its beats stay on the grid while the tempo moves. Such a copy is made from the curve
//! as it stands and found again by it: it is kept while the curve and the clip stay as they are.
//! shortcut: a looping or reversed sampler and a reversed clip keep the stored tempo's copy under
//! a tempo curve; unroll the loop (or mirror the curve) into the clip's copy if that is missed.
//!
//! An audio clip with a stretch of its own (`AudioProps::stretch`, or a pitch it keeps its length
//! at: `AudioProps::keep_length`) plays a copy as well, whatever
//! its sampler's stretch is set to: the sample made that many times as long (on top of what the
//! sampler's own stretch makes of it), with the clip's own pitch in it, so the length holds. Such
//! a copy is found by what it was made as, so clips stretched alike share one. One that only keeps
//! its length at a stretch of 1 follows a tempo curve: its copy along the curve has its pitch in it.
//! shortcut: a clip with a stretch other than 1 does not follow a tempo curve (it keeps the stored
//! tempo's length); bend its copy along the curve too if that is missed.

use std::sync::Arc;

use loopcraft_dsp::{AudioBuffer, MAX_RATIO, Quality};
use loopcraft_project::{AudioProps, CLIP_STRETCH, Clip, ClipSource, PPQ, Plugin, PluginKind, Project, Tick, sampler};

use crate::{SampleBank, key_ratio, sane_tempo, span_time};

/// The ticks between two readings of the tempo along a clip, and the most a clip is read at.
const KNOT: Tick = 12;
const MAX_KNOTS: Tick = 1 << 16;

/// An audio clip under a tempo curve: which one (and the pitch it keeps its length at), the frames
/// of the sample it plays from and to, the frames a tick of it holds, and the seconds of the song
/// from its start to every [`KNOT`] and to its end.
#[derive(Clone, PartialEq)]
struct Bend {
    clip: (u32, Tick, Tick, Tick),
    kept: f64,
    from: f64,
    to: f64,
    per_tick: f64,
    secs: Vec<f64>,
}

impl Bend {
    /// The tick of the clip at knot `i`.
    fn tick(&self, i: usize) -> f64 {
        f64::from(self.clip.2.min((i as Tick).saturating_mul(KNOT)))
    }

    /// The seconds of the song from the clip's start to `tick` of it.
    fn secs_at(&self, tick: f64) -> f64 {
        let i = ((tick.max(0.0) / f64::from(KNOT)) as usize).min(self.secs.len().saturating_sub(2));
        let (Some(a), Some(b)) = (self.secs.get(i), self.secs.get(i + 1)) else { return 0.0 };
        let within = (self.tick(i + 1) - self.tick(i)).max(1.0);
        a + (b - a) * ((tick - self.tick(i)) / within).clamp(0.0, 1.0)
    }

    /// The tick of the clip that plays `secs` after its start.
    fn tick_at(&self, secs: f64) -> f64 {
        let i = self.secs.partition_point(|at| *at <= secs).clamp(1, self.secs.len().max(2) - 1);
        let (Some(a), Some(b)) = (self.secs.get(i - 1), self.secs.get(i)) else { return 0.0 };
        self.tick(i - 1) + (self.tick(i) - self.tick(i - 1)) * if b > a { ((secs - a) / (b - a)).clamp(0.0, 1.0) } else { 0.0 }
    }
}

/// What a copy is made as: `time` times as long and `pitch` times as high, or along a tempo curve.
#[derive(Clone, PartialEq)]
struct Recipe {
    time: f64,
    pitch: f64,
    quality: Quality,
    bend: Option<Bend>,
}

impl Recipe {
    fn make(&self, source: &AudioBuffer) -> AudioBuffer {
        let mut audio = match &self.bend {
            None => loopcraft_dsp::stretch(source, self.time * self.pitch, self.quality),
            Some(bend) => {
                // The clip ends where the sample's region does, if that comes first.
                let ticks = f64::from(bend.clip.2).min((bend.to - bend.from) / bend.per_tick).max(0.0);
                let rate = f64::from(source.sample_rate) * self.pitch;
                let len = ((bend.secs_at(ticks) * rate) as usize).min(source.frames().saturating_mul(MAX_RATIO as usize));
                loopcraft_dsp::warp(source, len, self.quality, |frame| bend.from + bend.tick_at(frame / rate) * bend.per_tick)
            }
        };
        // Read `pitch` times as fast: that is the resampling, done by the voice as it plays.
        audio.sample_rate = (f64::from(audio.sample_rate) * self.pitch).round() as u32;
        audio
    }
}

/// The quality the sampler stretches at.
fn quality(p: &Plugin) -> Quality {
    if p.get(sampler::QUALITY) >= 0.5 { Quality::Rhythmic } else { Quality::Tonal }
}

/// The sampler's own tempo (0 when unknown), its pitch as a factor and its quality, while its stretch is on.
fn stretching(p: &Plugin) -> Option<(f64, f64, Quality)> {
    let on = p.kind == PluginKind::Sampler && p.get(sampler::STRETCH) >= 0.5;
    on.then(|| (f64::from(p.get(sampler::TEMPO)), f64::from(key_ratio(p.get(sampler::PITCH))), quality(p)))
}

/// How a clip with a stretch of its own plays the plugin's sample at `tempo`: what the sampler
/// makes of it, as many times as long again and at the clip's pitch. `None` for a clip without one.
fn own(p: &Plugin, audio: &AudioProps, tempo: f32) -> Option<Recipe> {
    if p.kind != PluginKind::Sampler || !audio.stretched() || (audio.resample && audio.pitch() == 1.0) {
        return None;
    }
    let (time, pitch) = factors(p, tempo).map_or((1.0, 1.0), |whole| (whole.time, whole.pitch));
    let stretch = f64::from(audio.stretch.clamp(CLIP_STRETCH.0, CLIP_STRETCH.1));
    let clip_pitch = if audio.resample { audio.pitch() / stretch } else { audio.pitch() };
    Some(Recipe { time: time * stretch, pitch: pitch * clip_pitch, quality: quality(p), bend: None })
}

/// How the plugin's sample is to play at `tempo`; `None` when it plays as it is.
fn factors(p: &Plugin, tempo: f32) -> Option<Recipe> {
    let (own, pitch, quality) = stretching(p)?;
    let time = if own > 0.0 { own / f64::from(tempo) } else { 1.0 };
    (time != 1.0 || pitch != 1.0).then_some(Recipe { time, pitch, quality, bend: None })
}

/// How `clip` of a channel playing `p` is to play its sample; `None` where the tempo is the stored
/// one from end to end, or the sampler does not follow it.
fn bent(project: &Project, clip: &Clip, channel: u32, p: &Plugin, source: &AudioBuffer) -> Option<Recipe> {
    let (own, pitch, quality) = stretching(p).filter(|(own, ..)| *own > 0.0)?;
    let knots = clip.len.div_ceil(KNOT);
    if p.get(sampler::LOOP) >= 0.5 || p.get(sampler::REVERSE) >= 0.5 || !follows(&clip.audio) || knots > MAX_KNOTS {
        return None;
    }
    let kept = kept(&clip.audio);
    let (start, stored) = (f64::from(clip.start), f64::from(sane_tempo(project.tempo)));
    let (mut secs, mut moved) = (Vec::with_capacity(knots as usize + 1), false);
    secs.push(0.0);
    for knot in 0..knots {
        let (a, b) = (f64::from(knot * KNOT), f64::from(clip.len.min((knot + 1) * KNOT)));
        let time = span_time(project, start + a, start + b);
        moved |= (time * stored / (b - a) - 1.0).abs() > 1e-9;
        secs.push(secs.last().copied().unwrap_or(0.0) + time * 60.0 / f64::from(PPQ));
    }
    let ((lo, hi), _) = sampler::regions(p);
    let (frames, per_tick) = (source.frames() as f64, f64::from(source.sample_rate) * 60.0 / (own * f64::from(PPQ)));
    let (from, to) = (f64::from(lo) * frames + f64::from(clip.offset) * per_tick, f64::from(hi) * frames);
    let bend = Bend { clip: (channel, clip.start, clip.len, clip.offset), kept, from, to, per_tick, secs };
    moved.then_some(Recipe { time: 1.0, pitch: pitch * kept, quality, bend: Some(bend) })
}

/// Whether a clip's own settings let it follow a tempo curve: it plays forwards with no stretch
/// other than 1 (one that only keeps its length at a pitch of its own follows it at that pitch).
fn follows(audio: &AudioProps) -> bool {
    !audio.reversed && !AudioProps { keep_length: false, ..*audio }.stretched()
}

/// The pitch a clip that keeps its length plays its copy at (1 for any other: its voice is tuned).
fn kept(audio: &AudioProps) -> f64 {
    if audio.stretched() { audio.pitch() } else { 1.0 }
}

/// The copies `project` plays: the sample each is made from and how. A clip that keeps its length
/// under a tempo curve has both its copy along the curve and its own (which a performance plays).
fn wanted<'a>(project: &'a Project, bank: &'a SampleBank) -> impl Iterator<Item = (&'a Arc<AudioBuffer>, Recipe)> {
    let tempo = sane_tempo(project.tempo);
    let whole = project.channels.iter().filter_map(move |ch| Some((bank.get(&ch.plugin.sample)?, factors(&ch.plugin, tempo)?)));
    let clips = project.clips.iter().flat_map(move |clip| {
        let ClipSource::Audio { channel } = clip.source else { return [None, None] };
        let Some((plugin, source)) = project.channels.iter().find(|ch| ch.id == channel).and_then(|ch| Some((&ch.plugin, bank.get(&ch.plugin.sample)?))) else {
            return [None, None];
        };
        [bent(project, clip, channel, plugin, source), own(plugin, &clip.audio, tempo)].map(|recipe| Some((source, recipe?)))
    });
    let clips = clips.flatten();
    whole.chain(clips)
}

#[derive(Clone)]
struct Entry {
    source: Arc<AudioBuffer>,
    recipe: Recipe,
    audio: Arc<AudioBuffer>,
}

impl Entry {
    fn is(&self, (source, recipe): &(&Arc<AudioBuffer>, Recipe)) -> bool {
        Arc::ptr_eq(&self.source, source) && self.recipe == *recipe
    }
}

/// The stretched copies of a project's samples: by sample, length, pitch and quality (a sampler
/// that follows the tempo, and an audio clip with a stretch of its own), and for an audio clip
/// under a tempo curve by the clip and the curve.
#[derive(Default)]
pub struct Stretched(Vec<Entry>);

impl Stretched {
    /// Whether these are exactly the copies `project` plays: nothing to make and nothing to drop.
    pub fn fits(&self, project: &Project, bank: &SampleBank) -> bool {
        let wanted: Vec<_> = wanted(project, bank).collect();
        wanted.iter().all(|w| self.0.iter().any(|e| e.is(w))) && self.0.iter().all(|e| wanted.iter().any(|w| e.is(w)))
    }

    /// The copies `project` plays: those of `old` that still serve, the others made here. This is
    /// the slow part (seconds for a long sample), so never call it holding the renderer lock.
    pub fn build(project: &Project, bank: &SampleBank, old: &Stretched) -> Stretched {
        let mut made = Stretched::default();
        for wanted in wanted(project, bank) {
            if made.0.iter().any(|e| e.is(&wanted)) {
                continue;
            }
            let kept = old.0.iter().find(|e| e.is(&wanted)).cloned();
            let (source, recipe) = wanted;
            made.0.push(kept.unwrap_or_else(|| Entry { source: source.clone(), audio: Arc::new(recipe.make(source)), recipe }));
        }
        made
    }

    /// The copy `plugin` plays at `tempo`: while that one is still being made, the nearest in
    /// length and pitch made from the same sample; `None` when the sample plays as it is.
    pub(crate) fn get(&self, plugin: &Plugin, bank: &SampleBank, tempo: f32) -> Option<&Arc<AudioBuffer>> {
        self.nearest(factors(plugin, tempo)?, bank.get(&plugin.sample)?)
    }

    /// The copy a clip with the stretch and pitch of `audio` plays of `plugin`'s sample, as
    /// [`Stretched::get`] finds the sampler's; `None` for a clip with no stretch of its own.
    pub(crate) fn own(&self, plugin: &Plugin, bank: &SampleBank, audio: &AudioProps, tempo: f32) -> Option<&Arc<AudioBuffer>> {
        self.nearest(own(plugin, audio, tempo)?, bank.get(&plugin.sample)?)
    }

    fn nearest(&self, wanted: Recipe, source: &Arc<AudioBuffer>) -> Option<&Arc<AudioBuffer>> {
        let other = |e: &Entry| f64::from(u8::from(e.recipe.quality != wanted.quality));
        let off = |e: &Entry| (e.recipe.time - wanted.time).abs() + (e.recipe.pitch - wanted.pitch).abs() + other(e);
        let whole = self.0.iter().filter(|e| e.recipe.bend.is_none() && Arc::ptr_eq(&e.source, source));
        whole.min_by(|a, b| off(a).total_cmp(&off(b))).map(|e| &e.audio)
    }

    /// The copy `clip` of `channel` plays under its tempo curve, and the seconds of it that have
    /// gone by at `tick` of the clip; `None` when the clip plays what any note of its channel does.
    /// While the copy for a curve just changed is still being made, this is the old curve's.
    pub(crate) fn clip(&self, channel: u32, clip: &Clip, tick: f64) -> Option<(&Arc<AudioBuffer>, f64)> {
        // A placement that cannot follow the curve plays its own copy, however like another it lies.
        if !follows(&clip.audio) {
            return None;
        }
        let bends = self.0.iter().filter_map(|e| Some((&e.audio, e.recipe.bend.as_ref()?)));
        let (audio, bend) = bends.into_iter().find(|(_, bend)| bend.clip == (channel, clip.start, clip.len, clip.offset) && bend.kept == kept(&clip.audio))?;
        Some((audio, bend.secs_at(tick)))
    }
}
