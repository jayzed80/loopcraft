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
use loopcraft_project::{AudioProps, CLIP_STRETCH, Channel, Clip, ClipSource, PPQ, Plugin, PluginKind, Project, Tick, sampler};

use crate::{SampleBank, clock_pieces, key_ratio, sane_tempo};

/// The ticks between two readings of the tempo along a clip, the most a clip is read at, and the
/// most entries its timing holds with the points and steps of the curve.
const KNOT: Tick = 12;
const MAX_KNOTS: Tick = 1 << 16;
const MAX_ENTRIES: usize = 4 * MAX_KNOTS as usize;

/// An audio clip under a tempo curve: which one (and the pitch it keeps its length at), the frames
/// of the sample it plays from and to, the frames a tick of it holds, and the seconds of the song
/// from its start to every [`KNOT`], every point and step of the tempo curve, and its end.
#[derive(Clone, PartialEq)]
struct Bend {
    clip: (u32, Tick, Tick, Tick),
    kept: f64,
    from: f64,
    to: f64,
    per_tick: f64,
    /// (tick of the clip, seconds of the song to it), both rising.
    secs: Vec<(f64, f64)>,
}

impl Bend {
    /// The seconds of the song from the clip's start to `tick` of it.
    fn secs_at(&self, tick: f64) -> f64 {
        let i = self.secs.partition_point(|(at, _)| *at <= tick).clamp(1, self.secs.len().max(2) - 1);
        let (Some(&(t0, a)), Some(&(t1, b))) = (self.secs.get(i - 1), self.secs.get(i)) else { return 0.0 };
        a + (b - a) * if t1 > t0 { ((tick - t0) / (t1 - t0)).clamp(0.0, 1.0) } else { 0.0 }
    }

    /// The tick of the clip that plays `secs` after its start.
    fn tick_at(&self, secs: f64) -> f64 {
        let i = self.secs.partition_point(|(_, at)| *at <= secs).clamp(1, self.secs.len().max(2) - 1);
        let (Some(&(t0, a)), Some(&(t1, b))) = (self.secs.get(i - 1), self.secs.get(i)) else { return 0.0 };
        t0 + (t1 - t0) * if b > a { ((secs - a) / (b - a)).clamp(0.0, 1.0) } else { 0.0 }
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
        audio.sample_rate = self.rate(source);
        audio
    }

    /// The rate the copy is read at, `pitch` times as fast: that is the resampling, done by the voice as it plays.
    fn rate(&self, source: &AudioBuffer) -> u32 {
        (f64::from(source.sample_rate) * self.pitch).round() as u32
    }

    /// The frames of the copy along no tempo curve, and its rate.
    fn size(&self, source: &AudioBuffer) -> (usize, u32) {
        (loopcraft_dsp::stretched_frames(source.frames(), self.time * self.pitch), self.rate(source))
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
    if p.kind != PluginKind::Sampler || !audio.stretched() || audio.resampled() {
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

/// Parts of a marker-cut placement share its tempo-warped copy while it covers their source range.
fn warp_window(clip: &Clip) -> (Tick, Tick, Tick) {
    if let Some(part) = clip.audio.marker_slice
        && let Some((before, after)) = part.shared_warp_trims(clip.offset)
    {
        return (clip.start.saturating_sub(before), clip.len.saturating_add(before).saturating_add(after), part.original_offset);
    }
    (clip.start, clip.len, clip.offset)
}

/// How `clip` of a channel playing `p` is to play its sample; `None` where the tempo is the stored
/// one from end to end, or the sampler does not follow it.
fn bent(project: &Project, clip: &Clip, channel: u32, p: &Plugin, source: &AudioBuffer) -> Option<Recipe> {
    let (own, pitch, quality) = stretching(p).filter(|(own, ..)| *own > 0.0)?;
    let (start, len, offset) = warp_window(clip);
    let knots = len.div_ceil(KNOT);
    if p.get(sampler::LOOP) >= 0.5 || p.get(sampler::REVERSE) >= 0.5 || !follows(&clip.audio) || knots > MAX_KNOTS {
        return None;
    }
    let kept = kept(&clip.audio);
    let ((lo, hi), _) = sampler::regions(p);
    let (frames, per_tick) = (source.frames() as f64, f64::from(source.sample_rate) * 60.0 / (own * f64::from(PPQ)));
    let (from, to) = (f64::from(lo) * frames + f64::from(offset) * per_tick, f64::from(hi) * frames);
    // Only the ticks the sample's region reaches are timed, as [`Recipe::make`] plays them.
    let audible = f64::from(len).min((to - from) / per_tick);
    let (window, start, stored) = ((channel, start, len, offset), f64::from(start), f64::from(sane_tempo(project.tempo)));
    let (mut secs, mut moved) = (vec![(0.0, 0.0)], false);
    for knot in (0..knots).take_while(|knot| f64::from(knot * KNOT) < audible) {
        let (a, b) = (f64::from(knot * KNOT), f64::from(len.min((knot + 1) * KNOT)));
        // A jump of the tempo inside the knot gets an entry of its own: time is a straight line only between them.
        for (end, time) in clock_pieces(project, start + a, start + b) {
            // shortcut: a curve too dense to time within the budget keeps the stored tempo's copy.
            if secs.len() > MAX_ENTRIES {
                return None;
            }
            let (tick, at) = secs.last().copied().unwrap_or_default();
            // Each piece against the stored tempo: jumps that cancel out over a knot still move what lies between.
            moved |= (time * stored * f64::from(PPQ) / 60.0 / (end - start - tick) - 1.0).abs() > 1e-9;
            secs.push((end - start, at + time));
        }
    }
    let bend = Bend { clip: window, kept, from, to, per_tick, secs };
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

/// How an audio clip runs through the frames of its sample ([`Stretched::reading`]).
pub struct Reading {
    /// Loop crossfade in original sample frames, before clamping to half the loop.
    pub loop_crossfade: f64,
    seek: f64,
    play: f64,
    bend: Option<Bend>,
    into: f64,
}

impl Reading {
    /// Whether the clip plays a copy along the song's tempo curve: its ticks are then ticks at the
    /// sample's own tempo, whatever the curve does.
    pub fn follows_curve(&self) -> bool {
        self.bend.is_some()
    }

    /// Source frames sought per tick of trim.
    pub fn seek_per_tick(&self, seconds: f64) -> f64 {
        self.bend.as_ref().map_or(self.seek * seconds, |bend| bend.per_tick)
    }

    /// Seconds from the initial seek to a cue this many source frames ahead.
    pub fn seconds_at(&self, frames: f64) -> Option<f64> {
        match &self.bend {
            None => Some(frames / self.play),
            Some(bend) => {
                let tick = self.into + frames / bend.per_tick;
                (tick < f64::from(bend.clip.2)).then(|| (bend.secs_at(tick) - bend.secs_at(self.into)) / self.play)
            }
        }
    }

    /// Source frames traversed in song seconds since the initial seek.
    pub fn frames_after(&self, seconds: f64) -> f64 {
        self.bend.as_ref().map_or(seconds * self.play, |bend| (bend.tick_at(bend.secs_at(self.into) + seconds * self.play) - self.into) * bend.per_tick)
    }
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
    /// How the renderer reads `source`, the sample of `ch`, for `clip`, an audio clip of that channel.
    pub fn reading(project: &Project, clip: &Clip, ch: &Channel, source: &AudioBuffer) -> Reading {
        let p = &ch.plugin;
        let shift = if p.get(sampler::STRETCH) < 0.5 { p.get(sampler::PITCH) } else { 0.0 };
        let voice = f64::from(key_ratio(ch.pitch + p.get(sampler::TUNE) / 100.0 + shift));
        if let Some(bend) = bent(project, clip, ch.id, p, source).and_then(|recipe| recipe.bend) {
            let into = f64::from(clip.offset.saturating_sub(bend.clip.3));
            let pitch = if clip.audio.stretched() { 1.0 } else { clip.audio.pitch() };
            return Reading { loop_crossfade: 0.0, seek: 0.0, play: voice * pitch, bend: Some(bend), into };
        }
        let tempo = sane_tempo(project.tempo);
        let recipe = own(p, &clip.audio, tempo).or_else(|| factors(p, tempo));
        // A copy is read `pitch` times as fast, and is as long as its stretch and pitch make it, within what the DSP makes.
        let (pitch, long) = recipe.map_or((1.0, 1.0), |r| (r.pitch, (r.time * r.pitch).clamp(1.0 / MAX_RATIO, MAX_RATIO)));
        // Direct resampling and pitch-only changes scale both the seek and the voice's speed.
        let speed = if clip.audio.resampled() || !clip.audio.stretched() { clip.audio.speed() } else { 1.0 };
        let seek = f64::from(source.sample_rate) * pitch / long * speed;
        let copy_rate = (f64::from(source.sample_rate) * pitch).round();
        let loop_crossfade = f64::from(p.get(sampler::CROSSFADE)) / 1000.0 * copy_rate / long;
        // The voice's own pitch speeds the reading up from the seek: the sampler's shift where its stretch is off, its tune, the channel's.
        Reading { loop_crossfade, seek, play: seek * voice, bend: None, into: 0.0 }
    }

    /// The frames and the frames a second of what a clip with the stretch and pitch of `audio`
    /// plays of `source`, the sample of `p`, at the stored `tempo`: those of the copy
    /// [`Stretched::build`] makes for it, or of `source` itself where it plays that.
    pub fn copy_size(p: &Plugin, audio: &AudioProps, tempo: f32, source: &AudioBuffer) -> (usize, u32) {
        let tempo = sane_tempo(tempo);
        own(p, audio, tempo).or_else(|| factors(p, tempo)).map_or((source.frames(), source.sample_rate), |recipe| recipe.size(source))
    }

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

    /// The entries of every clip's timing along its tempo curve.
    #[cfg(test)]
    pub(crate) fn timing_entries(&self) -> usize {
        self.0.iter().filter_map(|e| e.recipe.bend.as_ref()).map(|bend| bend.secs.len()).sum()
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
        let (start, len, offset) = warp_window(clip);
        let bends = self.0.iter().filter_map(|e| Some((&e.audio, e.recipe.bend.as_ref()?)));
        let (audio, bend) = bends.into_iter().find(|(_, bend)| bend.clip == (channel, start, len, offset) && bend.kept == kept(&clip.audio))?;
        Some((audio, bend.secs_at(tick + f64::from(clip.offset.saturating_sub(offset)))))
    }
}
