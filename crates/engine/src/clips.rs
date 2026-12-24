//! Working with audio in the playlist: crossfades between audio clips, cutting clips at the
//! playhead, at a sample's transients and around its silences, and what of its sample a clip
//! plays ([`ClipAudio`]); and merging successive automation clips into one. A clip's own gain,
//! fades, stretch and pitch are `playlist.clipProps` (`audioedit.rs`); bouncing and freezing are
//! in `bounce.rs`.

use std::sync::Arc;

use loopcraft_audio::ticks_to_secs;
use loopcraft_dsp::AudioBuffer;
use loopcraft_project::{AudioProps, AutoPoint, AutomationClip, Clip, ClipSource, FadeCurve, MAX_POINTS, MAX_TICK, STEP, Target, Tick, sampler};
use serde_json::{Value, json};

use crate::arrange::{clip_at, clip_list, clips_for_edit, cut, piece, playhead};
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
            (a.audio.fade_out, a.audio.curve_out) = (overlap, shape);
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
    let clips = cut(s.edit(), &list, &[at]);
    Ok(json!({"tick": at, "clips": clips}))
}

/// Cuts clip `i` at the song ticks `cuts` and answers with the clips it is now.
fn parts(s: &mut Session, i: usize, mut cuts: Vec<Tick>) -> Result<Value> {
    cuts.sort_unstable();
    cuts.dedup();
    if cuts.len() >= MAX_PARTS {
        return Err(Error::BadParam(format!("that would cut the clip into {} parts: {MAX_PARTS} is the most", cuts.len() + 1)));
    }
    Ok(json!({"clips": cut(s.edit(), &[i], &cuts)}))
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
    let mut left = kept.iter().filter_map(|(start, end)| piece(&clip, *start, *end));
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
