//! `pattern.transpose` on several patterns at once: the picker's multi-pattern transpose.

use loopcraft_engine::Session;
use loopcraft_project::{ClipSource, Project};
use serde_json::{Value, json};

fn run(s: &mut Session, id: &str, p: Value) -> Value {
    s.execute(id, &p).unwrap_or_else(|e| panic!("{id} {p}: {e}"))
}

/// Every key of every note of pattern `i`.
fn keys(project: &Project, i: usize) -> Vec<u8> {
    project.patterns[i].notes.values().flatten().map(|n| n.key).collect()
}

fn add_pattern(s: &mut Session, name: &str, notes: &[u8]) -> usize {
    let i = run(s, "pattern.add", json!({"name": name}))["pattern"].as_u64().unwrap() as usize;
    for (n, key) in notes.iter().enumerate() {
        run(s, "note.add", json!({"pattern": i, "channel": 0, "start": n * 96, "key": key}));
    }
    i
}

#[test]
fn transposes_the_picked_patterns_once_each_in_one_undo_step() {
    let dir = super::root().join("out");
    let mut s = Session::default();
    let bass = add_pattern(&mut s, "Bass", &[36, 43]);
    let drums = add_pattern(&mut s, "Drums", &[60, 62]);
    let lead = add_pattern(&mut s, "Lead", &[72, 127]);
    for start in [0, 1536] {
        run(&mut s, "playlist.addClip", json!({"track": 0, "start": start, "pattern": bass}));
    }
    run(&mut s, "playlist.addClip", json!({"track": 1, "start": 0, "pattern": lead}));
    let before = s.project.clone();

    // Bass named twice is still transposed once; the order given does not matter.
    run(&mut s, "pattern.transpose", json!({"patterns": [lead, bass, bass], "semitones": 2}));
    assert_eq!(keys(&s.project, bass), [38, 45]);
    assert_eq!(keys(&s.project, lead), [74, 127], "clamped at the top key");
    assert_eq!(keys(&s.project, drums), keys(&before, drums));
    assert_eq!(s.project.clips, before.clips, "both Bass clips play the one pattern, where they were");
    assert!(s.project.clips.iter().filter(|c| c.source == ClipSource::Pattern { index: bass }).count() == 2);

    // One undo brings both back.
    run(&mut s, "edit.undo", json!({}));
    assert_eq!(*s.project, *before);
    run(&mut s, "edit.redo", json!({}));

    // Downwards, and the single-pattern form is as it was.
    s.pattern = drums;
    run(&mut s, "pattern.transpose", json!({"semitones": -1}));
    assert_eq!(keys(&s.project, drums), [59, 61]);
    run(&mut s, "edit.undo", json!({}));

    // A bad list changes nothing.
    let now = s.project.clone();
    for bad in [json!([bass, 99]), json!([-1]), json!("bass"), json!([]), json!([1.5])] {
        assert!(s.execute("pattern.transpose", &json!({"patterns": bad, "semitones": 2})).is_err(), "{bad}");
        assert_eq!(*s.project, *now, "{bad}");
    }

    // Saved and opened again, the change is there.
    let path = run(&mut s, "file.save", json!({"path": dir.join("transposed").to_str().unwrap()}))["path"].as_str().unwrap().to_string();
    let mut opened = Session::default();
    run(&mut opened, "file.open", json!({"path": path}));
    assert_eq!((keys(&opened.project, bass), keys(&opened.project, lead), keys(&opened.project, drums)), (vec![38, 45], vec![74, 127], vec![60, 62]));
}
