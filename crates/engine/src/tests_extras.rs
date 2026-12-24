//! Track heights in points, the browser's favourite items and tags, and sample revisions.

use loopcraft_dsp::AudioBuffer;
use loopcraft_project::{TRACK_H, Track};
use serde_json::json;

use crate::{Session, library};

#[test]
fn a_track_height_is_points_one_undo_step_a_gesture_and_old_names_still_load() {
    let mut s = Session::default();
    assert_eq!(s.project.tracks[2].height, TRACK_H);
    // A wheel turned notch after notch is one gesture: one undo step.
    for notch in 1..=3 {
        s.execute("playlist.trackHeight", &json!({"track": 2, "height": TRACK_H + 6.0 * notch as f32, "drag": "trackHeight#1"})).unwrap();
    }
    assert_eq!(s.project.tracks[2].height, 66.0);
    s.execute("edit.undo", &json!({})).unwrap();
    assert_eq!(s.project.tracks[2].height, TRACK_H, "the whole turn undoes at once");

    // Held to its range; without a track, every track; by name as the track menu offers.
    s.execute("playlist.trackHeight", &json!({"track": 0, "height": 1000})).unwrap();
    assert_eq!(s.project.tracks[0].height, 280.0);
    s.execute("playlist.trackHeight", &json!({"height": 2})).unwrap();
    assert!(s.project.tracks.iter().all(|track| track.height == 16.0));
    s.execute("playlist.track", &json!({"track": 1, "height": "small"})).unwrap();
    assert_eq!(s.project.tracks[1].height, 24.0);
    let before = s.project.clone();
    for bad in [json!({"track": 0}), json!({"track": 0, "height": "huge"}), json!({"track": 999, "height": 40}), json!({"track": 0, "height": [1]})] {
        assert!(s.execute("playlist.trackHeight", &bad).is_err(), "{bad}");
    }
    assert_eq!(s.project, before, "a refused command changes nothing");

    // A project from before heights in points, and a damaged one.
    let old: Track = serde_json::from_str(r#"{"name": "Old", "height": "large"}"#).unwrap();
    assert_eq!(old.height, 80.0);
    let saved: Track = serde_json::from_str(&serde_json::to_string(&Track { height: 52.0, ..Track::default() }).unwrap()).unwrap();
    assert_eq!(saved.height, 52.0);
    let mut damaged = s.project.as_ref().clone();
    damaged.tracks[0].height = f32::NAN;
    damaged.tracks[1].height = 9000.0;
    assert!(!damaged.sanitise().is_empty());
    assert_eq!((damaged.tracks[0].height, damaged.tracks[1].height), (TRACK_H, 280.0));
}

#[test]
fn favourite_items_and_tags_are_kept_in_the_library_and_read_again_on_a_new_start() {
    let mut s = Session::default();
    assert_eq!(s.execute("browser.favorite", &json!({"item": "browser.plugin.reverb"})).unwrap(), json!(["browser.plugin.reverb"]));
    assert_eq!(s.execute("browser.tag", &json!({"key": "browser.plugin.reverb", "tag": " Space "})).unwrap(), json!(["Space"]));
    s.execute("browser.tag", &json!({"key": "C:/Samples/kick.wav", "tag": "Drums"})).unwrap();
    library::reload();
    assert_eq!(library::favorite_items(), ["browser.plugin.reverb"]);
    assert_eq!(library::tags().get("C:/Samples/kick.wav").cloned(), Some(vec!["Drums".to_string()]));
    assert!(s.execute("browser.favorites", &json!({})).unwrap().as_array().unwrap().contains(&json!("browser.plugin.reverb")));
    // Again takes it off; a key left with no tags goes.
    s.execute("browser.favorite", &json!({"item": "browser.plugin.reverb"})).unwrap();
    s.execute("browser.tag", &json!({"key": "C:/Samples/kick.wav", "tag": "Drums"})).unwrap();
    assert!(library::favorite_items().is_empty() && !library::tags().contains_key("C:/Samples/kick.wav"));
    for bad in [json!({"key": "x"}), json!({"tag": "x"}), json!({"key": "x", "tag": "  "})] {
        assert!(s.execute("browser.tag", &bad).is_err(), "{bad}");
    }
    assert!(!s.can_undo(), "starring and tagging are not edits");
}

/// Guards the peaks of a sample replaced under the same name and length: the sample's revision
/// moves, so the waveform drawn from it is made again.
#[test]
fn a_sample_replaced_under_its_name_has_a_new_revision() {
    let mut s = Session::default();
    let tone = |level: f32| AudioBuffer { sample_rate: 8000, channels: vec![vec![level; 800]] };
    assert_eq!(s.sample_revision("kick"), 0);
    s.add_sample("kick", tone(0.5));
    let first = s.sample_revision("kick");
    s.add_sample("hat", tone(0.5));
    assert_eq!(s.sample_revision("kick"), first, "another sample leaves it alone");
    s.add_sample("kick", tone(0.25));
    assert!(s.sample_revision("kick") != first && first != 0);
}
