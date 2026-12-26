//! Working with audio in the playlist: crossfades between audio clips, cutting clips at the
//! playhead, at a sample's transients and around its silences, and what of its sample a clip
//! plays ([`ClipAudio`]); and merging successive automation clips into one. A clip's own gain,
//! fades, stretch and pitch are `playlist.clipProps` (`audioedit.rs`); bouncing and freezing are
//! in `bounce.rs`.

use std::sync::Arc;

use loopcraft_audio::ticks_to_secs;
use loopcraft_dsp::{AudioBuffer, MAX_RATIO};
use loopcraft_project::{
    AudioProps, AutoPoint, AutomationClip, CLIP_STRETCH, Clip, ClipSource, FadeCurve, MAX_POINTS, MAX_TICK, PluginKind, STEP, Target, Tick, sampler,
};
use serde_json::{Value, json};

use crate::arrange::{Bound, Sound, clip_at, clip_list, clips_for_edit, cut, pieces, playhead};
use crate::commands::{Command, cmd, fits_track, flag, missing, num, tick};
use crate::{Error, Result, Session};

pub const COMMANDS: &[Command] = &[
    cmd(
        "playlist.crossfade",
        "Crossfade clips",
        "",
        "",
        "clips (indexes: those of them that overlap or meet) | clip (with its neighbours); curve? (linear|equalPower|sCurve; equalPower), len? (ticks two clips that only meet are made to overlap by, as far as their samples go on; a step)",
        crossfade,
    ),
    cmd("playlist.split", "Split at playhead", "", "", "clips (indexes), tick? (the playhead), alone? (only these, not the rest of their clip groups)", split),
    cmd("playlist.chop", "Chop at transients", "", "", "clip (an audio clip), sensitivity? (0–1: how faint a transient still cuts; 0.5)", chop),
    cmd(
        "playlist.stripSilence",
        "Strip silence",
        "",
        "",
        "clip (an audio clip), threshold? (dB below full scale that counts as silence; -48), min? (the shortest silence taken out, in milliseconds; 100)",
        strip_silence,
    ),
    cmd(
        "playlist.mergeAutomation",
        "Merge automation clips",
        "",
        "",
        "clips (indexes: two or more automation clips of one parameter, each starting where the one before ends), inSight?: one new clip, on the first one's \
         track with its target, plays what they played; their own curves stay as they are for their other clips",
        merge_automation,
    ),
];

/// The most clips one chop or strip leaves.
const MAX_PARTS: usize = 1024;

/// What an audio clip plays of its channel's sample.
pub struct ClipAudio<'a> {
    pub buf: &'a Arc<AudioBuffer>,
    /// The frames of the sample the clip can reach: its sampler's region, end exclusive.
    pub span: (f64, f64),
    /// The frames a tick of the clip runs through, as it is stretched or repitched.
    pub per_tick: f64,
}

impl ClipAudio<'_> {
    /// How long the whole of the sample is as the clip plays it, in ticks.
    pub fn ticks(&self) -> f64 {
        (self.span.1 - self.span.0) / self.per_tick
    }

    /// The frame of the sample at `tick` of what the clip plays (its offset counts from 0).
    pub fn frame(&self, tick: f64) -> f64 {
        self.span.0 + tick * self.per_tick
    }

    /// The loudest sample of `frame`, over the channels.
    fn level(&self, frame: usize) -> f32 {
        self.buf.channels.iter().filter_map(|c| c.get(frame)).fold(0.0, |top, s| top.max(s.abs()))
    }
}

impl Session {
    /// What `clip` plays of its sample; `None` for a clip that is not audio, or whose sample is not loaded.
    /// shortcut: the sampler's own pitch and tempo-following stretch are not counted in, as the
    /// playlist's waveform does not count them; read them here when a clip of such a sampler is cut wrongly.
    pub fn clip_audio(&self, clip: &Clip) -> Option<ClipAudio<'_>> {
        let ClipSource::Audio { channel } = clip.source else { return None };
        let plugin = &self.project.channels.iter().find(|c| c.id == channel)?.plugin;
        let buf = self.sample(&plugin.sample).filter(|buf| buf.frames() > 0)?;
        let ((lo, hi), _) = sampler::regions(plugin);
        let frames = buf.frames() as f64;
        let per_tick = f64::from(buf.sample_rate.max(1)) * ticks_to_secs(&self.project, 1) * clip.audio.speed();
        Some(ClipAudio { buf, span: (f64::from(lo) * frames, f64::from(hi) * frames), per_tick: per_tick.max(1e-9) })
    }

    /// What a reversed audio clip plays of its sample, as it is played: from where its length
    /// reaches (or the sample ends) back to its offset, then silence ([`pieces`] needs it to cut
    /// such a clip). Its channel's pitch speeds it up as the sampler does, and a sampler that
    /// follows the song's tempo plays a copy of it made that much longer.
    pub(crate) fn sound(&self, clip: &Clip) -> Sound {
        if !clip.audio.reversed {
            return Sound::whole(clip);
        }
        let Some(audio) = self.clip_audio(clip) else { return Sound::whole(clip) };
        let (rate, time) = self.sampler_pace(clip);
        let (offset, len) = (f64::from(clip.offset), f64::from(clip.len));
        // (A random start moves all of it on by as much, the end of the region apart.)
        let region = audio.ticks() * time;
        let ahead = self.start_drawn(clip) * region;
        let top = offset + (region - ahead - offset).min(len * rate);
        // One that starts past the end of the region plays nothing, whatever its sampler does.
        let bound = if self.loops_reversed(clip, &audio, region, offset + ahead, top + ahead, rate) {
            Some(Bound::Loop)
        } else {
            (top > offset && self.pitch_moves(clip)).then_some(Bound::Pitch)
        };
        Sound { heard: ((top - offset) / rate).round().clamp(0.0, len) as Tick, top, rate, bound }
    }

    /// How far into its region (as a part of it) the sampler of an audio clip's channel starts it.
    fn start_drawn(&self, clip: &Clip) -> f64 {
        let ClipSource::Audio { channel } = clip.source else { return 0.0 };
        let plugin = self.project.channels.iter().map(|c| (c.id, &c.plugin)).find(|(id, p)| *id == channel && p.kind == PluginKind::Sampler);
        plugin.map_or(0.0, |(_, p)| start_drawn(p))
    }

    /// Whether the sampler of an audio clip's channel moves its pitch as it plays.
    fn pitch_moves(&self, clip: &Clip) -> bool {
        matches!(clip.source, ClipSource::Audio { channel } if self.project.channels.iter().any(|c| c.id == channel && loopcraft_audio::pitch_moves(&c.plugin)))
    }

    /// Whether a reversed clip goes round its sampler's loop: played back from `top` (offset
    /// ticks, of the `ticks` its sampler's region lasts) at `rate` offset ticks a tick, it comes
    /// to the loop's start before its end, and not past its own offset first (there it falls
    /// silent). A sampler that plays its region backwards itself counts its offsets from the end
    /// of the region and turns the clip forwards: there it comes to the loop's end.
    fn loops_reversed(&self, clip: &Clip, audio: &ClipAudio, ticks: f64, offset: f64, top: f64, rate: f64) -> bool {
        let ClipSource::Audio { channel } = clip.source else { return false };
        let Some(plugin) = self.project.channels.iter().find(|c| c.id == channel).map(|c| &c.plugin) else { return false };
        let Some(round) = sampler_loop(&self.project, clip, audio.buf) else { return false };
        let ((lo, hi), _) = sampler::regions(plugin);
        let (lo, hi) = (f64::from(lo), f64::from(hi));
        // The edge of the loop it comes to, as an offset into the region.
        let edge = if plugin.get(sampler::REVERSE) >= 0.5 { hi - round.to } else { round.from - lo } / (hi - lo) * ticks;
        edge >= offset - 1e-6 && edge < top && (top - edge) / rate < f64::from(clip.len)
    }

    /// How the sampler of an audio clip's channel plays its sample, over what [`Session::clip_audio`]
    /// counts: how many times as fast (its channel's pitch, root key as a whole key, tune, what
    /// detune draws, and its own pitch when it does not stretch), and how many times as long the stretched copy a sampler
    /// that follows the song's tempo plays is. `(1, 1)` for any other clip.
    pub fn sampler_pace(&self, clip: &Clip) -> (f64, f64) {
        sampler_pace(&self.project, clip)
    }
}

/// How far into its region (as a part of it) RANDOM START moves an audio clip of sampler `p`: the
/// same each time it plays.
pub fn start_drawn(p: &loopcraft_project::Plugin) -> f64 {
    if p.kind == PluginKind::Sampler { loopcraft_audio::clip_scatter(p).1 } else { 0.0 }
}

/// The loop an audio clip's sampler goes round, in parts of the whole sample.
pub struct Round {
    pub from: f64,
    pub to: f64,
    /// How much of its end crosses over into its start: each pass is that much shorter.
    pub cross: f64,
    /// It goes to and fro (ping-pong) instead of starting over.
    pub bounce: bool,
}

/// The loop the sampler of an audio clip's channel goes round in the copy of its sample (`buf`)
/// the clip plays, as the voice does: `None` with the loop off or too short to play.
pub fn sampler_loop(project: &loopcraft_project::Project, clip: &Clip, buf: &AudioBuffer) -> Option<Round> {
    let ClipSource::Audio { channel } = clip.source else { return None };
    let p = &project.channels.iter().find(|c| c.id == channel)?.plugin;
    let copy = copy_of(project, clip, p);
    // A copy has a whole number of frames.
    let frames = (buf.frames() as f64 * copy.made).round();
    let (a, b, bounce) = loopcraft_audio::loop_of(p, frames)?;
    let cross = if bounce { 0.0 } else { loopcraft_audio::crossfade(p, (a, b), f64::from(buf.sample_rate) * copy.pitch) };
    Some(Round { from: a / frames, to: b / frames, cross: cross / frames, bounce })
}

/// The stretched copy of its sample a clip plays (the sample itself: 1 all through).
struct Copied {
    /// How many times as long it plays, over the clip's own stretch.
    time: f64,
    /// How many times as many frames it has.
    made: f64,
    /// How many times as many of them it plays a second.
    pitch: f64,
}

fn copy_of(project: &loopcraft_project::Project, clip: &Clip, p: &loopcraft_project::Plugin) -> Copied {
    let stretching = p.get(sampler::STRETCH) >= 0.5;
    // That copy is as long as the sample's beats at the song's tempo.
    let (own, tempo) = (f64::from(p.get(sampler::TEMPO)), f64::from(project.tempo));
    let time = if stretching && own > 0.0 && tempo > 0.0 { own / tempo } else { 1.0 };
    let time = if time.is_finite() { time } else { 1.0 };
    // A copy is made at most `MAX_RATIO` times as long (or short) before it is read at
    // its pitch: one asked for more plays shorter (or longer) than its stretch says.
    let pitch = if stretching { (f64::from(p.get(sampler::PITCH)) / 12.0).exp2() } else { 1.0 };
    // (A resampled clip's stretch is the speed its copy is read at, not a part of the copy.)
    let length = f64::from(clip.audio.stretch.clamp(CLIP_STRETCH.0, CLIP_STRETCH.1));
    let stretch = if clip.audio.resample { 1.0 } else { length };
    let own = clip.audio.stretched() && p.kind == PluginKind::Sampler;
    let (asked, pitch) = match own {
        true => (time * stretch * pitch * clip.audio.pitch(), pitch * clip.audio.pitch()),
        false => (time * pitch, pitch),
    };
    if !((stretching || clip.audio.stretched()) && asked.is_finite() && pitch.is_finite() && asked > 0.0) {
        return Copied { time, made: 1.0, pitch: 1.0 };
    }
    let made = asked.clamp(1.0 / MAX_RATIO, MAX_RATIO);
    // (One resampled and repitched as well has that speed in its copy's rate.)
    let read = if own && clip.audio.resample && clip.audio.pitch() != 1.0 { pitch / length } else { pitch };
    Copied { time: time * made / asked, made, pitch: read }
}

/// How the sampler of an audio clip's channel in `project` plays its sample: [`Session::sampler_pace`].
pub fn sampler_pace(project: &loopcraft_project::Project, clip: &Clip) -> (f64, f64) {
    match clip.source {
        ClipSource::Audio { channel } => project.channels.iter().find(|c| c.id == channel).map_or((1.0, 1.0), |c| {
            let p = &c.plugin;
            let root = p.get(sampler::ROOT);
            // The sampler plays a clip at its root key, as a whole key, and puts its pitch in a stretched copy.
            let stretching = p.get(sampler::STRETCH) >= 0.5;
            let shift = if stretching { 0.0 } else { p.get(sampler::PITCH) };
            let semis = f64::from(f32::from(root as u8) - root + c.pitch + p.get(sampler::TUNE) / 100.0 + shift);
            // How far off its pitch DETUNE puts it is the same each time it plays.
            let drawn = if p.kind == PluginKind::Sampler { loopcraft_audio::clip_scatter(p).0 } else { 1.0 };
            (if semis.is_finite() { (semis / 12.0).exp2() * drawn } else { 1.0 }, copy_of(project, clip, p).time)
        }),
        _ => (1.0, 1.0),
    }
}

/// The audio clip the command names, with what it plays: forwards, as the cutting commands need it.
fn forwards<'a>(s: &'a Session, p: &Value, what: &str) -> Result<(usize, Clip, ClipAudio<'a>)> {
    let (i, clip) = clip_at(s, p)?;
    let audio = s.clip_audio(&clip).ok_or_else(|| Error::BadParam(format!("clip {i} is not an audio clip with a sample loaded")))?;
    if clip.audio.reversed {
        return Err(Error::BadParam(format!("clip {i} plays backwards: play it forwards to {what}")));
    }
    Ok((i, clip, audio))
}

pub(crate) fn curve(p: &Value, key: &str) -> Result<Option<FadeCurve>> {
    let named =
        |curve: &Value| serde_json::from_value(curve.clone()).map_err(|_| Error::BadParam(format!("{key} {curve} is not one of linear, equalPower, sCurve")));
    p.get(key).filter(|curve| !curve.is_null()).map(named).transpose()
}

/// Fades each clip out into the one that follows it on its track where the two play the same
/// channel and overlap: the fade out of the one and the fade in of the other take the overlap.
/// Two that only meet are first made to overlap, each by what its sample still holds there.
fn crossfade(s: &mut Session, p: &Value) -> Result<Value> {
    let chosen = if p.get("clips").is_some() { clip_list(s, p)? } else { vec![clip_at(s, p)?.0] };
    let (shape, want) = (curve(p, "curve")?.unwrap_or(FadeCurve::EqualPower), tick(p, "len").unwrap_or(STEP));
    // One clip crosses into its neighbours; of several, those that are both chosen.
    let involved = |a: usize, b: usize| if chosen.len() == 1 { chosen.contains(&a) || chosen.contains(&b) } else { chosen.contains(&a) && chosen.contains(&b) };
    let clips = &s.project.clips;
    let follows = |a: &Clip, b: &Clip| {
        matches!(a.source, ClipSource::Audio { .. })
            && a.source == b.source
            && a.track == b.track
            && b.start > a.start
            && b.start <= a.end()
            && b.end() > a.end()
    };
    let mut pairs = Vec::new();
    for (i, a) in clips.iter().enumerate() {
        let next = clips.iter().enumerate().filter(|(j, b)| follows(a, b) && involved(i, *j)).min_by_key(|(_, b)| b.start);
        let Some((j, b)) = next else { continue };
        // How far the first can play on past its end, and the second start before its start.
        let on = s.clip_audio(a).filter(|_| !a.audio.reversed).map_or(0.0, |audio| audio.ticks() - f64::from(a.offset) - f64::from(a.len));
        let (on, back) = (on.clamp(0.0, f64::from(want)) as Tick, if b.audio.reversed { 0 } else { b.offset.min(want).min(a.len.saturating_sub(1)) });
        let meet = a.end() == b.start;
        let later = if meet { on.min(want / 2).max(want.saturating_sub(back).min(on)) } else { 0 };
        let earlier = if meet { back.min(want - later) } else { 0 };
        let overlap = a.end().saturating_add(later).saturating_sub(b.start - earlier).min(a.len.saturating_add(later)).min(b.len.saturating_add(earlier));
        if overlap > 0 {
            pairs.push((i, j, later, earlier, overlap));
        }
    }
    if pairs.is_empty() {
        let why = "no two audio clips of one channel overlap there, or meet with audio left to cross over";
        return Err(Error::BadParam(format!("{why}: drag one over the other first")));
    }
    let clips = &mut s.edit().clips;
    for &(i, j, later, earlier, overlap) in &pairs {
        if let Some(a) = clips.get_mut(i) {
            a.len = a.len.saturating_add(later).min(MAX_TICK);
            (a.audio.fade_out, a.audio.fade_out_past, a.audio.curve_out) = (overlap, 0, shape);
        }
        if let Some(b) = clips.get_mut(j) {
            (b.start, b.offset, b.len) = (b.start - earlier, b.offset - earlier, b.len.saturating_add(earlier).min(MAX_TICK));
            (b.audio.fade_in, b.audio.curve_in) = (overlap, shape);
        }
    }
    Ok(json!({"crossfades": pairs.iter().map(|(i, j, .., overlap)| json!({"from": i, "to": j, "len": overlap})).collect::<Vec<_>>(), "clips": chosen}))
}

/// Cuts every one of the clips that lies across the playhead in two there.
fn split(s: &mut Session, p: &Value) -> Result<Value> {
    let list = clips_for_edit(s, p, flag(p, "alone")?.unwrap_or(false))?;
    let at = tick(p, "tick").unwrap_or_else(|| playhead(s));
    if !list.iter().any(|i| s.project.clips.get(*i).is_some_and(|c| c.start < at && at < c.end())) {
        return Err(Error::BadParam(format!("none of the clips lies across tick {at}: put the playhead inside one")));
    }
    let clips = cut(s, &list, &[at])?;
    Ok(json!({"tick": at, "clips": clips}))
}

/// Cuts clip `i` at the song ticks `cuts` and answers with the clips it is now.
fn parts(s: &mut Session, i: usize, mut cuts: Vec<Tick>) -> Result<Value> {
    cuts.sort_unstable();
    cuts.dedup();
    if cuts.len() >= MAX_PARTS {
        return Err(Error::BadParam(format!("that would cut the clip into {} parts: {MAX_PARTS} is the most", cuts.len() + 1)));
    }
    Ok(json!({"clips": cut(s, &[i], &cuts)?}))
}

/// Cuts an audio clip at the transients of its sample: each part starts on a hit.
fn chop(s: &mut Session, p: &Value) -> Result<Value> {
    let (i, clip, audio) = forwards(s, p, "chop it")?;
    let floor = 1.0 - num(p, "sensitivity").unwrap_or(0.5).clamp(0.0, 1.0) as f32;
    // The sample's transients are kept with it; one that is not there (it was never registered) is looked through here.
    let ClipSource::Audio { channel } = clip.source else { return Err(Error::BadParam(format!("clip {i} is not an audio clip"))) };
    let kept = s.project.channels.iter().find(|c| c.id == channel).and_then(|c| s.bank.onsets.get(&c.plugin.sample)).cloned();
    let onsets = kept.unwrap_or_else(|| loopcraft_dsp::onsets(audio.buf).into());
    let at = |frame: usize| ((frame as f64 - audio.span.0) / audio.per_tick - f64::from(clip.offset)).round() + f64::from(clip.start);
    let inside = |at: &f64| *at > f64::from(clip.start) && *at < f64::from(clip.end());
    let cuts: Vec<Tick> = onsets.iter().filter(|o| o.strength >= floor).map(|o| at(o.frame)).filter(inside).map(|at| at as Tick).collect();
    if cuts.is_empty() {
        return Err(Error::BadParam("no transient that strong lies inside the clip: raise the sensitivity".into()));
    }
    parts(s, i, cuts)
}

/// Takes the silent stretches out of an audio clip: what sounds stays where it is, as clips of its own.
fn strip_silence(s: &mut Session, p: &Value) -> Result<Value> {
    let (i, clip, audio) = forwards(s, p, "strip its silence")?;
    let floor = loopcraft_dsp::db_to_gain(num(p, "threshold").unwrap_or(-48.0).clamp(-120.0, 0.0) as f32);
    let least = (num(p, "min").unwrap_or(100.0).clamp(1.0, 60_000.0) / 1000.0 * f64::from(audio.buf.sample_rate)).max(1.0) as usize;
    // The frames the clip plays; past the end of the sample it plays nothing.
    let (from, to) = (audio.frame(f64::from(clip.offset)), audio.frame(f64::from(clip.offset) + f64::from(clip.len)));
    let (from, to) = (from.max(0.0) as usize, to.max(0.0) as usize);
    let sounds = |frame: usize| frame < audio.span.1 as usize && audio.level(frame) >= floor;
    // The song tick a frame plays at: a silence loses only the ticks that lie wholly in it.
    let tick_of = |frame: usize| (frame as f64 - audio.span.0) / audio.per_tick - f64::from(clip.offset) + f64::from(clip.start);
    let (mut kept, mut at, mut quiet) = (Vec::new(), clip.start, None);
    for frame in (from..to).chain(std::iter::once(usize::MAX)) {
        match (frame != usize::MAX && !sounds(frame), quiet) {
            (true, None) => quiet = Some(frame),
            (false, Some(since)) => {
                let until = frame.min(to);
                let (start, end) = ((tick_of(since).ceil() as Tick).max(clip.start), (tick_of(until).floor() as Tick).min(clip.end()));
                // A silence that runs to the end of the clip takes the end with it.
                let end = if until == to { clip.end() } else { end };
                if until - since >= least && end > start {
                    kept.push((at, start));
                    at = end;
                }
                quiet = None;
            }
            _ => {}
        }
    }
    kept.push((at, clip.end()));
    kept.retain(|(start, end)| end > start);
    // What went: the gaps between what is left, and an end that no longer reaches the clip's.
    let whole = usize::from(kept.first().is_some_and(|(start, _)| *start == clip.start)) + usize::from(kept.last().is_some_and(|(_, end)| *end == clip.end()));
    let silences = (kept.len() + 1).saturating_sub(whole);
    if kept.is_empty() {
        return Err(Error::BadParam(format!("clip {i} is silent from end to end: delete it instead")));
    }
    if kept == [(clip.start, clip.end())] {
        return Ok(json!({"clips": [i], "removed": 0}));
    }
    if kept.len() > MAX_PARTS {
        return Err(Error::BadParam(format!("that would leave {} clips: {MAX_PARTS} is the most; ask for longer silences", kept.len())));
    }
    let mut left = kept.iter().flat_map(|(start, end)| pieces(&clip, Sound::whole(&clip), *start, *end));
    let clips = &mut s.edit().clips;
    if let (Some(first), Some(head)) = (clips.get_mut(i), left.next()) {
        *first = head;
    }
    let made = clips.len();
    clips.extend(left);
    Ok(json!({"clips": std::iter::once(i).chain(made..clips.len()).collect::<Vec<_>>(), "removed": silences}))
}

/// Puts one new automation clip in place of successive ones of one parameter: its curve is the
/// part of each one's curve that played, where it played. Their own curves are left as they are,
/// so their other clips play on as before. Only what one clip can play exactly is merged: between
/// two clips the parameter is back at its stored value, which no curve holds; an edge inside a
/// bent or stepped stretch would squeeze its shape; and where clips of the parameter overlap, the
/// later one in the list wins, so the new clip takes a place in the list that keeps who wins.
fn merge_automation(s: &mut Session, p: &Value) -> Result<Value> {
    let list = clip_list(s, p)?;
    let project = &s.project;
    let mut chosen = Vec::new();
    for &i in &list {
        let clip = project.clips.get(i).ok_or_else(|| missing("clip", i))?;
        let ClipSource::Automation { index } = clip.source else { return Err(Error::BadParam(format!("clip {i} is not an automation clip"))) };
        let curve = project.automation.get(index).ok_or_else(|| missing("automation clip", index))?;
        if curve.points.is_empty() {
            return Err(Error::BadParam(format!("clip {i}'s curve has no points")));
        }
        if curve.lfo.on {
            return Err(Error::BadParam(format!("clip {i}'s curve has an LFO: switch it off to merge the clip")));
        }
        // Whether `edge` lies inside a stretch whose shape a shorter stretch would not keep (a straight line or a hold keeps it).
        let squeezed = |edge: Tick| {
            let after = curve.points.partition_point(|pt| pt.tick <= edge);
            let (from, to) = (after.checked_sub(1).and_then(|i| curve.points.get(i)), curve.points.get(after));
            from.zip(to).is_some_and(|(a, _)| a.tick < edge && !a.straight() && !a.mode.held())
        };
        if squeezed(clip.offset) || squeezed(clip.offset.saturating_add(clip.len)) {
            return Err(Error::BadParam(format!(
                "clip {i} starts or ends inside a curved or stepped stretch of its curve, which merging would reshape: move that edge onto a point first"
            )));
        }
        chosen.push((i, clip.clone(), curve));
    }
    chosen.sort_by_key(|(_, clip, _)| clip.start);
    // Discard only the automatically added time that the following clip
    // already plays over. A real overlap or a tail that resumes still matters.
    for i in 1..chosen.len() {
        let (left, right) = chosen.split_at_mut(i);
        let (Some((_, clip, _)), Some((_, next, _))) = (left.last_mut(), right.first()) else { continue };
        if clip.start < next.start
            && next.start < clip.end()
            && next.end() >= clip.end()
            && clip.automation_tail_start(project).is_some_and(|tail| tail <= next.start)
            && next.automation_tail_start(project).is_none_or(|tail| tail >= clip.end())
        {
            clip.len = next.start - clip.start;
        }
    }
    let (Some(&(at, ref first, head)), Some((_, last, _)), true) = (chosen.first(), chosen.last(), chosen.len() > 1) else {
        return Err(Error::BadParam("merging takes two or more automation clips".into()));
    };
    for pair in chosen.windows(2) {
        let [(i, a, _), (j, b, curve)] = pair else { continue };
        if curve.target != head.target {
            return Err(Error::BadParam(format!("clip {j} drives another parameter than clip {at}")));
        }
        if (curve.min, curve.max) != (head.min, head.max) {
            return Err(Error::BadParam(format!("clip {j} has a different output range from clip {at}: merging requires matching Min and Max settings")));
        }
        if b.start != a.end() {
            return Err(Error::BadParam(format!("clip {j} does not start where clip {i} ends: only clips that meet are merged")));
        }
        // The merged clip lies on the first one's track: one on a muted track would start or stop playing.
        if project.track_audible(b.track) != project.track_audible(a.track) {
            return Err(Error::BadParam(format!("clip {j} lies on a muted track and clip {i} does not, or the other way round")));
        }
        if b.muted != a.muted {
            return Err(Error::BadParam(format!("clip {j} is muted and clip {i} is not, or the other way round")));
        }
    }
    // Song time is summed between the ticks where tempo clips start, end and have points (those of their
    // whole curves, inside the clip or not), and under a bent or stepped curve in steps from its clip's
    // start. A merge moves such ticks: under straight lines and holds alone time is exact wherever they fall.
    if head.target == Target::Tempo {
        let bent = project.clips.iter().enumerate().find(|(_, c)| {
            matches!(c.source, ClipSource::Automation { index } if project.automation.get(index).is_some_and(|a| {
                a.target == Target::Tempo && (a.lfo.on || !a.points.iter().all(|pt| pt.straight() || pt.mode.held()))
            }))
        });
        if let Some((u, _)) = bent {
            return Err(Error::BadParam(format!(
                "clip {u} is a tempo clip with curved or stepped stretches, and merging tempo clips could change the song's timing: only straight and held tempo curves are merged"
            )));
        }
    }
    let (start, len) = (first.start, last.end() - first.start);
    if len > MAX_TICK {
        return Err(Error::BadParam(format!("together the clips are {len} ticks long: a clip lasts at most {MAX_TICK}")));
    }
    // The merged clip goes before clip `q` of the list as it is: after every other clip of the parameter
    // that one of them played over, and before every one that played over one of them. A clip that is
    // muted, or on a muted track, plays over nothing.
    let (mut lo, mut hi) = (0, project.clips.len());
    let of_target = |c: &Clip| {
        !c.muted
            && project.track_audible(c.track)
            && matches!(c.source, ClipSource::Automation { index } if project.automation.get(index).is_some_and(|a| a.target == head.target))
    };
    for (u, other) in project.clips.iter().enumerate().filter(|(u, c)| list.binary_search(u).is_err() && of_target(c)) {
        let other_tail = other.automation_tail_start(project).unwrap_or(other.end());
        for (k, clip, _) in chosen.iter().filter(|(_, clip, _)| other.start < clip.end() && clip.start < other.end()) {
            let (from, to) = (other.start.max(clip.start), other.end().min(clip.end()));
            let tail = clip.automation_tail_start(project).unwrap_or(clip.end());
            // The merged clip plays in ordinary list order throughout. Where both
            // were ordinary, keep that order. Where only our tail played, it yielded.
            if from < other_tail {
                if u > *k || tail < to.min(other_tail) {
                    hi = hi.min(u);
                }
                if u < *k && from < tail {
                    lo = lo.max(u + 1);
                }
            }
            // An outside tail cannot win over the interior of the merged clip.
            if u > *k && tail.max(other_tail) < to {
                return Err(Error::BadParam("merging would change which overlapping final jump plays".into()));
            }
        }
    }
    if lo > hi {
        return Err(Error::BadParam(
            "other clips of the parameter overlap these, one playing over one of them and under another: one clip cannot keep both".into(),
        ));
    }
    let q = at.clamp(lo, hi);
    let mut points: Vec<AutoPoint> = Vec::new();
    for (_, clip, curve) in &chosen {
        let (from, to) = (clip.offset, clip.offset.saturating_add(clip.len));
        let at = |tick: Tick| (clip.start - first.start).saturating_add(tick - from);
        let level = |tick: Tick| curve.curve_at(f64::from(tick)).unwrap_or(0.0);
        // The point whose stretch the clip starts in gives the start its shape.
        let shaped = curve.points.iter().rev().find(|pt| pt.tick <= from);
        let level_from = level(from);
        let start = AutoPoint {
            tick: at(from),
            value: shaped.filter(|pt| pt.tick == from).map_or(level_from, |pt| pt.value),
            exact: false,
            ..shaped.copied().unwrap_or_default()
        };
        // A flipped jump can have a distinct level exactly on the first tick.
        let exact = (start.value != level_from).then(|| AutoPoint { exact: true, ..AutoPoint::at(at(from), level_from) });
        // Where two clips meet at one level, one point does.
        if points.last().is_some_and(|end| end.tick == start.tick && end.value == exact.unwrap_or(start).value) {
            points.pop();
        }
        // Counted before anything is copied: many clips of a dense curve would otherwise take a lot of memory first.
        let inside = curve.points.iter().filter(|pt| pt.tick > from && pt.tick < to).count();
        if points.len() + inside + 2 + usize::from(exact.is_some()) > MAX_POINTS {
            return Err(Error::BadParam(format!("the merged curve would have more than {MAX_POINTS} points, the most an automation clip holds")));
        }
        points.extend(exact);
        points.push(start);
        points.extend(curve.points.iter().filter(|pt| pt.tick > from && pt.tick < to).map(|pt| AutoPoint { tick: at(pt.tick), ..*pt }));
        // A clip that ends on a jump (two points at one tick) ends at the level it arrives at, not the one it jumps to.
        let arrives = curve.points.iter().find(|pt| pt.tick >= to).filter(|pt| pt.tick == to).map_or_else(|| level(to), |pt| pt.value);
        points.push(AutoPoint::at(at(to), arrives));
    }
    let source = ClipSource::Automation { index: project.automation.len() };
    fits_track(project, first.track, &source)?;
    // As `playlist.addClip` places a clip: one as long as its curve (or a bar) follows its end.
    let trimmed = len != len.max(project.bars().at(start).len);
    let placed = Clip { start, len, offset: 0, source, audio: AudioProps { automation_trimmed: Some(trimmed), ..AudioProps::default() }, ..first.clone() };
    let merged = AutomationClip {
        name: head.name.clone(),
        color: head.color,
        target: head.target.clone(),
        min: head.min,
        max: head.max,
        points,
        ..AutomationClip::default()
    };
    let made = project.automation.len();
    let project = s.edit();
    project.automation.push(merged);
    let (mut placed, was) = (Some(placed), std::mem::take(&mut project.clips));
    for (u, clip) in was.into_iter().enumerate() {
        if u == q {
            project.clips.extend(placed.take());
        }
        if list.binary_search(&u).is_err() {
            project.clips.push(clip);
        }
    }
    project.clips.extend(placed);
    let clip = q - list.iter().filter(|i| **i < q).count();
    Ok(json!({"clips": [clip], "automation": made}))
}

#[cfg(test)]
mod tests {
    use loopcraft_project::{Channel, Plugin, PluginKind};

    use super::*;

    const RATE: u32 = 9600;

    #[test]
    fn a_reversed_clip_cut_in_two_plays_what_it_played() {
        use loopcraft_audio::{PlayMode, render_offline};
        // Two seconds of sample, quiet then loud: played backwards, the loud second comes first.
        let second = RATE as usize;
        let sample = (0..2 * second).map(|i| (i as f32 * 0.3).sin() * if i < second { 0.05 } else { 0.5 }).collect();
        let (mut s, i) = session(sample);
        run(&mut s, "playlist.addClip", json!({"audio": i, "track": 0, "start": 0, "len": 192}));
        run(&mut s, "playlist.clipProps", json!({"clip": 0, "reversed": true}));
        // How loud each second of the song is, away from its edges.
        let seconds = |s: &Session| {
            let out = render_offline(s.project.clone(), s.bank(), RATE, PlayMode::Song, 0.0);
            let level = |from: usize| {
                let part = out.channels[0].get(from + second / 10..from + second * 9 / 10).unwrap_or_default();
                (part.iter().map(|x| x * x).sum::<f32>() / part.len().max(1) as f32).sqrt()
            };
            (level(0), level(second))
        };
        let whole = seconds(&s);
        assert!(whole.0 > 0.2 && whole.1 < 0.05, "loud, then quiet: {whole:?}");

        // Sliced, each half still plays its own second.
        run(&mut s, "playlist.sliceClip", json!({"clip": 0, "tick": 96}));
        let halves = seconds(&s);
        assert!((halves.0 - whole.0).abs() < 0.01 && (halves.1 - whole.1).abs() < 0.01, "{whole:?} became {halves:?}");
        assert_eq!(shapes(&s), [(0, 96, 96), (96, 96, 0)], "a reversed part keeps the end of what it plays");

        // Deleting the first beat leaves the quiet second, now at the song's start.
        run(&mut s, "edit.undo", json!({}));
        run(&mut s, "playlist.deleteSpace", json!({"tick": 0, "len": 96}));
        let left = seconds(&s);
        assert!((left.0 - whole.1).abs() < 0.01, "the quiet second stays: {left:?}");
    }

    #[test]
    fn a_reversed_clip_longer_than_its_sample_cut_in_two_plays_what_it_played() {
        use loopcraft_audio::{PlayMode, render_offline};
        let second = RATE as usize;
        let sample = (0..2 * second).map(|i| (i as f32 * 0.3).sin() * if i < second { 0.05 } else { 0.5 }).collect();
        let (mut s, i) = session(sample);
        // A second longer than its sample: played backwards, it is loud, then quiet, then silent.
        run(&mut s, "playlist.addClip", json!({"audio": i, "track": 0, "start": 0, "len": 288}));
        run(&mut s, "playlist.clipProps", json!({"clip": 0, "reversed": true}));
        // How loud each second of the song is, away from its edges.
        // (A second the song no longer reaches is missing, not silent.)
        let seconds = |s: &Session| -> Vec<Option<f32>> {
            let out = render_offline(s.project.clone(), s.bank(), RATE, PlayMode::Song, 0.0);
            let level = |from: usize| {
                let part = out.channels[0].get(from + second / 10..from + second * 9 / 10)?;
                Some((part.iter().map(|x| x * x).sum::<f32>() / part.len().max(1) as f32).sqrt())
            };
            (0..3).map(|n| level(n * second)).collect()
        };
        let whole: Vec<f32> = seconds(&s).into_iter().flatten().collect();
        assert!(whole.len() == 3 && whole[0] > 0.2 && whole[1] > 0.01 && whole[1] < 0.05 && whole[2] < 0.001, "loud, quiet, then silent: {whole:?}");

        // Sliced in the sound or in the silence after it, each part still plays what it played,
        // and the parts still reach the clip's end.
        for at in [48, 96, 240] {
            let sliced = run(&mut s, "playlist.sliceClip", json!({"clip": 0, "tick": at}));
            // It answers with the part that starts at the cut, and lists every new part.
            let starts = |key: &str| sliced[key].as_u64().and_then(|c| s.project.clips.get(c as usize)).map(|c| c.start);
            assert_eq!(starts("clip"), Some(at), "sliced at {at}: {sliced} {:?}", shapes(&s));
            assert_eq!(sliced["clips"].as_array().map(Vec::len), Some(s.project.clips.len() - 1), "sliced at {at}: {sliced}");
            let parts = seconds(&s);
            assert!(parts.iter().zip(&whole).all(|(a, b)| a.is_some_and(|a| (a - b).abs() < 0.01)), "sliced at {at}: {whole:?} became {parts:?}");
            assert_eq!(s.project.clips.iter().map(Clip::end).max(), Some(288), "sliced at {at}: {:?}", shapes(&s));
            run(&mut s, "edit.undo", json!({}));
        }

        // Deleting the first beat leaves the quiet second, then the silence.
        run(&mut s, "playlist.deleteSpace", json!({"tick": 0, "len": 96}));
        let left = seconds(&s);
        assert!(left[0].is_some_and(|l| (l - whole[1]).abs() < 0.01) && left[1].is_some_and(|l| l < 0.001), "the quiet second stays: {left:?}");
    }

    #[test]
    fn a_reversed_clip_round_its_samplers_loop_is_left_whole() {
        use loopcraft_audio::{PlayMode, render_offline};
        let second = RATE as usize;
        let sample = (0..2 * second).map(|i| (i as f32 * 0.3).sin() * if i < second { 0.05 } else { 0.5 }).collect();
        let (mut s, i) = session(sample);
        // The sampler loops the quiet first half of the sample.
        let plugin = &mut s.edit().channels[i].plugin;
        assert!(plugin.set(sampler::LOOP, 1.0) && plugin.set(sampler::LOOP_START, 0.0) && plugin.set(sampler::LOOP_END, 0.5));
        run(&mut s, "playlist.addClip", json!({"audio": i, "track": 0, "start": 0, "len": 288}));
        run(&mut s, "playlist.clipProps", json!({"clip": 0, "reversed": true}));
        let seconds = |s: &Session| -> Vec<f32> {
            let out = render_offline(s.project.clone(), s.bank(), RATE, PlayMode::Song, 0.0);
            let level = |from: usize| {
                let part = out.channels[0].get(from + second / 10..from + second * 9 / 10).unwrap_or_default();
                (part.iter().map(|x| x * x).sum::<f32>() / part.len().max(1) as f32).sqrt()
            };
            (0..3).map(|n| level(n * second)).collect()
        };
        // Loud, quiet, then round the quiet loop again: the third second sounds.
        let whole = seconds(&s);
        assert!(whole[0] > 0.2 && whole[1] > 0.01 && whole[1] < 0.05 && whole[2] > 0.01, "loud, quiet, quiet again: {whole:?}");
        // Cut in its first second, in its sound, or by a time edit through it: no part could play
        // what it plays from there, so it stays whole and sounds as it did.
        let before = s.project.clips.clone();
        for (id, p) in [
            ("playlist.sliceClip", json!({"clip": 0, "tick": 48})),
            ("playlist.sliceClip", json!({"clip": 0, "tick": 240})),
            ("playlist.deleteSpace", json!({"tick": 0, "len": 48})),
            ("playlist.insertSpace", json!({"tick": 48, "len": 48})),
            ("playlist.cutTime", json!({"start": 0, "end": 48})),
            ("playlist.copyTime", json!({"start": 48, "end": 96})),
        ] {
            let err = s.execute(id, &p).expect_err(id);
            assert!(format!("{err:?}").contains("loop"), "{id}: {err:?}");
            assert_eq!(s.project.clips, before, "{id} {p}");
        }
        assert_eq!(seconds(&s), whole);
        // A time edit that leaves it whole still goes ahead.
        run(&mut s, "playlist.insertSpace", json!({"tick": 0, "len": 96}));
        assert_eq!(s.project.clips.iter().map(|c| (c.start, c.len)).collect::<Vec<_>>(), [(96, 288)]);
        run(&mut s, "edit.undo", json!({}));
        // With the loop off, it falls silent after its first pass and is cut as any other.
        assert!(s.edit().channels[i].plugin.set(sampler::LOOP, 0.0));
        run(&mut s, "playlist.sliceClip", json!({"clip": 0, "tick": 48}));
        assert!(s.project.clips.len() > 1);
    }

    #[test]
    fn a_reversed_clip_whose_sampler_moves_its_pitch_is_left_whole() {
        let (env, decay, lfo) = (sampler::PITCH_ENV, sampler::PITCH_DECAY, sampler::LFO_PITCH);
        let cases = [
            (vec![(env, 12.0), (decay, 1.0)], true),
            (vec![(env, -12.0), (decay, 1.0)], true),
            (vec![(lfo, 2.0), (sampler::LFO_RATE, 1.0)], true),
            // An envelope of no depth, or an LFO that leaves the pitch alone, moves nothing.
            (vec![(decay, 1.0)], false),
            (vec![(sampler::LFO_RATE, 1.0)], false),
        ];
        for (set, moves) in cases {
            let (mut s, i) = session((0..4 * RATE as usize).map(|i| (i as f32 * 0.02).sin() * 0.5).collect());
            assert!(set.iter().all(|(p, v)| s.edit().channels[i].plugin.set(*p, *v)));
            run(&mut s, "playlist.addClip", json!({"audio": i, "track": 0, "start": 0, "len": 192}));
            run(&mut s, "playlist.clipProps", json!({"clip": 0, "reversed": true}));
            let whole = wave(&s);
            let cut = s.execute("playlist.sliceClip", &json!({"clip": 0, "tick": 96}));
            let off = apart(&whole, &s);
            assert!(cut.is_err() == moves && off < 0.02, "{set:?}: {off} off, {cut:?}");
            assert!(cut.map_or_else(|e| format!("{e:?}").contains("pitch"), |_| true), "{set:?}: it says why");
            // One that starts past the end of its sample is silent: it is cut as any other.
            s.edit().clips = vec![Clip { offset: 960, len: 192, ..s.project.clips[0].clone() }];
            run(&mut s, "playlist.sliceClip", json!({"clip": 0, "tick": 96}));
        }
    }

    #[test]
    fn a_reversed_clip_whose_loop_is_too_short_to_play_is_cut_as_any_other() {
        // Under two frames of the sample, or two that a stretched copy makes four.
        for (end, stretch, loops) in [(0.250_030_52, 1.0, false), (0.2501, 1.0, false), (0.2501, 2.0, true), (0.2502, 1.0, true)] {
            let (mut s, i) = session((0..2 * RATE as usize).map(|i| (i as f32 * 0.02).sin() * 0.5).collect());
            let plugin = &mut s.edit().channels[i].plugin;
            assert!(plugin.set(sampler::LOOP, 1.0) && plugin.set(sampler::LOOP_START, 0.25) && plugin.set(sampler::LOOP_END, end));
            run(&mut s, "playlist.addClip", json!({"audio": i, "track": 0, "start": 0, "len": 288}));
            run(&mut s, "playlist.clipProps", json!({"clip": 0, "reversed": true, "stretch": stretch}));
            let whole = wave(&s);
            let cut = s.execute("playlist.sliceClip", &json!({"clip": 0, "tick": 96}));
            assert_eq!(cut.is_err(), loops, "a loop to {end} stretched {stretch}: {cut:?}");
            if stretch == 1.0 {
                let off = apart(&whole, &s);
                assert!(off < 0.02, "a loop to {end}: {off} off");
            }
        }
    }

    #[test]
    fn a_loop_is_measured_in_the_whole_frames_of_the_copy_the_clip_plays() {
        // Half of 9,601 frames is a copy of 4,801: a loop of 2.0001 frames there, 1.9999 in 4,800.5.
        let (mut s, i) = session((0..RATE as usize + 1).map(|i| (i as f32 * 0.02).sin() * 0.5).collect());
        let plugin = &mut s.edit().channels[i].plugin;
        assert!(plugin.set(sampler::LOOP, 1.0) && plugin.set(sampler::LOOP_START, 0.0) && plugin.set(sampler::LOOP_END, 0.000_416_6));
        run(&mut s, "playlist.addClip", json!({"audio": i, "track": 0, "start": 0, "len": 288}));
        run(&mut s, "playlist.clipProps", json!({"clip": 0, "reversed": true, "stretch": 0.5}));
        let clip = s.project.clips[0].clone();
        let audio = s.clip_audio(&clip).unwrap();
        assert_eq!(loopcraft_dsp::stretch(audio.buf, 0.5, loopcraft_dsp::Quality::Tonal).frames(), 4801);
        assert!(sampler_loop(&s.project, &clip, audio.buf).is_some(), "the voice plays this loop");
    }

    #[test]
    fn a_reversed_clip_on_a_pitched_channel_cut_in_two_plays_what_it_played() {
        use loopcraft_audio::{PlayMode, render_offline};
        let second = RATE as usize;
        let sample = (0..2 * second).map(|i| (i as f32 * 0.3).sin() * if i < second { 0.05 } else { 0.5 }).collect();
        let (mut s, i) = session(sample);
        // An octave up the sample takes a second: backwards, loud then quiet, then a silent second.
        s.edit().channels[i].pitch = 12.0;
        run(&mut s, "playlist.addClip", json!({"audio": i, "track": 0, "start": 0, "len": 192}));
        run(&mut s, "playlist.clipProps", json!({"clip": 0, "reversed": true}));
        let halves = |s: &Session| -> Vec<Option<f32>> {
            let out = render_offline(s.project.clone(), s.bank(), RATE, PlayMode::Song, 0.0);
            let half = second / 2;
            let level = |from: usize| {
                let part = out.channels[0].get(from + half / 10..from + half * 9 / 10)?;
                Some((part.iter().map(|x| x * x).sum::<f32>() / part.len().max(1) as f32).sqrt())
            };
            (0..4).map(|n| level(n * half)).collect()
        };
        let whole: Vec<f32> = halves(&s).into_iter().flatten().collect();
        assert!(whole.len() == 4 && whole[0] > 0.2 && whole[1] > 0.01 && whole[1] < 0.05 && whole[2] < 0.001 && whole[3] < 0.001, "{whole:?}");
        for at in [48, 96, 144] {
            run(&mut s, "playlist.sliceClip", json!({"clip": 0, "tick": at}));
            let parts = halves(&s);
            assert!(parts.iter().zip(&whole).all(|(a, b)| a.is_some_and(|a| (a - b).abs() < 0.01)), "sliced at {at}: {whole:?} became {parts:?}");
            run(&mut s, "edit.undo", json!({}));
        }
    }

    /// Two seconds, quiet then loud (a second of each).
    fn quiet_then_loud() -> Vec<f32> {
        let second = RATE as usize;
        (0..2 * second).map(|i| (i as f32 * 0.3).sin() * if i < second { 0.05 } else { 0.5 }).collect()
    }

    /// How loud each of `n` stretches of `width` frames of the song is, away from its edges; a
    /// stretch the song does not reach is missing.
    fn levels(s: &Session, n: usize, width: usize) -> Vec<Option<f32>> {
        use loopcraft_audio::{PlayMode, render_offline};
        let out = render_offline(s.project.clone(), s.bank(), RATE, PlayMode::Song, 0.0);
        let level = |from: usize| {
            let part = out.channels[0].get(from + width / 10..from + width * 9 / 10)?;
            Some((part.iter().map(|x| x * x).sum::<f32>() / part.len().max(1) as f32).sqrt())
        };
        (0..n).map(|k| level(k * width)).collect()
    }

    /// Slices clip 0 at each of `ticks` in turn (undoing each) and checks that every stretch of
    /// the song keeps its level.
    fn slices_keep_levels(s: &mut Session, ticks: &[u32], n: usize, width: usize) {
        let whole = levels(s, n, width);
        assert!(whole.iter().all(Option::is_some), "{whole:?}");
        for at in ticks {
            run(s, "playlist.sliceClip", json!({"clip": 0, "tick": at}));
            let parts = levels(s, n, width);
            // (Near enough, and as near for a quiet stretch as for a loud one.)
            let same = parts.iter().zip(&whole).all(|(a, b)| a.zip(*b).is_some_and(|(a, b)| (a - b).abs() < 0.01_f32.min(b * 0.1 + 0.001)));
            assert!(same, "sliced at {at}: {whole:?} became {parts:?} {:?}", shapes(s));
            run(s, "edit.undo", json!({}));
        }
    }

    #[test]
    fn a_reversed_clip_of_a_stretching_sampler_cut_in_two_plays_what_it_played() {
        let second = RATE as usize;
        let (mut s, i) = session(quiet_then_loud());
        // Made for 120 BPM, at 60 the sample takes four seconds: backwards, two loud, two quiet.
        let plugin = &mut s.edit().channels[i].plugin;
        assert!(plugin.set(sampler::STRETCH, 1.0) && plugin.set(sampler::TEMPO, 120.0));
        run(&mut s, "playlist.addClip", json!({"audio": i, "track": 0, "start": 0, "len": 384}));
        run(&mut s, "playlist.clipProps", json!({"clip": 0, "reversed": true}));
        let whole: Vec<f32> = levels(&s, 4, second).into_iter().flatten().collect();
        assert!(whole.len() == 4 && whole[1] > 0.2 && whole[2] < 0.05, "loud, then quiet: {whole:?}");
        slices_keep_levels(&mut s, &[96, 192, 288], 4, second);
    }

    #[test]
    fn a_reversed_clip_stretched_past_what_a_copy_can_be_cut_in_two_plays_what_it_played() {
        let second = RATE as usize;
        let (mut s, i) = session(quiet_then_loud());
        // Made for 120 BPM, then four times as long again and two octaves up: 32 times its length
        // at 4 times its pitch, where a copy is made at most 16 times as long. So it plays for
        // 768 ticks (eight seconds at 60 BPM), not 1,536: backwards, four loud, four quiet, then silence.
        let plugin = &mut s.edit().channels[i].plugin;
        assert!(plugin.set(sampler::STRETCH, 1.0) && plugin.set(sampler::TEMPO, 120.0));
        run(&mut s, "playlist.addClip", json!({"audio": i, "track": 0, "start": 0, "len": 1536}));
        run(&mut s, "playlist.clipProps", json!({"clip": 0, "reversed": true, "stretch": 4.0, "transpose": 24}));
        let whole: Vec<f32> = levels(&s, 16, second).into_iter().flatten().collect();
        assert!(whole.len() == 16 && whole[1] > 0.2 && whole[5] > 0.01 && whole[5] < 0.05 && whole[9] < 0.001, "loud, quiet, silent: {whole:?}");
        assert_eq!(s.sound(&s.project.clips[0]).heard, 768);
        slices_keep_levels(&mut s, &[384, 768, 1152], 16, second);
    }

    #[test]
    fn a_reversed_clip_of_a_reversing_sampler_cut_in_two_plays_what_it_played() {
        let second = RATE as usize;
        let (mut s, i) = session(quiet_then_loud());
        // Reversed twice, the sample plays forwards: quiet, then loud.
        assert!(s.edit().channels[i].plugin.set(sampler::REVERSE, 1.0));
        run(&mut s, "playlist.addClip", json!({"audio": i, "track": 0, "start": 0, "len": 192}));
        run(&mut s, "playlist.clipProps", json!({"clip": 0, "reversed": true}));
        let whole: Vec<f32> = levels(&s, 2, second).into_iter().flatten().collect();
        assert!(whole.len() == 2 && whole[0] < 0.05 && whole[1] > 0.2, "quiet, then loud: {whole:?}");
        slices_keep_levels(&mut s, &[48, 96, 144], 2, second);
    }

    #[test]
    fn a_reversed_clip_of_a_reversing_sampler_is_left_whole_only_where_it_reaches_the_loop() {
        // Played forwards again, it comes to the loop's end (at tick 168 of the sample's 192).
        for (offset, len, reaches) in [(48, 48, false), (0, 96, true), (12, 24, true), (24, 24, false)] {
            let (mut s, i) = session((0..2 * RATE as usize).map(|i| (i as f32 * 0.02).sin() * 0.5).collect());
            let plugin = &mut s.edit().channels[i].plugin;
            assert!(
                [(sampler::REVERSE, 1.0), (sampler::LOOP, 1.0), (sampler::LOOP_START, 0.25), (sampler::LOOP_END, 0.875)]
                    .iter()
                    .all(|(p, v)| plugin.set(*p, *v))
            );
            run(&mut s, "playlist.addClip", json!({"audio": i, "track": 0, "start": 0, "len": len}));
            run(&mut s, "playlist.clipProps", json!({"clip": 0, "reversed": true}));
            s.edit().clips[0].offset = offset;
            let whole = wave(&s);
            let cut = s.execute("playlist.sliceClip", &json!({"clip": 0, "tick": len / 2}));
            assert_eq!(cut.is_err(), reaches, "offset {offset}, {len} ticks: {cut:?}");
            let off = apart(&whole, &s);
            assert!(off < 0.02, "offset {offset}, {len} ticks: {off} off");
        }
    }

    /// What the song plays, on the left.
    fn wave(s: &Session) -> Vec<f32> {
        loopcraft_audio::render_offline(s.project.clone(), s.bank(), RATE, loopcraft_audio::PlayMode::Song, 0.0).channels[0].clone()
    }

    /// The most the song as it is now is from what it played (`whole`), away from the edges of its
    /// clips, where each fades and may stop a tick of its sample sooner or later.
    fn apart(whole: &[f32], s: &Session) -> f32 {
        let edges: Vec<usize> = s.project.clips.iter().flat_map(|c| [c.start, c.end()]).map(|tick| tick as usize * RATE as usize / 96).collect();
        let pairs = whole.iter().zip(wave(s)).enumerate().filter(|(i, _)| edges.iter().all(|edge| i.abs_diff(*edge) > 200));
        pairs.map(|(_, (a, b))| (a - b).abs()).fold(0.0, f32::max)
    }

    #[test]
    fn a_reversed_clip_of_a_detuned_or_randomly_started_sampler_cut_in_two_plays_what_it_played() {
        let tone: Vec<f32> = (0..8 * RATE as usize).map(|i| (i as f32 * 0.002).sin() * 0.5).collect();
        for (param, amount) in [(sampler::DETUNE, 50.0), (sampler::RANDOM_START, 0.5)] {
            // Within the sample, and past where it ends.
            for len in [384, 1152] {
                let (mut s, i) = session(tone.clone());
                assert!(s.edit().channels[i].plugin.set(param, amount));
                run(&mut s, "playlist.addClip", json!({"audio": i, "track": 0, "start": 0, "len": len}));
                run(&mut s, "playlist.clipProps", json!({"clip": 0, "reversed": true}));
                let whole = wave(&s);
                assert!(whole.iter().any(|x| x.abs() > 0.1));
                for at in [96, 288] {
                    run(&mut s, "playlist.sliceClip", json!({"clip": 0, "tick": at}));
                    // (A part starts on a whole tick of the sample, up to 50 frames off, each worth 0.001.)
                    let off = apart(&whole, &s);
                    assert!(off < 0.055, "parameter {param}, {len} ticks sliced at {at}: {off} off");
                    run(&mut s, "edit.undo", json!({}));
                }
            }
        }
    }

    #[test]
    fn a_resampled_reversed_clip_of_a_stretching_sampler_cut_in_two_plays_what_it_played() {
        let second = RATE as usize;
        let (mut s, i) = session(quiet_then_loud());
        // Made for 120 BPM and two octaves up, the copy is eight times as long and played at a
        // quarter of the speed: 16 seconds, backwards, eight loud and eight quiet.
        let plugin = &mut s.edit().channels[i].plugin;
        assert!(plugin.set(sampler::STRETCH, 1.0) && plugin.set(sampler::TEMPO, 120.0) && plugin.set(sampler::PITCH, 24.0));
        run(&mut s, "playlist.addClip", json!({"audio": i, "track": 0, "start": 0, "len": 1536}));
        run(&mut s, "playlist.clipProps", json!({"clip": 0, "reversed": true, "stretch": 4.0, "resample": true}));
        assert_eq!(s.sound(&s.project.clips[0]).heard, 1536);
        slices_keep_levels(&mut s, &[384, 768, 1152], 16, second);
    }

    #[test]
    fn a_repitched_reversed_clip_cut_in_two_plays_what_it_played() {
        let second = RATE as usize;
        let (mut s, i) = session(quiet_then_loud());
        // Its own octave up (at its length's pitch, not kept), the sample takes a second:
        // backwards, loud then quiet, then a silent second.
        run(&mut s, "playlist.addClip", json!({"audio": i, "track": 0, "start": 0, "len": 192}));
        run(&mut s, "playlist.clipProps", json!({"clip": 0, "reversed": true, "transpose": 12}));
        let whole: Vec<f32> = levels(&s, 4, second / 2).into_iter().flatten().collect();
        assert!(whole.len() == 4 && whole[0] > 0.2 && whole[1] < 0.05 && whole[2] < 0.001 && whole[3] < 0.001, "{whole:?}");
        slices_keep_levels(&mut s, &[48, 96, 144], 4, second / 2);
        // A short one plays its own window backwards, the mirror of what it plays forwards.
        s.edit().clips[0].len = 48;
        let short: Vec<f32> = levels(&s, 2, second / 4).into_iter().flatten().collect();
        assert!(short.len() == 2 && short.iter().all(|l| *l > 0.01 && *l < 0.05), "the quiet second, all through its half second: {short:?}");
    }

    #[test]
    fn a_reversed_clip_cut_off_its_silence_keeps_the_fade_it_was_in() {
        let second = RATE as usize;
        let (mut s, i) = session(quiet_then_loud());
        // Loud, quiet, then silent, fading out over its last two seconds.
        run(&mut s, "playlist.addClip", json!({"audio": i, "track": 0, "start": 0, "len": 288}));
        run(&mut s, "playlist.clipProps", json!({"clip": 0, "reversed": true, "fade_out": 192, "curve_out": "linear"}));
        // Cut before the fade begins, the sounding part fades as the clip did; cut where the sound
        // ends or in the silence after it, the part before the cut keeps the fade where it was.
        slices_keep_levels(&mut s, &[48, 192, 240], 12, second / 4);
        run(&mut s, "playlist.sliceClip", json!({"clip": 0, "tick": 48}));
        assert_eq!(s.project.clips.iter().map(Clip::end).max(), Some(288), "{:?}", shapes(&s));
        // Its fade, asked for again, ends at its own end.
        let sounding = s.project.clips.iter().position(|c| c.start == 48 && c.end() < 288).unwrap();
        assert!(s.project.clips[sounding].audio.fade_out_past > 0);
        run(&mut s, "playlist.clipProps", json!({"clip": sounding, "fade_out": 48}));
        assert_eq!(s.project.clips[sounding].audio.fade_out_past, 0);
    }

    #[test]
    fn a_reversed_clip_a_time_edit_only_moves_keeps_its_offset() {
        // An octave up, 20,925 frames at 9,600 Hz play for 99.6 ticks backwards: a 100-tick clip
        // whose sound rounds to its whole length.
        let (mut s, i) = session(vec![0.1; 20_925]);
        s.edit().channels[i].pitch = 12.0;
        run(&mut s, "playlist.addClip", json!({"audio": i, "track": 0, "start": 384, "len": 100}));
        run(&mut s, "playlist.setClip", json!({"clip": 0, "offset": 10}));
        run(&mut s, "playlist.clipProps", json!({"clip": 0, "reversed": true}));
        let before = s.project.clips[0].clone();
        run(&mut s, "playlist.insertSpace", json!({"tick": 0, "len": 96}));
        let after = &s.project.clips[0];
        assert_eq!((after.start, after.len, after.offset, after.audio), (before.start + 96, before.len, before.offset, before.audio));
    }

    #[test]
    fn time_edits_before_a_reversed_clip_leave_it_whole() {
        let (mut s, i) = session(quiet_then_loud());
        run(&mut s, "playlist.addClip", json!({"audio": i, "track": 0, "start": 384, "len": 192}));
        run(&mut s, "playlist.clipProps", json!({"clip": 0, "reversed": true}));
        run(&mut s, "playlist.insertSpace", json!({"tick": 96, "len": 96}));
        assert_eq!(shapes(&s), [(480, 192, 0)], "it moves on, uncut");
        run(&mut s, "playlist.copyTime", json!({"start": 0, "end": 96}));
        let pasted = run(&mut s, "playlist.pasteTime", json!({"at": 0}));
        assert_eq!((pasted["clips"].clone(), shapes(&s)), (json!([]), vec![(576, 192, 0)]), "nothing of it lies in the range copied");
    }

    /// A session at 60 BPM (a tick is 100 frames) with a sampler channel playing `sample`.
    fn session(sample: Vec<f32>) -> (Session, usize) {
        let mut s = Session::default();
        s.add_sample("take.wav", AudioBuffer { sample_rate: RATE, channels: vec![sample] });
        let project = s.edit();
        project.tempo = 60.0;
        let i =
            project.add_channel(Channel { plugin: Plugin { sample: "take.wav".into(), ..Plugin::new(PluginKind::Sampler) }, ..Channel::default() }).unwrap();
        (s, i)
    }

    fn run(s: &mut Session, id: &str, p: Value) -> Value {
        s.execute(id, &p).unwrap_or_else(|e| panic!("{id} {p}: {e}"))
    }

    fn shapes(s: &Session) -> Vec<(u32, u32, u32)> {
        s.project.clips.iter().map(|c| (c.start, c.len, c.offset)).collect()
    }

    fn fades(s: &Session, clip: usize) -> (u32, FadeCurve, u32, FadeCurve) {
        let a = s.project.clips[clip].audio;
        (a.fade_in, a.curve_in, a.fade_out, a.curve_out)
    }

    /// Ten seconds (960 ticks) of a steady level.
    fn steady() -> Vec<f32> {
        vec![0.5; RATE as usize * 10]
    }

    #[test]
    fn overlapping_clips_cross_over_and_meeting_ones_are_made_to_overlap() {
        let (mut s, ch) = session(steady());
        for (track, start, len) in [(0, 0, 200), (0, 150, 200), (1, 0, 96), (1, 96, 96), (2, 0, 96)] {
            run(&mut s, "playlist.addClip", json!({"audio": ch, "track": track, "start": start, "len": len}));
        }
        run(&mut s, "playlist.addClip", json!({"track": 2, "start": 96}));
        // Two that overlap: the overlap is the fade out of the one and the fade in of the other.
        let out = run(&mut s, "playlist.crossfade", json!({"clips": [0, 1]}));
        assert_eq!(out["crossfades"], json!([{"from": 0, "to": 1, "len": 50}]));
        assert_eq!((fades(&s, 0), fades(&s, 1)), ((0, FadeCurve::Linear, 50, FadeCurve::EqualPower), (50, FadeCurve::EqualPower, 0, FadeCurve::Linear)));
        assert_eq!(shapes(&s)[..2], [(0, 200, 0), (150, 200, 0)], "nothing moved");
        // Two that meet: the first plays on, as the second has nothing before its start.
        run(&mut s, "playlist.crossfade", json!({"clip": 3, "curve": "sCurve", "len": 48}));
        assert_eq!((shapes(&s)[2], shapes(&s)[3]), ((0, 144, 0), (96, 96, 0)));
        assert_eq!((fades(&s, 2).2, fades(&s, 3).0, fades(&s, 3).1), (48, 48, FadeCurve::SCurve));
        run(&mut s, "edit.undo", json!({}));
        // With audio on both sides each gives half.
        run(&mut s, "playlist.setClip", json!({"clip": 3, "offset": 96}));
        run(&mut s, "playlist.crossfade", json!({"clip": 2, "len": 48, "curve": "linear"}));
        assert_eq!((shapes(&s)[2], shapes(&s)[3], fades(&s, 2).2, fades(&s, 3).0), ((0, 120, 0), (72, 120, 72), 48, 48));
        // At the end of its sample the first has nothing to play on with: the second starts earlier.
        run(&mut s, "edit.undo", json!({}));
        run(&mut s, "playlist.setClip", json!({"clip": 2, "offset": 864}));
        run(&mut s, "playlist.crossfade", json!({"clips": [2, 3], "len": 48}));
        assert_eq!((shapes(&s)[2], shapes(&s)[3]), ((0, 96, 864), (48, 144, 48)));

        // Nothing to cross: one clip alone, a pattern clip beside it, clips of other tracks, a bad curve.
        let before = s.project.clone();
        for bad in [
            json!({"clip": 4}),
            json!({"clips": [4, 5]}),
            json!({"clips": [0, 2]}),
            json!({"clip": 99}),
            json!({}),
            json!({"clips": [0, 1], "curve": "wobbly"}),
        ] {
            assert!(s.execute("playlist.crossfade", &bad).is_err(), "{bad}");
        }
        assert_eq!(s.project, before);
    }

    #[test]
    fn clips_split_at_the_playhead_and_chop_at_their_transients() {
        // A hit every second (96 ticks), from half a second in.
        let mut sample = vec![0.0f32; RATE as usize * 4];
        for hit in 0..4 {
            for (t, x) in sample.iter_mut().skip(RATE as usize / 2 + hit * RATE as usize).take(600).enumerate() {
                *x = 0.8 * (-(t as f32) / 120.0).exp() * if t % 2 == 0 { 1.0 } else { -1.0 };
            }
        }
        let (mut s, ch) = session(sample);
        run(&mut s, "playlist.addClip", json!({"audio": ch, "track": 0, "start": 100, "len": 384}));
        run(&mut s, "playlist.addClip", json!({"track": 1, "start": 0, "len": 384}));
        run(&mut s, "playlist.clipProps", json!({"clip": 0, "fade_in": 10, "fade_out": 10}));
        let before = s.project.clone();

        let out = run(&mut s, "playlist.split", json!({"clips": [0, 1], "tick": 200}));
        assert_eq!((out["clips"].clone(), shapes(&s)), (json!([0, 1, 2, 3]), vec![(100, 100, 0), (0, 200, 0), (200, 284, 100), (200, 184, 200)]));
        run(&mut s, "edit.undo", json!({}));
        // With no tick, at the playhead; only the clips across it are cut.
        s.with_renderer(|r| r.seek(390.0));
        assert_eq!(run(&mut s, "playlist.split", json!({"clips": [0, 1]}))["clips"], json!([0, 1, 2]));
        assert_eq!(shapes(&s), [(100, 290, 0), (0, 384, 0), (390, 94, 290)]);
        run(&mut s, "edit.undo", json!({}));
        assert!(s.execute("playlist.split", &json!({"clips": [0], "tick": 100})).is_err() && s.execute("playlist.split", &json!({"tick": 200})).is_err());

        // The hits are at 48, 144, 240 and 336 ticks of the sample: each starts a clip, with the offset that keeps it in place.
        let out = run(&mut s, "playlist.chop", json!({"clip": 0}));
        assert_eq!(out["clips"], json!([0, 2, 3, 4, 5]));
        let chopped: Vec<_> = [0, 2, 3, 4, 5].iter().map(|i| shapes(&s)[*i]).collect();
        assert_eq!(chopped, [(100, 48, 0), (148, 96, 48), (244, 96, 144), (340, 96, 240), (436, 48, 336)]);
        assert_eq!((fades(&s, 0).0, fades(&s, 0).2, fades(&s, 3).0, fades(&s, 5).2), (10, 0, 0, 10), "the outer ends keep their fades");
        run(&mut s, "edit.undo", json!({}));
        assert_eq!(s.project, before, "one undo step");
        // A clip that starts inside the sample is cut where its own hits are; a stretched one where they land.
        run(&mut s, "playlist.setClip", json!({"clip": 0, "offset": 100, "len": 150}));
        run(&mut s, "playlist.chop", json!({"clip": 0, "sensitivity": 1}));
        assert_eq!(shapes(&s), [(100, 44, 100), (0, 384, 0), (144, 96, 144), (240, 10, 240)]);
        run(&mut s, "edit.undo", json!({}));
        run(&mut s, "edit.undo", json!({}));
        run(&mut s, "playlist.clipProps", json!({"clip": 0, "stretch": 2}));
        run(&mut s, "playlist.chop", json!({"clip": 0}));
        assert_eq!(shapes(&s)[2..], [(196, 192, 96), (388, 192, 288), (580, 192, 480), (772, 96, 672)]);
        run(&mut s, "edit.undo", json!({}));
        run(&mut s, "edit.undo", json!({}));

        let before = s.project.clone();
        run(&mut s, "playlist.clipProps", json!({"clip": 0, "reversed": true}));
        for (bad, why) in [(json!({"clip": 0}), "backwards"), (json!({"clip": 1}), "not an audio clip"), (json!({"clip": 9}), "clip 9")] {
            for command in ["playlist.chop", "playlist.stripSilence"] {
                let refused = s.execute(command, &bad).unwrap_err().to_string();
                assert!(refused.contains(why), "{command} {bad}: {refused}");
            }
        }
        run(&mut s, "edit.undo", json!({}));
        run(&mut s, "playlist.setClip", json!({"clip": 0, "len": 40}));
        assert!(s.execute("playlist.chop", &json!({"clip": 0})).unwrap_err().to_string().contains("sensitivity"));
        run(&mut s, "edit.undo", json!({}));
        assert_eq!(s.project, before);
    }

    #[test]
    fn a_cut_inside_a_fade_shares_the_fade_and_the_level_never_jumps_up() {
        let (mut s, ch) = session(steady());
        run(&mut s, "playlist.addClip", json!({"audio": ch, "track": 0, "start": 100, "len": 500}));
        run(&mut s, "playlist.clipProps", json!({"clip": 0, "fade_in": 200, "fade_out": 200}));
        let played =
            |s: &Session| loopcraft_audio::render_offline(s.project.clone(), s.bank(), RATE, loopcraft_audio::PlayMode::Song, 0.0).channels.swap_remove(0);
        let whole = played(&s);
        // Inside the fade in: the first part keeps the fade, which it is too short to finish; the second has the 80 ticks left of it.
        run(&mut s, "playlist.split", json!({"clips": [0], "tick": 220}));
        assert_eq!(shapes(&s), [(100, 120, 0), (220, 380, 120)]);
        assert_eq!((fades(&s, 0).0, fades(&s, 0).2, fades(&s, 1).0, fades(&s, 1).2), (200, 0, 80, 200));
        // Inside the fade out: the second part keeps it, the first has what was left before the cut.
        run(&mut s, "playlist.split", json!({"clips": [1], "tick": 480}));
        assert_eq!((fades(&s, 1).0, fades(&s, 1).2, fades(&s, 2).0, fades(&s, 2).2), (80, 80, 0, 200));
        // A property set on a part leaves the fade it was not asked about as long as it was.
        run(&mut s, "playlist.clipProps", json!({"clip": 0, "curve_in": "sCurve"}));
        run(&mut s, "playlist.clipProps", json!({"clip": 0, "curve_in": "linear"}));
        assert_eq!(fades(&s, 0).0, 200);
        // As heard (a tick is 100 frames): the same up to the first cut, between the fades and from the
        // second cut on, where each part is at the level the fade had reached. After the first cut and
        // before the second the level dips (see `arrange::piece`), and is never above what it was,
        // but for what the first part still rings on by as its note is let go.
        let cut = played(&s);
        let frames = |from: usize, to: usize| from * 100 + 50..to * 100 - 50;
        for same in [frames(0, 220), frames(300, 400), frames(480, 600)] {
            let apart = same.clone().map(|at| (whole[at] - cut[at]).abs()).fold(0.0, f32::max);
            assert!(apart < 0.01, "{same:?}: {apart}");
        }
        assert!(whole[21_900].abs() > 0.2 && cut[22_100].abs() < whole[22_100].abs() && cut[47_900].abs() < 0.01);
        let over = whole.iter().zip(&cut).map(|(whole, cut)| cut.abs() - whole.abs()).fold(0.0, f32::max);
        assert!(over < 0.05, "{over}");
    }

    /// The level the automation clips of `track` set their parameter to at song position `pos`.
    fn automated(s: &Session, track: usize, pos: u32) -> Option<f32> {
        s.project.clips.iter().filter(|c| c.track == track && c.start <= pos && pos < c.end()).find_map(|c| {
            let ClipSource::Automation { index } = c.source else { return None };
            s.project.automation[index].value_at(f64::from(pos - c.start + c.offset), s.project.tempo)
        })
    }

    /// Whether the automation of `track` sets the levels `heard` from the start of the song on, to a rounding error.
    fn plays(s: &Session, track: usize, heard: &[Option<f32>]) -> bool {
        heard.iter().zip(0..).all(|(was, pos)| match (*was, automated(s, track, pos)) {
            (Some(was), Some(now)) => (was - now).abs() < 1e-5,
            (was, now) => was == now,
        })
    }

    /// The points of the merged curve (the fourth), levels in thousandths.
    fn merged_points(s: &Session) -> Vec<(u32, i32)> {
        s.project.automation[3].points.iter().map(|pt| (pt.tick, (pt.value * 1000.0).round() as i32)).collect()
    }

    #[test]
    fn merging_preserves_a_shared_output_range_and_refuses_different_ranges() {
        let mut s = Session::default();
        for i in 0..2 {
            run(&mut s, "automation.add", json!({"target": {"type": "insert-volume", "insert": 1}, "points": [[0, 0.0], [192, 1.0]]}));
            run(&mut s, "playlist.addClip", json!({"automation": i, "track": 0, "start": i * 192, "len": 192}));
        }
        run(&mut s, "automation.range", json!({"automation": 0, "min": 0.8, "max": 0.4}));
        let before = s.project.clone();
        let merge = json!({"clips": [0, 1]});
        assert!(s.execute("playlist.mergeAutomation", &merge).unwrap_err().to_string().contains("different output range"));
        assert_eq!(s.project, before);

        run(&mut s, "automation.range", json!({"automation": 1, "min": 0.8, "max": 0.4}));
        let heard: Vec<_> = (0..384).map(|pos| automated(&s, 0, pos)).collect();
        run(&mut s, "playlist.mergeAutomation", merge);
        assert!(plays(&s, 0, &heard), "the inverted ramps and the jump at tick 192");
    }

    #[test]
    fn successive_automation_clips_merge_into_one_that_plays_what_they_played() {
        let mut s = Session::default();
        let volume = json!({"type": "insert-volume", "insert": 1});
        // Two volume ramps that meet at 0.6, and one of the pan.
        run(&mut s, "automation.add", json!({"target": volume, "points": [[0, 0.2], [192, 0.6]]}));
        run(&mut s, "automation.add", json!({"target": volume, "points": [[0, 0.6], [96, 1.0], [192, 0.3]]}));
        run(&mut s, "automation.add", json!({"target": {"type": "insert-pan", "insert": 1}, "points": [[0, 0.5]]}));
        for (automation, track, start) in [(0, 0, 96), (1, 0, 288), (0, 1, 960), (2, 0, 480)] {
            run(&mut s, "playlist.addClip", json!({"automation": automation, "track": track, "start": start, "len": 192}));
        }
        let before = s.project.clone();
        let heard: Vec<_> = (0..700).map(|pos| automated(&s, 0, pos)).collect();

        let out = run(&mut s, "playlist.mergeAutomation", json!({"clips": [1, 0]}));
        assert_eq!(out, json!({"clips": [0], "automation": 3}));
        let merged = &s.project.automation[3];
        assert_eq!((merged.target.clone(), merged.name.clone()), (before.automation[0].target.clone(), before.automation[0].name.clone()));
        assert_eq!(merged_points(&s), [(0, 200), (192, 600), (288, 1000), (384, 300)], "one point where the ramps meet");
        let clip = &s.project.clips[0];
        assert_eq!((clip.track, clip.start, clip.len, clip.offset, clip.source.clone()), (0, 96, 384, 0, ClipSource::Automation { index: 3 }));
        assert_eq!(clip.audio.automation_trimmed, Some(false));
        assert!(plays(&s, 0, &heard), "both ramps where they played");
        // The other clip of the first curve, the pan clip and both curves are as they were.
        assert_eq!((s.project.clips.len(), &s.project.clips[1..], &s.project.automation[..3]), (3, &before.clips[2..], &before.automation[..]));
        run(&mut s, "edit.undo", json!({}));
        assert_eq!(s.project, before, "one undo step");

        // A trimmed clip gives what it played: the second starts half way up its first ramp, a step above where the first ends.
        run(&mut s, "playlist.setClip", json!({"clip": 1, "offset": 48, "len": 144}));
        let heard: Vec<_> = (0..700).map(|pos| automated(&s, 0, pos)).collect();
        run(&mut s, "playlist.mergeAutomation", json!({"clips": [0, 1]}));
        assert_eq!(merged_points(&s), [(0, 200), (192, 600), (192, 800), (240, 1000), (336, 300)]);
        assert_eq!((s.project.clips[0].len, s.project.clips[0].audio.automation_trimmed), (336, Some(true)), "shorter than a bar");
        assert!(plays(&s, 0, &heard));
        // Merged again, a clip that ends on that jump ends where its curve arrives, not where it jumps to.
        run(&mut s, "playlist.setClip", json!({"clip": 0, "len": 192}));
        run(&mut s, "playlist.addClip", json!({"automation": 1, "track": 0, "start": 288, "len": 192}));
        let heard: Vec<_> = (0..700).map(|pos| automated(&s, 0, pos)).collect();
        run(&mut s, "playlist.mergeAutomation", json!({"clips": [0, 3]}));
        assert!(plays(&s, 0, &heard));
        for _ in 0..5 {
            run(&mut s, "edit.undo", json!({}));
        }

        // Not one clip, nor clips apart, of another parameter, muted differently, of another kind or with an LFO.
        run(&mut s, "playlist.addClip", json!({"track": 2, "start": 0}));
        let before = s.project.clone();
        for (bad, why) in [
            (json!({"clips": [0]}), "two or more"),
            (json!({"clips": [0, 2]}), "does not start where"),
            (json!({"clips": [0, 3]}), "another parameter"),
            (json!({"clips": [0, 1, 3]}), "another parameter"),
            (json!({"clips": [4, 0]}), "not an automation clip"),
            (json!({"clips": [0, 9]}), "clip 9"),
        ] {
            let refused = s.execute("playlist.mergeAutomation", &bad).unwrap_err().to_string();
            assert!(refused.contains(why), "{bad}: {refused}");
        }
        run(&mut s, "playlist.muteClips", json!({"clips": [1]}));
        assert!(s.execute("playlist.mergeAutomation", &json!({"clips": [0, 1]})).unwrap_err().to_string().contains("muted"));
        run(&mut s, "edit.undo", json!({}));
        run(&mut s, "automation.lfo", json!({"automation": 1, "on": true}));
        assert!(s.execute("playlist.mergeAutomation", &json!({"clips": [0, 1]})).unwrap_err().to_string().contains("LFO"));
        run(&mut s, "edit.undo", json!({}));
        assert_eq!(s.project, before);
    }

    #[test]
    fn a_merge_that_would_change_what_plays_is_refused() {
        let mut s = Session::default();
        let volume = json!({"type": "insert-volume", "insert": 1});
        run(&mut s, "automation.add", json!({"target": volume, "points": [[0, 0.0], [192, 1.0]]}));
        run(&mut s, "automation.add", json!({"target": volume, "points": [[0, 0.5], [192, 1.0]]}));
        run(&mut s, "automation.shape", json!({"automation": 0, "index": 0, "mode": "smooth"}));
        run(&mut s, "playlist.addClip", json!({"automation": 0, "track": 0, "start": 0, "len": 96}));
        run(&mut s, "playlist.addClip", json!({"automation": 1, "track": 0, "start": 96, "len": 192}));
        // Cut half way through a smooth stretch: the merged curve would bend it over half the time.
        let before = (s.project.clone(), s.history().0.len());
        let refused = s.execute("playlist.mergeAutomation", &json!({"clips": [0, 1]})).unwrap_err().to_string();
        assert!(refused.contains("curved or stepped"), "{refused}");
        // A hold keeps its level however short, so that cut merges as it played.
        run(&mut s, "automation.shape", json!({"automation": 0, "index": 0, "mode": "hold"}));
        let heard: Vec<_> = (0..400).map(|pos| automated(&s, 0, pos)).collect();
        run(&mut s, "playlist.mergeAutomation", json!({"clips": [0, 1]}));
        assert!(plays(&s, 0, &heard));
        run(&mut s, "edit.undo", json!({}));
        run(&mut s, "edit.undo", json!({}));
        assert_eq!((s.project.clone(), s.history().0.len()), before);

        // Longer together than a clip can be.
        let long = MAX_TICK - 100;
        run(&mut s, "playlist.addClip", json!({"automation": 1, "track": 1, "start": 0, "len": long}));
        run(&mut s, "playlist.addClip", json!({"automation": 1, "track": 1, "start": long, "len": 200}));
        let before = s.project.clone();
        assert!(s.execute("playlist.mergeAutomation", &json!({"clips": [2, 3]})).unwrap_err().to_string().contains("at most"));
        assert_eq!(s.project, before);

        // Too many points together: refused before the curve is built, nothing changed.
        let dense: Vec<Value> = (0..9000).map(|tick| json!([tick, 0.5])).collect();
        run(&mut s, "automation.add", json!({"target": volume, "points": dense}));
        run(&mut s, "playlist.addClip", json!({"automation": 2, "track": 2, "start": 0, "len": 9000}));
        run(&mut s, "playlist.addClip", json!({"automation": 2, "track": 2, "start": 9000, "len": 9000}));
        let before = (s.project.clone(), s.history().0.len());
        assert!(s.execute("playlist.mergeAutomation", &json!({"clips": [4, 5]})).unwrap_err().to_string().contains("points"));
        assert_eq!((s.project.clone(), s.history().0.len()), before);
    }

    #[test]
    fn merging_cannot_turn_a_final_jump_into_a_winning_overlap() {
        let mut s = Session::default();
        for (start, end) in [(0.5, 0.5), (0.2, 0.8), (0.4, 0.4)] {
            run(&mut s, "automation.add", json!({"target": {"type": "tempo"}, "points": [[0, start], [768, end]]}));
        }
        run(&mut s, "automation.shape", json!({"automation": 1, "index": 0, "mode": "hold"}));
        for (index, start) in [(0, 768), (1, 0), (2, 792)] {
            run(&mut s, "playlist.addClip", json!({"automation": index, "start": start}));
        }
        let before = s.project.clone();
        // Clip 0 wins over the jump but loses to clip 2. No one list position can do both.
        assert!(s.execute("playlist.mergeAutomation", &json!({"clips": [1, 2]})).unwrap_err().to_string().contains("overlap"));
        assert_eq!(s.project, before);
        // If it covers only the jump, the merged clip can go before it.
        run(&mut s, "playlist.setClip", json!({"clip": 0, "len": 24}));
        let tempo = loopcraft_audio::tempo_at(&s.project, 780.0);
        run(&mut s, "playlist.mergeAutomation", json!({"clips": [1, 2]}));
        assert_eq!(loopcraft_audio::tempo_at(&s.project, 780.0), tempo);
    }

    #[test]
    fn a_merged_clip_keeps_which_overlapping_clip_wins() {
        let (mut s, ch) = session(steady());
        let volume = json!({"type": "channel-volume", "channel": s.project.channels[ch].id});
        run(&mut s, "automation.add", json!({"target": volume, "points": [[0, 0.2], [192, 0.6]]}));
        run(&mut s, "automation.add", json!({"target": volume, "points": [[0, 0.6], [96, 1.0], [192, 0.3]]}));
        run(&mut s, "playlist.addClip", json!({"audio": ch, "track": 5, "start": 0, "len": 480}));
        // The first ramp, a copy of it on another track over the second, and the second: later in the list, the second wins.
        for (automation, track, start, len) in [(0, 0, 0, 192), (0, 1, 240, 96), (1, 0, 192, 192)] {
            run(&mut s, "playlist.addClip", json!({"automation": automation, "track": track, "start": start, "len": len}));
        }
        let played =
            |s: &Session| loopcraft_audio::render_offline(s.project.clone(), s.bank(), RATE, loopcraft_audio::PlayMode::Song, 0.0).channels.swap_remove(0);
        let heard = played(&s);
        let out = run(&mut s, "playlist.mergeAutomation", json!({"clips": [1, 3]}));
        let now = played(&s);
        let apart = heard.iter().zip(&now).map(|(a, b)| (a - b).abs()).fold(0.0, f32::max);
        assert!(heard.len() == now.len() && apart < 1e-4, "{apart}");
        assert_eq!(out["clips"], json!([2]), "after the copy");
        run(&mut s, "edit.undo", json!({}));
        // The copy over the end of the first ramp and the start of the second: it won over the one and lost to the other.
        run(&mut s, "playlist.setClip", json!({"clip": 2, "start": 96, "len": 192}));
        let before = s.project.clone();
        assert!(s.execute("playlist.mergeAutomation", &json!({"clips": [1, 3]})).unwrap_err().to_string().contains("overlap"));
        assert_eq!(s.project, before);
        // Muted, the copy plays over nothing: the ramps merge and sound as they did.
        run(&mut s, "playlist.muteClips", json!({"clips": [2]}));
        let heard = played(&s);
        run(&mut s, "playlist.mergeAutomation", json!({"clips": [1, 3]}));
        let apart = heard.iter().zip(&played(&s)).map(|(a, b)| (a - b).abs()).fold(0.0, f32::max);
        assert!(apart < 1e-4, "{apart}");
    }

    #[test]
    fn ramps_on_two_tracks_merge_onto_the_first_ones_track() {
        let mut s = Session::default();
        let volume = json!({"type": "insert-volume", "insert": 1});
        run(&mut s, "automation.add", json!({"target": volume, "points": [[0, 0.2], [192, 0.6]]}));
        run(&mut s, "automation.add", json!({"target": volume, "points": [[0, 0.6], [96, 1.0], [192, 0.3]]}));
        run(&mut s, "playlist.addClip", json!({"automation": 0, "track": 0, "start": 0, "len": 192}));
        run(&mut s, "playlist.addClip", json!({"automation": 1, "track": 1, "start": 192, "len": 192}));
        let before = s.project.clone();
        let heard: Vec<_> = (0..500).map(|pos| automated(&s, 0, pos).or(automated(&s, 1, pos))).collect();
        assert_eq!(run(&mut s, "playlist.mergeAutomation", json!({"clips": [0, 1]}))["clips"], json!([0]));
        let clip = &s.project.clips[0];
        assert_eq!((s.project.clips.len(), clip.track, clip.start, clip.len), (1, 0, 0, 384));
        assert!(plays(&s, 0, &heard));
        run(&mut s, "edit.undo", json!({}));
        assert_eq!(s.project, before);
        // Not when one of the tracks is muted: the merged clip would play where it did not.
        run(&mut s, "playlist.track", json!({"track": 1, "muted": true}));
        assert!(s.execute("playlist.mergeAutomation", &json!({"clips": [0, 1]})).unwrap_err().to_string().contains("muted track"));
    }

    #[test]
    fn reversed_hold_merges_keep_trimmed_levels_and_song_time() {
        for tempo in [false, true] {
            let mut s = Session::default();
            let target = if tempo { json!({"type": "tempo"}) } else { json!({"type": "insert-volume", "insert": 1}) };
            for points in [json!([[0, 0.1], [24, 0.9]]), json!([[0, 0.3], [24, 0.7]])] {
                run(&mut s, "automation.add", json!({"target": target, "points": points}));
            }
            run(&mut s, "automation.shape", json!({"automation": 0, "index": 0, "mode": "hold"}));
            run(&mut s, "automation.flip", json!({"automation": 0, "axis": "horizontal"}));
            // Trim inside the reversed Hold, or merge two straight tempo clips beside it.
            for (automation, start) in [(usize::from(tempo), 0), (1, 12), (0, 24)] {
                run(&mut s, "playlist.addClip", json!({"automation": automation, "track": 0, "start": start, "len": 12}));
            }
            run(&mut s, "playlist.setClip", json!({"clip": 0, "offset": 4}));
            let before = s.project.clone();
            let heard: Vec<_> = (0..40).map(|tick| automated(&s, 0, tick)).collect();
            run(&mut s, "playlist.mergeAutomation", json!({"clips": [0, 1]}));
            assert!(plays(&s, 0, &heard));
            for tick in (0..80).map(|i| f64::from(i) / 2.0) {
                assert!((loopcraft_audio::song_secs(&before, tick) - loopcraft_audio::song_secs(&s.project, tick)).abs() < 1e-6);
            }
        }
    }

    #[test]
    fn merging_at_a_flipped_jump_keeps_its_exact_level_and_its_ramp() {
        let mut s = Session::default();
        run(&mut s, "automation.add", json!({"target": {"type": "insert-volume", "insert": 1}, "points": [[0, 0.1], [100, 0.3], [100, 0.9], [200, 0.5]]}));
        run(&mut s, "automation.flip", json!({"automation": 0, "axis": "horizontal"}));
        for start in [0, 100] {
            run(&mut s, "playlist.addClip", json!({"automation": 0, "track": 0, "start": start, "len": 100}));
        }
        run(&mut s, "playlist.setClip", json!({"clip": 1, "offset": 100}));
        let original = s.project.automation[0].clone();
        run(&mut s, "playlist.mergeAutomation", json!({"clips": [0, 1]}));
        for tick in [99.5, 100.0, 100.5, 150.0] {
            assert_eq!(s.project.automation[1].curve_at(tick), original.curve_at(tick));
        }
    }

    #[test]
    fn a_tempo_merge_keeps_the_songs_timing_or_is_refused() {
        // A ramp, then a stretch shaped by `shape` (its first two points) from tick 100 or 116 on: off the merged clip's steps.
        let tempo = |mut shape: Value, len: u32| {
            let mut s = Session::default();
            run(&mut s, "automation.add", json!({"target": {"type": "tempo"}, "points": [[0, 0.2], [100, 0.25]]}));
            run(&mut s, "automation.add", json!({"target": {"type": "tempo"}, "points": [[0, 0.25], [48, 0.5], [96, 0.25]]}));
            (shape["automation"], shape["indexes"]) = (json!(1), json!([0, 1]));
            run(&mut s, "automation.shape", shape);
            run(&mut s, "playlist.addClip", json!({"automation": 0, "track": 0, "start": 0, "len": len}));
            run(&mut s, "playlist.addClip", json!({"automation": 1, "track": 0, "start": len, "len": 96}));
            s
        };
        // Stairs, and single pulses (whose timing errors cancel at the clips' edges but not in between), are refused.
        for (shape, len) in [(json!({"mode": "stairs", "steps": 4}), 100), (json!({"mode": "pulse", "steps": 1}), 116)] {
            let mut s = tempo(shape.clone(), len);
            let before = s.project.clone();
            let refused = s.execute("playlist.mergeAutomation", &json!({"clips": [0, 1]})).unwrap_err().to_string();
            assert!(refused.contains("timing"), "{shape}: {refused}");
            assert_eq!(s.project, before);
        }
        // Holds are timed exactly wherever the steps fall: the song keeps its time at every tick.
        let mut s = tempo(json!({"mode": "hold"}), 100);
        let was = s.project.clone();
        run(&mut s, "playlist.mergeAutomation", json!({"clips": [0, 1]}));
        for tick in 0..300 {
            let (a, b) = (loopcraft_audio::song_secs(&was, f64::from(tick)), loopcraft_audio::song_secs(&s.project, f64::from(tick)));
            // (To the f32 rounding of the tempo read at a span's middle: nanoseconds.)
            assert!((a - b).abs() < 1e-6, "{tick}: {a} {b}");
        }

        // Two flat clips under a pulsed one that is not merged: the first's point past its end (tick 148)
        // is where song time is cut under the pulse, and a merge would take it away.
        let mut s = Session::default();
        for points in [json!([[0, 0.25], [148, 0.25]]), json!([[0, 0.25], [96, 0.25]]), json!([[0, 0.25], [56, 0.5]])] {
            run(&mut s, "automation.add", json!({"target": {"type": "tempo"}, "points": points}));
        }
        run(&mut s, "automation.shape", json!({"automation": 2, "index": 0, "mode": "pulse", "steps": 1}));
        for (automation, track, start, len) in [(0, 0, 0, 116), (1, 0, 116, 96), (2, 1, 120, 56)] {
            run(&mut s, "playlist.addClip", json!({"automation": automation, "track": track, "start": start, "len": len}));
        }
        let before = (s.project.clone(), s.history().0.len());
        let refused = s.execute("playlist.mergeAutomation", &json!({"clips": [0, 1]})).unwrap_err().to_string();
        assert!(refused.contains("clip 2") && refused.contains("timing"), "{refused}");
        assert_eq!((s.project.clone(), s.history().0.len()), before);
    }

    #[test]
    fn a_merge_from_the_playlist_leaves_folded_group_members_out() {
        let mut s = Session::default();
        let volume = json!({"type": "insert-volume", "insert": 1});
        run(&mut s, "automation.add", json!({"target": volume, "points": [[0, 0.2], [192, 0.6]]}));
        run(&mut s, "automation.add", json!({"target": volume, "points": [[0, 0.6], [192, 0.3]]}));
        run(&mut s, "playlist.addClip", json!({"automation": 0, "track": 0, "start": 0, "len": 192}));
        run(&mut s, "playlist.addClip", json!({"automation": 1, "track": 0, "start": 192, "len": 192}));
        run(&mut s, "playlist.addClip", json!({"track": 3, "start": 0}));
        // The first ramp is grouped with a pattern clip on a track folded away.
        run(&mut s, "playlist.group", json!({"clips": [0, 2]}));
        let group = run(&mut s, "playlist.groupTracks", json!({"from": 3, "to": 3}))["group"].clone();
        run(&mut s, "playlist.trackGroup", json!({"group": group, "folded": true}));
        assert!(s.execute("playlist.mergeAutomation", &json!({"clips": [0, 1]})).unwrap_err().to_string().contains("not an automation clip"));
        assert_eq!(run(&mut s, "playlist.mergeAutomation", json!({"clips": [0, 1], "inSight": true}))["clips"], json!([0]));
        assert_eq!(s.project.clips.len(), 2, "the folded member stays");
    }

    #[test]
    fn silence_is_stripped_out_of_a_clip() {
        // Sound for a second, silence for two, sound for one, then a short gap and sound to the end.
        let mut sample = vec![0.5f32; RATE as usize * 6];
        for (from, to) in [(1.0, 3.0), (4.0, 4.05)] {
            sample[(from * RATE as f32) as usize..(to * RATE as f32) as usize].fill(0.0);
        }
        let (mut s, ch) = session(sample);
        run(&mut s, "playlist.addClip", json!({"audio": ch, "track": 0, "start": 10, "len": 768}));
        run(&mut s, "playlist.clipProps", json!({"clip": 0, "fade_in": 5, "fade_out": 5, "gain": -3}));
        let before = s.project.clone();
        // The two seconds go; the gap is shorter than a silence has to be; past its end the sample is silence too.
        let out = run(&mut s, "playlist.stripSilence", json!({"clip": 0}));
        assert_eq!((out["clips"].clone(), out["removed"].as_u64()), (json!([0, 1]), Some(2)));
        assert_eq!(shapes(&s), [(10, 96, 0), (298, 288, 288)]);
        assert_eq!((fades(&s, 0).0, fades(&s, 0).2, fades(&s, 1).0, s.project.clips[1].audio.gain), (5, 0, 0, -3.0));
        run(&mut s, "edit.undo", json!({}));
        assert_eq!(s.project, before, "one undo step");
        // Asked for shorter silences, the gap goes as well.
        run(&mut s, "playlist.stripSilence", json!({"clip": 0, "min": 20}));
        assert_eq!(shapes(&s), [(10, 96, 0), (298, 96, 288), (398, 188, 388)]);
        run(&mut s, "edit.undo", json!({}));

        // Nothing silent in it is nothing to undo; all of it silent is refused.
        run(&mut s, "playlist.setClip", json!({"clip": 0, "len": 90}));
        let steps = s.history().0.len();
        assert_eq!(run(&mut s, "playlist.stripSilence", json!({"clip": 0}))["removed"], 0);
        assert_eq!(s.history().0.len(), steps);
        run(&mut s, "playlist.setClip", json!({"clip": 0, "offset": 120, "len": 90}));
        assert!(s.execute("playlist.stripSilence", &json!({"clip": 0})).unwrap_err().to_string().contains("silent from end to end"));
        // A threshold above the sound makes silence of it.
        run(&mut s, "playlist.setClip", json!({"clip": 0, "offset": 0, "len": 90}));
        assert!(s.execute("playlist.stripSilence", &json!({"clip": 0, "threshold": -1})).is_err());
    }
}
