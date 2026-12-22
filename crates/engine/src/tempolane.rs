//! The playlist's tempo and signature lane: what it adds to the tempo automation clip and how it
//! opens that clip's editor. (The signature changes it shows are markers: `marker.signature`.)

use loopcraft_project::{ClipSource, Project, Target, Tick};
use serde_json::{Value, json};

use crate::arrange::playhead;
use crate::commands::{Command, automation_add, cmd, insert_point, num, tick, toggle};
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
    // A value that is no number is a mistake, not a "left out": it would put the point elsewhere.
    if let Some(key) = ["tick", "bpm"].into_iter().find(|key| p.get(key).is_some_and(|v| !v.is_null() && !v.is_number())) {
        return Err(Error::BadParam(format!("'{key}' must be a number")));
    }
    let at = tick(p, "tick").unwrap_or_else(|| playhead(s));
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
    let bpm = num(p, "bpm").unwrap_or_else(|| tempo_at(&s.project, f64::from(at)));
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
        // The editor opens on that clip; in a project without one it makes it first.
        run(&mut s, "playlist.editTempo", json!({}));
        assert_eq!(s.view.automation.clip, Some(0));
        let mut s = Session::default();
        run(&mut s, "playlist.editTempo", json!({}));
        assert_eq!((s.view.automation.clip, s.project.automation.len(), s.project.clips[0].len), (Some(0), 1, 4 * 384));
    }

    #[test]
    fn a_tick_or_tempo_that_is_no_number_is_refused_not_taken_as_left_out() {
        let mut s = Session::default();
        run(&mut s, "playlist.tempoChange", json!({"tick": 384, "bpm": 100}));
        for p in [json!({"tick": "768", "bpm": 75}), json!({"tick": 768, "bpm": "75"}), json!({"tick": [768]}), json!({"bpm": true})] {
            let kept = s.project.clone();
            assert!(matches!(s.execute("playlist.tempoChange", &p), Err(Error::BadParam(m)) if m.contains("must be a number")), "{p}");
            assert!(std::sync::Arc::ptr_eq(&kept, &s.project), "{p} changed nothing");
        }
        // Left out, or null, they are still the playhead and the tempo there.
        let out = run(&mut s, "playlist.tempoChange", json!({"tick": null, "bpm": null}));
        assert_eq!((&out["tick"], out["bpm"].as_f64().map(f64::round)), (&json!(0), Some(130.0)));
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
}
