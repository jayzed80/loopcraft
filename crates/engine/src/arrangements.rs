//! Arrangements: several versions of the song in one project, each with playlist tracks, clips and
//! markers of its own over the patterns, channels and mixer they share. The playlist shows the
//! current one, and song playback and export play it ([`loopcraft_project::Arrangement`]).

use loopcraft_project::{Arrangement, MAX_ARRANGEMENTS, MAX_TICK};
use serde_json::{Value, json};

use crate::commands::{Command, cmd, fits_track, index, missing, num, text};
use crate::{Error, Result, Session};

pub const COMMANDS: &[Command] = &[
    cmd("arrangement.add", "Add arrangement", "", "", "name? (an empty one after the current one, which it becomes)", add),
    cmd("arrangement.clone", "Clone arrangement", "", "", "arrangement? (the current one when omitted; the copy follows it and becomes current)", clone),
    cmd("arrangement.select", "Switch arrangement", "", "", "arrangement (the one the playlist shows and the song plays)", select),
    cmd("arrangement.rename", "Rename arrangement", "", "", "arrangement? (the current one when omitted), name", rename),
    cmd("arrangement.remove", "Delete arrangement", "", "", "arrangement? (the current one when omitted; the last one stays)", remove),
    cmd("arrangement.move", "Move arrangement", "", "", "arrangement? (the current one when omitted), to (its new place in the list)", move_to),
    cmd("arrangement.layer", "Layer arrangement", "", "", "arrangement (laid over the current one), at? (ticks; the time selection's start, else 0)", layer),
];

/// The arrangement `p` names, which must exist: the current one when it names none.
fn place(s: &Session, p: &Value) -> Result<usize> {
    let i = index(p, "arrangement", s.project.arrangement)?;
    if i < s.project.arrangements.len() { Ok(i) } else { Err(missing("arrangement", i)) }
}

fn name(p: &Value) -> Option<String> {
    text(p, "name").map(|n| n.chars().take(64).collect())
}

/// Whether command `id` puts another arrangement in the playlist, and the one there now stays in
/// the project.
pub(crate) fn switches(s: &Session, id: &str, p: &Value) -> bool {
    let room = s.project.arrangements.len() < MAX_ARRANGEMENTS;
    match id {
        "arrangement.add" => room,
        "arrangement.clone" => room && place(s, p).is_ok(),
        "arrangement.select" => p.get("arrangement").is_some() && place(s, p).is_ok_and(|i| i != s.project.arrangement),
        _ => false,
    }
}

/// Whether command `id` deleted the arrangement that was current in `before`.
pub(crate) fn removes_current(before: &loopcraft_project::Project, id: &str, p: &Value) -> bool {
    id == "arrangement.remove" && index(p, "arrangement", before.arrangement).is_ok_and(|i| i == before.arrangement)
}

/// Puts `arrangement` after arrangement `after` and makes it current.
fn insert(s: &mut Session, arrangement: Arrangement, after: usize) -> Result<Value> {
    if s.project.arrangements.len() >= MAX_ARRANGEMENTS {
        return Err(Error::BadParam(format!("a project holds {MAX_ARRANGEMENTS} arrangements at most")));
    }
    let project = s.edit();
    let at = (after + 1).min(project.arrangements.len());
    project.arrangements.insert(at, arrangement);
    // The current one moves up a place when the new one goes in before it.
    if at <= project.arrangement {
        project.arrangement += 1;
    }
    project.switch_arrangement(at);
    Ok(json!({"arrangement": at}))
}

fn add(s: &mut Session, p: &Value) -> Result<Value> {
    let name = name(p).unwrap_or_else(|| format!("Arrangement {}", s.project.arrangements.len() + 1));
    let current = s.project.arrangement;
    insert(s, Arrangement::new(name), current)
}

fn clone(s: &mut Session, p: &Value) -> Result<Value> {
    let i = place(s, p)?;
    let mut copy = s.project.arrangement_at(i).ok_or_else(|| missing("arrangement", i))?;
    copy.name = name(p).unwrap_or_else(|| format!("{} (copy)", copy.name).chars().take(64).collect());
    insert(s, copy, i)
}

fn select(s: &mut Session, p: &Value) -> Result<Value> {
    if p.get("arrangement").is_none() {
        return Err(Error::BadParam("'arrangement' is required".into()));
    }
    let i = place(s, p)?;
    if i != s.project.arrangement {
        s.edit().switch_arrangement(i);
    }
    Ok(json!({"arrangement": i}))
}

fn rename(s: &mut Session, p: &Value) -> Result<Value> {
    let i = place(s, p)?;
    let name = name(p).ok_or_else(|| Error::BadParam("'name' is required".into()))?;
    if let Some(a) = s.edit().arrangements.get_mut(i) {
        a.name = name;
    }
    Ok(json!({"arrangement": i}))
}

fn remove(s: &mut Session, p: &Value) -> Result<Value> {
    let i = place(s, p)?;
    let count = s.project.arrangements.len();
    if count < 2 {
        return Err(Error::BadParam("a project keeps one arrangement at least".into()));
    }
    let project = s.edit();
    // The current one goes after the playlist has moved on to its neighbour.
    if i == project.arrangement {
        project.switch_arrangement(if i + 1 < count { i + 1 } else { i - 1 });
    }
    project.arrangements.remove(i);
    if project.arrangement > i {
        project.arrangement -= 1;
    }
    Ok(json!({"arrangement": project.arrangement}))
}

fn move_to(s: &mut Session, p: &Value) -> Result<Value> {
    let from = place(s, p)?;
    let to = p.get("to").map(|_| index(p, "to", 0)).transpose()?.ok_or_else(|| Error::BadParam("'to' (a place in the list) is required".into()))?;
    let project = s.edit();
    let to = to.min(project.arrangements.len() - 1);
    let moved = project.arrangements.remove(from);
    project.arrangements.insert(to, moved);
    // The current one stays current, wherever the move leaves it.
    let current = project.arrangement;
    project.arrangement = match current {
        _ if current == from => to,
        _ if from < current && current <= to => current - 1,
        _ if to <= current && current < from => current + 1,
        _ => current,
    };
    Ok(json!({"arrangement": to}))
}

/// Lays the clips of the arrangement `p` names over the current one's from `at`: each keeps its
/// place from the start of the song, its track and what it plays. The clips already there stay,
/// and the other arrangement is left as it was. A locked track that would take something it does
/// not hold refuses the whole layer.
fn layer(s: &mut Session, p: &Value) -> Result<Value> {
    if p["arrangement"].is_null() {
        return Err(Error::BadParam("'arrangement' is required".into()));
    }
    let i = place(s, p)?;
    if i == s.project.arrangement {
        return Err(Error::BadParam("choose another arrangement to layer".into()));
    }
    let source = s.project.arrangement_at(i).ok_or_else(|| missing("arrangement", i))?;
    if source.clips.is_empty() {
        return Err(Error::BadParam(format!("arrangement {i} has no clips to layer")));
    }
    let at = num(p, "at").map(|v| v as u32).or(s.view.arrange.time.map(|time| time.0)).unwrap_or(0);
    let mut copies = source.clips;
    for clip in &mut copies {
        clip.start = clip
            .start
            .checked_add(at)
            .filter(|&start| start <= MAX_TICK)
            .ok_or_else(|| Error::BadParam("a layered clip would start beyond the timeline".into()))?;
        fits_track(&s.project, clip.track, &clip.source)?;
    }
    let project = s.edit();
    // Tracks the other arrangement has and this one lacks are added, so every clip keeps its own.
    let need = copies.iter().map(|c| c.track + 1).max().unwrap_or(0);
    if need > project.tracks.len() {
        project.tracks.resize_with(need, Default::default);
    }
    let from = project.clips.len();
    project.clips.extend(copies);
    crate::workspace::fresh_groups(&mut project.clips, from);
    Ok(json!({"arrangement": i, "at": at, "clips": (from..project.clips.len()).collect::<Vec<_>>()}))
}

#[cfg(test)]
mod tests {
    use loopcraft_audio::{PlayMode, render_offline};
    use loopcraft_project::{ClipSource, MarkerKind};

    use super::*;

    fn run(s: &mut Session, id: &str, p: Value) -> Value {
        s.execute(id, &p).unwrap_or_else(|e| panic!("{id} {p}: {e}"))
    }

    fn names(s: &Session) -> Vec<&str> {
        s.project.arrangements.iter().map(|a| a.name.as_str()).collect()
    }

    #[test]
    fn arrangements_are_added_cloned_switched_and_each_plays_its_own() {
        let mut s = Session::default();
        run(&mut s, "file.openDemo", json!({}));
        let (clips, markers) = (s.project.clips.clone(), s.project.markers.clone());
        assert_eq!(run(&mut s, "arrangement.clone", json!({}))["arrangement"], 1);
        assert_eq!((names(&s), s.project.clips == clips), (vec!["Arrangement 1", "Arrangement 1 (copy)"], true));
        // The copy is edited apart from the original: the first clip goes, and a marker comes.
        run(&mut s, "playlist.removeClips", json!({"clips": [0]}));
        run(&mut s, "marker.add", json!({"tick": 384, "name": "Edit"}));
        assert_eq!(run(&mut s, "arrangement.select", json!({"arrangement": 0}))["arrangement"], 0);
        assert_eq!((s.project.clips == clips, s.project.markers == markers), (true, true), "the original is as it was");
        // A pattern deleted is gone from every arrangement's clips; the rest follow it to its place.
        let of = |s: &Session, index| s.project.all_clips().filter(|c| c.source == ClipSource::Pattern { index }).count();
        let (first, second, all) = (of(&s, 0), of(&s, 1), s.project.all_clips().count());
        assert!(first > s.project.clips.iter().filter(|c| c.source == ClipSource::Pattern { index: 0 }).count() && second > 0);
        run(&mut s, "pattern.remove", json!({"pattern": 0}));
        assert_eq!((s.project.all_clips().count(), of(&s, 0)), (all - first, second));
        assert!((*s.project).clone().sanitise().is_empty());
        // Song playback and export follow the current one: an empty arrangement plays nothing.
        let song = |s: &Session| render_offline(s.project.clone(), s.bank(), 8000, PlayMode::Song, 0.0).frames();
        let full = song(&s);
        run(&mut s, "arrangement.add", json!({"name": "Sketch"}));
        assert_eq!((names(&s)[1], s.project.arrangement, s.project.clips.len(), song(&s)), ("Sketch", 1, 0, 0));
        assert!(full > 0);
        // Each is one step to undo.
        run(&mut s, "edit.undo", json!({}));
        assert_eq!((s.project.arrangements.len(), s.project.arrangement), (2, 0));
        assert_eq!(s.inspect()["project"]["arrangements"][1]["name"], "Arrangement 1 (copy)");
    }

    #[test]
    fn a_jump_marker_follows_the_marker_it_goes_to_and_jumps_wait_for_their_line() {
        let mut s = Session::default();
        run(&mut s, "marker.add", json!({"tick": 384, "name": "Chorus"}));
        run(&mut s, "marker.add", json!({"tick": 1536, "name": "Again", "kind": "jump", "to": 384}));
        let jump = |s: &Session| s.project.markers.iter().find(|m| m.kind == MarkerKind::Jump).map(|m| (m.tick, m.to));
        assert_eq!(jump(&s), Some((1536, 384)));
        // Moved, the marker takes the jump to it along; space put in before both moves both.
        run(&mut s, "marker.set", json!({"marker": 0, "tick": 768}));
        assert_eq!(jump(&s), Some((1536, 768)));
        run(&mut s, "playlist.insertSpace", json!({"tick": 0, "len": 384}));
        assert_eq!(jump(&s), Some((1920, 1152)));
        // Another kind names no place.
        run(&mut s, "marker.set", json!({"marker": 1, "kind": "skip"}));
        assert_eq!((s.project.markers[1].kind, s.project.markers[1].to), (MarkerKind::Skip, 0));
        assert!(s.execute("marker.set", &json!({"marker": 1, "kind": "teleport"})).is_err());
        // The line a jump waits for is the project's, one step to undo.
        assert_eq!(run(&mut s, "playlist.quantizeJumps", json!({"value": "bar"}))["value"], "bar");
        assert!(s.execute("playlist.quantizeJumps", &json!({"value": "3bars"})).is_err());
        run(&mut s, "edit.undo", json!({}));
        assert_eq!(s.project.jumps, loopcraft_project::perform::Quantize::None);
        assert!((*s.project).clone().sanitise().is_empty());
    }

    #[test]
    fn another_arrangement_is_layered_at_the_selection_or_the_song_start() {
        let dir = std::env::temp_dir().join(format!("loopcraft-layer-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("song.loopproj");
        let bar = |n: u32| (n - 1) * 4 * loopcraft_project::PPQ;
        let clip = |s: &mut Session, track: usize, at: u32| run(s, "playlist.addClip", json!({"track": track, "start": bar(at), "len": 384}));
        // A: clips at bars 5 and 9, grouped. B: clips at bars 2 and 4 on other tracks, grouped too.
        let mut s = Session::default();
        run(&mut s, "arrangement.rename", json!({"name": "A"}));
        clip(&mut s, 0, 5);
        clip(&mut s, 1, 9);
        run(&mut s, "playlist.group", json!({"clips": [0, 1]}));
        run(&mut s, "arrangement.add", json!({"name": "B"}));
        clip(&mut s, 2, 2);
        clip(&mut s, 3, 4);
        run(&mut s, "playlist.group", json!({"clips": [0, 1]}));
        let b = s.project.arrangement_at(1).unwrap();
        run(&mut s, "arrangement.select", json!({"arrangement": 0}));
        let a = s.project.clips.clone();
        let placed = |s: &Session| s.project.clips.iter().map(|c| (c.track, c.start)).collect::<Vec<_>>();

        // At the start of bars 5–6 selected, B's clips land at bars 6 and 8; A's stay where they were.
        run(&mut s, "playlist.selectTime", json!({"start": bar(5), "end": bar(7)}));
        let layered = run(&mut s, "arrangement.layer", json!({"arrangement": 1}));
        assert_eq!((layered["at"].clone(), layered["clips"].clone()), (json!(bar(5)), json!([2, 3])));
        assert_eq!(placed(&s), vec![(0, bar(5)), (1, bar(9)), (2, bar(6)), (3, bar(8))]);
        assert_eq!((s.project.clips[2].source.clone(), s.project.clips[..2].to_vec()), (b.clips[0].source.clone(), a.clone()));
        // The copies are a group of their own, apart from A's.
        let groups: Vec<u32> = s.project.clips.iter().map(|c| c.group).collect();
        assert!(groups[2] == groups[3] && groups[2] != groups[0], "{groups:?}");
        assert_eq!(s.project.arrangement_at(1), Some(b.clone()), "B is as it was");
        // One step to undo.
        run(&mut s, "edit.undo", json!({}));
        assert_eq!(s.project.clips, a);

        // At the song start, they keep bars 2 and 4, and do after saving and opening again.
        run(&mut s, "playlist.selectTime", json!({}));
        run(&mut s, "arrangement.layer", json!({"arrangement": 1}));
        assert_eq!(placed(&s)[2..], [(2, bar(2)), (3, bar(4))]);
        run(&mut s, "file.saveAs", json!({"path": path}));
        let mut opened = Session::default();
        run(&mut opened, "file.open", json!({"path": path}));
        assert_eq!((placed(&opened), opened.project.arrangement_at(1)), (placed(&s), Some(b.clone())));
        run(&mut s, "edit.undo", json!({}));

        // A track B needs that A lacks is added; a locked track that would take other content
        // refuses the whole layer, leaving A as it was.
        let tracks = s.project.tracks.len();
        run(&mut s, "playlist.deleteTrack", json!({"track": tracks - 1}));
        run(&mut s, "arrangement.select", json!({"arrangement": 1}));
        clip(&mut s, tracks - 1, 1);
        let b = s.project.arrangement_at(1).unwrap();
        run(&mut s, "arrangement.select", json!({"arrangement": 0}));
        run(&mut s, "arrangement.layer", json!({"arrangement": 1}));
        assert_eq!((s.project.tracks.len(), s.project.clips[4].track), (tracks, tracks - 1));
        run(&mut s, "edit.undo", json!({}));
        assert_eq!((s.project.tracks.len(), &s.project.clips), (tracks - 1, &a));
        run(&mut s, "playlist.track", json!({"track": 2, "locked": true}));
        let before = (*s.project).clone();
        assert!(s.execute("arrangement.layer", &json!({"arrangement": 1})).is_err());
        assert_eq!(*s.project, before, "nothing of B is laid over A");
        assert_eq!(s.project.arrangement_at(1), Some(b));
        assert!(s.execute("arrangement.layer", &json!({})).is_err() && s.execute("arrangement.layer", &json!({"arrangement": 5})).is_err());
        // An empty one has nothing to lay; anything may be laid over it.
        run(&mut s, "arrangement.add", json!({}));
        assert!(s.execute("arrangement.layer", &json!({"arrangement": 1})).is_err() && s.execute("arrangement.layer", &json!({"arrangement": 0})).is_ok());
        assert!((*s.project).clone().sanitise().is_empty());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn layer_rejects_self_and_out_of_range_starts_before_editing() {
        let mut s = Session::default();
        run(&mut s, "playlist.addClip", json!({"start": 0}));
        run(&mut s, "playlist.addClip", json!({"start": 2}));
        run(&mut s, "arrangement.clone", json!({}));
        let before = s.project.clone();
        for params in [json!({"arrangement": 1}), json!({"arrangement": null}), json!({"arrangement": 0, "at": MAX_TICK - 1})] {
            assert!(s.execute("arrangement.layer", &params).is_err(), "{params}");
            assert_eq!(s.project, before);
        }
        run(&mut s, "arrangement.layer", json!({"arrangement": 0, "at": MAX_TICK - 2}));
        assert_eq!(s.project.clips[3].start, MAX_TICK);
    }

    /// `arrangement.clone` says the copy follows the arrangement it copies.
    #[test]
    fn a_clone_of_another_arrangement_follows_it() {
        let mut s = Session::default();
        run(&mut s, "arrangement.rename", json!({"name": "A"}));
        run(&mut s, "arrangement.add", json!({"name": "B"}));
        run(&mut s, "arrangement.add", json!({"name": "C"}));
        // C is current; clone A.
        run(&mut s, "arrangement.clone", json!({"arrangement": 0}));
        assert_eq!(names(&s), vec!["A", "A (copy)", "B", "C"]);
    }

    /// A copy put in before the current arrangement leaves every arrangement's clips with it, and
    /// undo brings back the list and the arrangement that was current.
    #[test]
    fn a_clone_put_before_the_current_arrangement_keeps_each_ones_clips() {
        let mut s = Session::default();
        run(&mut s, "arrangement.rename", json!({"name": "A"}));
        run(&mut s, "playlist.addClip", json!({"start": 0}));
        run(&mut s, "arrangement.add", json!({"name": "B"}));
        run(&mut s, "playlist.addClip", json!({"start": 96}));
        let (a, b) = (s.project.arrangement_at(0).unwrap(), s.project.arrangement_at(1).unwrap());
        let before = (*s.project).clone();
        // B is current; clone A.
        assert_eq!(run(&mut s, "arrangement.clone", json!({"arrangement": 0}))["arrangement"], 1);
        assert_eq!((names(&s), s.project.arrangement), (vec!["A", "A (copy)", "B"], 1));
        let copy = Arrangement { name: "A (copy)".into(), ..a.clone() };
        let all: Vec<_> = (0..3).filter_map(|i| s.project.arrangement_at(i)).collect();
        assert_eq!(all, vec![a, copy, b]);
        assert!((*s.project).clone().sanitise().is_empty());
        run(&mut s, "edit.undo", json!({}));
        assert_eq!(*s.project, before);
    }

    #[test]
    fn arrangements_are_renamed_moved_and_deleted_and_one_always_stays() {
        let mut s = Session::default();
        run(&mut s, "arrangement.add", json!({"name": "B"}));
        run(&mut s, "arrangement.add", json!({"name": "C"}));
        run(&mut s, "marker.add", json!({"tick": 0, "name": "in C", "kind": "stop"}));
        run(&mut s, "arrangement.rename", json!({"arrangement": 0, "name": "A"}));
        // C, the current one, moves to the front and stays current.
        run(&mut s, "arrangement.move", json!({"to": 0}));
        assert_eq!((names(&s), s.project.arrangement), (vec!["C", "A", "B"], 0));
        run(&mut s, "arrangement.move", json!({"arrangement": 2, "to": 0}));
        assert_eq!((names(&s), s.project.arrangement), (vec!["B", "C", "A"], 1));
        assert_eq!(s.project.markers[0].kind, MarkerKind::Stop);
        // Deleting the current one shows its neighbour; the last one stays.
        run(&mut s, "arrangement.remove", json!({}));
        assert_eq!((names(&s), s.project.arrangement, s.project.markers.len()), (vec!["B", "A"], 1, 0));
        run(&mut s, "arrangement.remove", json!({"arrangement": 0}));
        assert_eq!((names(&s), s.project.arrangement), (vec!["A"], 0));
        assert!(s.execute("arrangement.remove", &json!({})).is_err() && s.execute("arrangement.select", &json!({"arrangement": 3})).is_err());
        assert!(s.execute("arrangement.rename", &json!({})).is_err() && s.execute("arrangement.move", &json!({})).is_err());
        assert!((*s.project).clone().sanitise().is_empty());
    }
}
