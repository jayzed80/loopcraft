//! The playlist's tempo and signature lane: what it adds to the tempo automation clip and how it
//! opens that clip's editor. (The signature changes it shows are markers: `marker.signature`.)

use loopcraft_project::{ClipSource, Project, Target, Tick};
use serde_json::{Value, json};

use crate::arrange::playhead;
use crate::commands::{Command, automation_add, cmd, insert_point, maybe_num, maybe_tick, toggle};
use crate::{Error, Result, Session};

pub use crate::midiio::tempo_at;

pub const COMMANDS: &[Command] = &[
    cmd("playlist.tempoLane", "Tempo and signature lane", "", "", "open? (toggles when omitted)", |s, p| toggle(s, p, |v| &mut v.arrange.tempo_lane)),
    cmd(
        "playlist.tempoChange",
        "Add tempo change",
        "",
        "",
        "tick? (the playhead when omitted), bpm? (the tempo there): a point on the curve of the tempo automation clip that plays there; with no tempo clip \
         in the playlist, one is made and laid over the whole song",
        tempo_change,
    ),
    cmd(
        "playlist.editTempo",
        "Edit tempo curve",
        "",
        "",
        "(opens the automation editor on the tempo clip; makes and places one when there is none)",
        edit_tempo,
    ),
];

/// The tempo automation clips laid in the playlist: where each lies (start, end), how far into
/// its curve it starts, and the automation clip it plays.
fn tempo_clips(project: &Project) -> impl Iterator<Item = (Tick, Tick, Tick, usize)> + '_ {
    project.clips.iter().filter_map(|clip| match clip.source {
        ClipSource::Automation { index } if project.automation.get(index).is_some_and(|auto| auto.target == Target::Tempo) => {
            Some((clip.start, clip.end(), clip.offset, index))
        }
        _ => None,
    })
}

/// Makes sure a tempo clip lies in the playlist: without one, a level curve at the project's
/// tempo over the whole song, in whole bars and as far as `reach`.
fn ensure(s: &mut Session, reach: Tick) -> Result<()> {
    if tempo_clips(&s.project).next().is_some() {
        return Ok(());
    }
    let (bars, level) = (s.project.bars(), s.project.automation_level(&Target::Tempo).unwrap_or(0.5));
    let end = bars.ceil(s.project.song_len().max(reach.saturating_add(1))).max(bars.bar_tick(4));
    automation_add(s, &json!({"target": {"type": "tempo"}, "name": "Tempo", "points": [[0, level], [end, level]], "place": true})).map(drop)
}

fn tempo_change(s: &mut Session, p: &Value) -> Result<Value> {
    let (at, bpm) = (maybe_tick(p, "tick")?.unwrap_or_else(|| playhead(s)), maybe_num(p, "bpm")?);
    ensure(s, at)?;
    // Edit what is heard. If every clip here is silent, keep the last one editable.
    let lies = if let Some((clip, _)) = loopcraft_audio::tempo_clip_at(&s.project, f64::from(at))
        && let ClipSource::Automation { index } = clip.source
    {
        Some((clip.start, clip.end(), clip.offset, index))
    } else {
        tempo_clips(&s.project).filter(|(start, end, ..)| (*start..*end).contains(&at)).last()
    };
    let Some((start, _, offset, automation)) = lies else {
        return Err(Error::BadParam(format!("no tempo clip lies at tick {at}: lengthen the tempo clip in the playlist, or add the change under it")));
    };
    let bpm = bpm.unwrap_or_else(|| tempo_at(&s.project, f64::from(at)));
    let scale = s.project.automation_scale(&Target::Tempo).ok_or_else(|| Error::NotFound("the tempo".into()))?;
    // This tick already plays. Keep the placement covering it, even when the
    // new point lands inside the extra step after a final jump.
    let curve = s.edit().automation.get_mut(automation).ok_or_else(|| Error::NotFound("the tempo clip".into()))?;
    let index = insert_point(&mut curve.points, (at - start).saturating_add(offset), scale.level(bpm as f32));
    Ok(json!({"automation": automation, "index": index, "tick": at, "bpm": tempo_at(&s.project, f64::from(at))}))
}

fn edit_tempo(s: &mut Session, _: &Value) -> Result<Value> {
    ensure(s, 0)?;
    let automation = tempo_clips(&s.project).map(|clip| clip.3).next();
    crate::autoedit::edit(s, &json!({"automation": automation}))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(s: &mut Session, id: &str, p: Value) -> Value {
        s.execute(id, &p).unwrap_or_else(|e| panic!("{id} {p}: {e}"))
    }

    #[test]
    fn a_tempo_change_is_a_point_on_the_tempo_clip_which_is_made_when_there_is_none() {
        let mut s = Session::default();
        run(&mut s, "playlist.addClip", json!({"start": 0, "len": 3072}));
        assert_eq!(run(&mut s, "playlist.tempoLane", json!({})), json!({"open": true}));
        assert_eq!((s.view.arrange.tempo_lane, &s.inspect()["view"]["arrange"]["tempo_lane"]), (true, &json!(true)));
        // The first change makes the clip, level at the project's tempo over the song's eight bars, and puts a point on it.
        let out = run(&mut s, "playlist.tempoChange", json!({"tick": 768, "bpm": 90}));
        assert_eq!((&out["automation"], &out["index"], out["bpm"].as_f64().map(f64::round)), (&json!(0), &json!(1), Some(90.0)));
        let auto = &s.project.automation[0];
        assert_eq!((auto.target.clone(), auto.points.iter().map(|p| p.tick).collect::<Vec<_>>()), (Target::Tempo, vec![0, 768, 3072]));
        let clip = s.project.clips.last().unwrap();
        assert_eq!((clip.start, clip.len, clip.source.clone()), (0, 3072, ClipSource::Automation { index: 0 }));
        assert_eq!([0.0, 768.0, 3071.0].map(|at| tempo_at(&s.project, at).round()), [130.0, 90.0, 130.0]);
        run(&mut s, "edit.undo", json!({}));
        assert!(s.project.automation.is_empty() && s.project.clips.len() == 1, "one step, clip and all");
        run(&mut s, "edit.redo", json!({}));
        // The next one lands on the same clip, at the tempo the curve has there when none is named.
        let out = run(&mut s, "playlist.tempoChange", json!({"tick": 384}));
        assert_eq!((s.project.automation.len(), &out["index"], out["bpm"].as_f64().map(f64::round)), (1, &json!(1), Some(110.0)));
        // Past the clip there is nothing to put it on, and nothing changes.
        let kept = s.project.clone();
        assert!(matches!(s.execute("playlist.tempoChange", &json!({"tick": 9000})), Err(Error::BadParam(_))));
        assert!(std::sync::Arc::ptr_eq(&kept, &s.project));
        // A tick or tempo given as anything but a number is refused, not taken as left out.
        for p in [
            json!({"tick": "768", "bpm": 75}),
            json!({"tick": 768, "bpm": "75"}),
            json!({"tick": [768]}),
            json!({"tick": null, "bpm": 75}),
            json!({"tick": 768, "bpm": null}),
        ] {
            assert!(matches!(s.execute("playlist.tempoChange", &p), Err(Error::BadParam(_))), "{p}");
            assert!(std::sync::Arc::ptr_eq(&kept, &s.project), "{p}");
        }
        // The editor opens on that clip; in a project without one it makes it first.
        run(&mut s, "playlist.editTempo", json!({}));
        assert_eq!(s.view.automation.clip, Some(0));
        let mut s = Session::default();
        run(&mut s, "playlist.editTempo", json!({}));
        assert_eq!((s.view.automation.clip, s.project.automation.len(), s.project.clips[0].len), (Some(0), 1, 4 * 384));
    }

    #[test]
    fn the_tempo_clip_that_is_made_goes_on_a_track_that_plays() {
        let mut s = Session::default();
        run(&mut s, "playlist.track", json!({"track": 0, "locked": true}));
        run(&mut s, "playlist.track", json!({"track": 1, "muted": true}));
        let out = run(&mut s, "playlist.tempoChange", json!({"tick": 0, "bpm": 75}));
        assert_eq!(out["bpm"].as_f64().map(f64::round), Some(75.0), "the change plays: {out}");
        let track = s.project.clips.last().map(|clip| clip.track);
        assert!(track.is_some_and(|t| s.project.track_audible(t) && !s.project.tracks[t].locked), "on {track:?}");
    }

    #[test]
    fn with_no_track_playing_the_tempo_clip_still_goes_on_an_empty_one() {
        let mut s = Session::default();
        run(&mut s, "playlist.addClip", json!({"track": 0, "start": 0, "pattern": 0}));
        for track in 0..s.project.tracks.len() {
            run(&mut s, "playlist.track", json!({"track": track, "muted": true}));
        }
        run(&mut s, "playlist.tempoChange", json!({"tick": 0, "bpm": 75}));
        let track = s.project.clips.last().map(|clip| clip.track);
        assert!(track.is_some_and(|t| s.project.clips.iter().filter(|c| c.track == t).count() == 1), "alone on {track:?}");
    }

    #[test]
    fn the_tempo_clip_skips_an_empty_track_whose_group_is_muted() {
        let mut s = Session::default();
        // Track 0 empty, its own mute off but its group muted; track 1 holds a clip and plays; every other track muted.
        let group = run(&mut s, "playlist.groupTracks", json!({"from": 0, "to": 0}))["group"].clone();
        run(&mut s, "playlist.trackGroup", json!({"group": group, "muted": true}));
        run(&mut s, "playlist.addClip", json!({"track": 1, "start": 0, "pattern": 0}));
        for track in 2..s.project.tracks.len() {
            run(&mut s, "playlist.track", json!({"track": track, "muted": true}));
        }
        assert!(!s.project.tracks[0].muted && !s.project.track_audible(0), "track 0 is silenced by its group alone");
        let out = run(&mut s, "playlist.tempoChange", json!({"tick": 0, "bpm": 75}));
        assert_eq!((s.project.clips.last().map(|clip| clip.track), out["bpm"].as_f64().map(f64::round)), (Some(1), Some(75.0)), "{out}");
    }

    #[test]
    fn an_audio_clip_placed_under_the_tempo_curve_lasts_as_long_as_its_sound() {
        use loopcraft_project::{Channel, Plugin, PluginKind};
        const RATE: u32 = 8000;
        // A second of sound, at a project tempo of 130 under a curve that holds twice that.
        let mut s = Session::default();
        s.add_sample("second.wav", loopcraft_dsp::AudioBuffer { sample_rate: RATE, channels: vec![vec![0.5; RATE as usize]] });
        let plugin = Plugin { sample: "second.wav".into(), ..Plugin::new(PluginKind::Sampler) };
        let channel = s.edit().add_channel(Channel { plugin, ..Channel::default() }).unwrap();
        run(&mut s, "playlist.tempoChange", json!({"tick": 0, "bpm": 260}));
        let level = s.project.automation[0].points.iter().map(|point| point.value).fold(0.0, f32::max);
        s.edit().automation[0].points.iter_mut().for_each(|point| point.value = level);
        assert_eq!(tempo_at(&s.project, 600.0).round(), 260.0);
        // Wherever it starts, the clip lasts the second the curve plays its sound in, and not a tick more.
        let secs = |s: &Session, tick: Tick| loopcraft_audio::song_secs(&s.project, f64::from(tick));
        for start in [0, 96] {
            let out = run(&mut s, "playlist.addClip", json!({"audio": channel, "track": 2, "start": start}));
            let (from, end) = s.project.clips.get(out["clip"].as_u64().unwrap() as usize).map(|clip| (clip.start, clip.end())).unwrap();
            let lasts = |end: Tick| secs(&s, end) - secs(&s, from);
            assert!(lasts(end) >= 1.0 - 1e-9 && lasts(end - 1) < 1.0, "the clip lasts {} s", lasts(end));
            // So the whole of the sound is heard, up to its last moment: played alone, with no other clip over its end.
            let audio = loopcraft_audio::render_span(s.project.clone(), s.bank(), RATE, loopcraft_audio::PlayMode::Song, Some((from, end)), 0.0).0;
            let last = &audio.channels[0][RATE as usize * 9 / 10..RATE as usize * 98 / 100];
            assert!(last.iter().all(|x| x.abs() > 0.1), "the end of the sound at {start} is cut off");
            run(&mut s, "edit.undo", json!({}));
        }
    }

    /// A session at `bpm` with a sampler channel playing `frames` of sound at 8 kHz, and its channel.
    fn sampled(bpm: f32, frames: usize) -> (Session, usize) {
        use loopcraft_project::{Channel, Plugin, PluginKind};
        let mut s = Session::default();
        s.edit().tempo = bpm;
        s.add_sample("sound.wav", loopcraft_dsp::AudioBuffer { sample_rate: 8000, channels: vec![vec![0.5; frames]] });
        let plugin = Plugin { sample: "sound.wav".into(), ..Plugin::new(PluginKind::Sampler) };
        let channel = s.edit().add_channel(Channel { plugin, ..Channel::default() }).unwrap();
        (s, channel)
    }

    /// Lays a tempo clip at `start`, `len` ticks long, whose curve is `points` as [tick, bpm]; the first one holds.
    fn tempo_clip(s: &mut Session, start: Tick, len: Tick, points: &[(Tick, f32)]) {
        automated(s, Target::Tempo, start, len, points);
    }

    /// Lays a clip automating `target` at `start`, `len` ticks long, whose curve is `points` as [tick, value]; the first one holds.
    fn automated(s: &mut Session, target: Target, start: Tick, len: Tick, points: &[(Tick, f32)]) {
        let scale = s.project.automation_scale(&target).unwrap();
        let points: Vec<_> = points.iter().map(|&(tick, value)| json!([tick, scale.level(value)])).collect();
        let out = run(s, "automation.add", json!({"target": target, "points": points, "place": true}));
        s.edit().automation[out["automation"].as_u64().unwrap() as usize].points[0].mode = loopcraft_project::CurveMode::Hold;
        run(s, "playlist.setClip", json!({"clip": out["clip"], "start": start, "len": len}));
    }

    /// The ticks of the audio clip `playlist.addClip` places at `start`.
    fn placed_len(s: &mut Session, channel: usize, start: Tick) -> Tick {
        let out = run(s, "playlist.addClip", json!({"audio": channel, "track": 5, "start": start}));
        s.project.clips[out["clip"].as_u64().unwrap() as usize].len
    }

    #[test]
    fn an_audio_clip_at_the_project_tempo_is_as_long_wherever_it_lands() {
        // 0.4 s at 25 BPM is 16 ticks, however far from the start of the song the clip lands.
        let (mut s, channel) = sampled(25.0, 3200);
        assert_eq!([0, 1_000_000_000].map(|start| placed_len(&mut s, channel, start)), [16, 16]);
    }

    #[test]
    fn an_audio_clip_under_a_slower_then_faster_curve_takes_the_fewest_ticks_its_sound_fits_in() {
        // At 120 BPM, a curve that holds 60 BPM for a beat and then 480: 1.1625 s lasts 224 ticks at
        // the project tempo, and that happens to be as long along the curve, but 221 already hold it.
        let (mut s, channel) = sampled(120.0, 9300);
        tempo_clip(&mut s, 0, 3072, &[(0, 60.0), (96, 480.0), (3072, 480.0)]);
        assert_eq!(placed_len(&mut s, channel, 0), 221);
        let lasts = |end: f64| loopcraft_audio::song_secs(&s.project, end);
        assert!(lasts(221.0) >= 1.1625 - 1e-9 && lasts(220.0) < 1.1625, "{} {}", lasts(220.0), lasts(221.0));
    }

    #[test]
    fn an_audio_clip_stretched_to_the_tempo_is_as_long_as_its_beats() {
        use loopcraft_project::sampler;
        // A second at 120 BPM, silent but for a tone near its end, under a curve that holds 60 BPM for eight bars.
        let (mut s, channel) = sampled(120.0, 8000);
        let tone = |i: usize| if (7000..7800).contains(&i) { 0.5 * (i as f32 * 0.4).sin() } else { 0.0 };
        s.add_sample("sound.wav", loopcraft_dsp::AudioBuffer { sample_rate: 8000, channels: vec![(0..8000).map(tone).collect()] });
        tempo_clip(&mut s, 0, 3072, &[(0, 60.0), (3072, 60.0)]);
        let mut placed = |tempo: f32, looped: f32, start: Tick| {
            let plugin = &mut s.edit().channels[channel].plugin;
            assert!(plugin.set(sampler::STRETCH, 1.0) && plugin.set(sampler::TEMPO, tempo) && plugin.set(sampler::LOOP, looped));
            let len = placed_len(&mut s, channel, start);
            let out = loopcraft_audio::render_span(s.project.clone(), s.bank(), 8000, loopcraft_audio::PlayMode::Song, Some((start, start + len)), 0.0).0;
            s.edit().clips.pop();
            // The tone is heard near the end of the clip, if all of the sample plays in it.
            let heard = out.channels[0].iter().rposition(|x| x.abs() > 0.1).unwrap_or(0);
            (len, heard as f64 / out.frames() as f64 > 0.9)
        };
        // Its beats, at its own tempo, wherever it lies: under the curve and past it.
        assert_eq!([0, 4608].map(|start| placed(120.0, 0.0, start)), [(192, true); 2]);
        assert_eq!([0, 4608].map(|start| placed(100.0, 0.0, start)), [(160, true); 2]);
        // A looping sampler does not follow the curve: its copy, a second long, plays in real time.
        assert_eq!([0, 4608].map(|start| placed(120.0, 1.0, start)), [(96, true), (192, true)]);
    }

    #[test]
    fn an_audio_clip_of_a_pitched_sampler_that_stretches_lasts_as_long_as_its_sound() {
        use loopcraft_project::sampler;
        // A second, silent but for a tone near its end, stretched from `own` BPM, at `pitch` semitones
        // on the sampler and `lowered` on the channel, in a project at `bpm` with a curve holding `curve` over eight bars.
        let heard_at = |bpm: f32, curve: Option<f32>, own: f32, pitch: f32, lowered: f32| {
            let (mut s, channel) = sampled(bpm, 8000);
            let tone = |i: usize| if (7000..7800).contains(&i) { 0.5 * (i as f32 * 0.4).sin() } else { 0.0 };
            s.add_sample("sound.wav", loopcraft_dsp::AudioBuffer { sample_rate: 8000, channels: vec![(0..8000).map(tone).collect()] });
            if let Some(curve) = curve {
                tempo_clip(&mut s, 0, 3072, &[(0, curve), (3072, curve)]);
            }
            s.edit().channels[channel].pitch = lowered;
            let plugin = &mut s.edit().channels[channel].plugin;
            assert!(plugin.set(sampler::STRETCH, 1.0) && plugin.set(sampler::TEMPO, own) && plugin.set(sampler::PITCH, pitch));
            let len = placed_len(&mut s, channel, 0);
            let out = loopcraft_audio::render_span(s.project.clone(), s.bank(), 8000, loopcraft_audio::PlayMode::Song, Some((0, len)), 0.0).0;
            // How far into the clip the tone is last heard.
            let heard = out.channels[0].iter().rposition(|x| x.abs() > 0.1).unwrap_or(0);
            (len, heard as f64 / out.frames() as f64)
        };
        // The tone is heard near the end of the clip, if all of the sample plays in it.
        let placed = |bpm, curve, own, pitch, lowered| {
            let (len, heard) = heard_at(bpm, curve, own, pitch, lowered);
            (len, heard > 0.9)
        };
        // An octave down on the channel, its half-second copy plays for a second, with no curve or under one.
        assert_eq!(placed(120.0, None, 60.0, 0.0, -12.0), (192, true));
        assert_eq!(placed(120.0, Some(60.0), 120.0, 0.0, -12.0), (384, true));
        // Two octaves up on the sampler, the stored tempo's copy is stretched as far as it goes, but the
        // curve warps the sample itself: its four beats.
        assert_eq!(placed(50.0, Some(120.0), 240.0, 24.0, 0.0), (384, true));
        // An octave up on the channel, under the curve: the warped copy still needs the sample's two
        // beats, and the voice reaches the tone at its end halfway through the clip.
        let (len, heard) = heard_at(120.0, Some(60.0), 120.0, 0.0, 12.0);
        assert!(len == 192 && heard > 0.4, "{len} ticks, the tone last heard {heard} of the way in");
    }

    #[test]
    fn an_audio_clip_is_sized_by_the_pitch_its_channel_starts_it_at() {
        // A second, silent but for a tone near its end, in a project at 120 BPM under a 60 BPM curve. The
        // channel is stored an octave up, but pitch automation holds it at its own pitch over the clip.
        let (mut s, channel) = sampled(120.0, 8000);
        let tone = |i: usize| if (7000..7800).contains(&i) { 0.5 * (i as f32 * 0.4).sin() } else { 0.0 };
        s.add_sample("sound.wav", loopcraft_dsp::AudioBuffer { sample_rate: 8000, channels: vec![(0..8000).map(tone).collect()] });
        tempo_clip(&mut s, 0, 3072, &[(0, 60.0), (3072, 60.0)]);
        let id = s.project.channels[channel].id;
        automated(&mut s, Target::ChannelPitch { channel: id }, 0, 3072, &[(0, 0.0), (3072, 0.0)]);
        s.edit().channels[channel].pitch = 12.0;
        let len = placed_len(&mut s, channel, 0);
        assert_eq!(len, 96);
        let out = loopcraft_audio::render_span(s.project.clone(), s.bank(), 8000, loopcraft_audio::PlayMode::Song, Some((0, len)), 0.0).0;
        let heard = out.channels[0].iter().rposition(|x| x.abs() > 0.1).unwrap_or(0);
        assert!(heard as f64 / out.frames() as f64 > 0.8, "the end of the sound is cut off");
    }

    #[test]
    fn an_audio_clip_may_end_past_the_last_tick_a_clip_can_start_at() {
        // At 130 BPM, a second placed 48 ticks before the last start, under a 260 BPM curve over those
        // 48 ticks: they play 0.115 s, and the 184 ticks at 130 BPM after them the rest.
        let (mut s, channel) = sampled(130.0, 8000);
        let start = loopcraft_project::MAX_TICK - 48;
        tempo_clip(&mut s, start, 48, &[(0, 260.0), (48, 260.0)]);
        assert_eq!(s.project.clips.last().map(|clip| (clip.start, clip.len)), Some((start, 48)));
        assert_eq!(placed_len(&mut s, channel, start), 232);
    }
}
