use super::*;
use loopcraft_project::{ClipSource, Note, STEP};

thread_local! {
    /// How many of this thread's next looks at a file's bytes ([`file_print`]) fail, as for a file another program holds locked.
    pub(crate) static PRINTS_FAIL: std::cell::Cell<u32> = const { std::cell::Cell::new(0) };
}

fn run(s: &mut Session, id: &str, p: Value) -> Value {
    s.execute(id, &p).unwrap_or_else(|e| panic!("{id} {p}: {e}"))
}

#[test]
fn command_ids_are_unique_and_documented() {
    let mut ids: Vec<_> = COMMANDS.iter().map(|c| c.id).collect();
    ids.sort_unstable();
    let n = ids.len();
    ids.dedup();
    assert_eq!(ids.len(), n);
    assert!(COMMANDS.iter().all(|c| !c.label.is_empty() && c.id.contains('.')));
}

#[test]
fn steps_toggle_and_undo_redo() {
    let mut s = Session::default();
    assert_eq!(run(&mut s, "channel.step", json!({"step": 4}))["on"], true);
    assert!(s.project.patterns[0].step_on(1, 4) && s.dirty && s.can_undo());
    assert_eq!(run(&mut s, "channel.step", json!({"step": 4}))["on"], false);
    run(&mut s, "edit.undo", json!({}));
    assert!(s.project.patterns[0].step_on(1, 4));
    run(&mut s, "edit.undo", json!({}));
    assert!(!s.project.patterns[0].step_on(1, 4) && !s.can_undo());
    assert_eq!(run(&mut s, "edit.undo", json!({}))["changed"], false);
    run(&mut s, "edit.redo", json!({}));
    assert!(s.project.patterns[0].step_on(1, 4));
}

#[test]
fn boolean_params_take_numbers_and_strings_as_scripts_send_them() {
    let mut s = Session::default();
    let step = |s: &mut Session, on: Value| run(s, "channel.step", json!({"channel": 0, "step": 0, "on": on}))["on"].clone();
    // An `on` the step already has sets it again, never toggles it the other way.
    for (on, want) in [
        (json!(1), true),
        (json!(1), true),
        (json!(1.0), true),
        (json!("true"), true),
        (json!(0), false),
        (json!(0), false),
        (json!(0.0), false),
        (json!("false"), false),
    ] {
        assert_eq!(step(&mut s, on.clone()), want, "on: {on}");
        assert_eq!(s.project.patterns[0].step_on(s.project.channels[0].id, 0), want, "on: {on}");
    }
}

#[test]
fn invalid_boolean_params_leave_the_step_on() {
    let mut s = Session::default();
    run(&mut s, "channel.step", json!({"channel": 0, "step": 0, "on": true}));
    for on in [json!(2), json!(-1), json!(0.5), json!("yes"), json!([]), json!({}), json!(null)] {
        let result = s.execute("channel.step", &json!({"channel": 0, "step": 0, "on": on}));
        assert!(matches!(result, Err(Error::BadParam(_))), "on: {on}, result: {result:?}");
        assert!(s.project.patterns[0].step_on(s.project.channels[0].id, 0), "on: {on}");
    }
}

#[test]
fn invalid_play_flag_leaves_record_disarmed() {
    let mut s = Session::default();
    let result = s.execute("transport.record", &json!({"on": true, "play": "yes"}));
    assert!(matches!(result, Err(Error::BadParam(_))));
    assert!(!s.live.armed);
}

#[test]
fn failed_commands_change_nothing_and_never_panic() {
    let mut s = Session::default();
    let before = s.project.clone();
    for (id, p) in [
        ("nope.nope", json!({})),
        ("channel.set", json!({"channel": 99, "volume": 0.1})),
        ("channel.set", json!({"channel": -1})),
        ("channel.set", json!({"color": "red"})),
        ("channel.set", json!({"insert": 999})),
        ("channel.param", json!({"param": "bogus", "value": 1})),
        ("channel.param", json!({"param": 0})),
        ("channel.add", json!({"kind": "reverb"})),
        ("mixer.addEffect", json!({"kind": "sampler"})),
        ("mixer.effect", json!({"slot": 0})),
        ("note.add", json!({"key": 60})),
        ("note.remove", json!({"index": 0})),
        ("playlist.addClip", json!({"start": 0, "pattern": 7})),
        ("playlist.addClip", json!({"start": 0, "audio": 0})),
        ("playlist.setClip", json!({"clip": 0})),
        ("pattern.select", json!({"pattern": 5})),
        ("file.open", json!({"path": "/definitely/not/here.loopproj"})),
        ("file.save", json!({})),
        ("file.export", json!({"path": "x.wav", "bits": 12})),
        ("transport.tempo", json!({})),
        ("channel.step", json!("not an object")),
    ] {
        assert!(s.execute(id, &p).is_err(), "{id} {p} should fail");
    }
    assert!(Arc::ptr_eq(&before, &s.project) && !s.can_undo() && !s.dirty);
}

#[test]
fn values_are_clamped() {
    let mut s = Session::default();
    run(&mut s, "transport.tempo", json!({"bpm": 9999}));
    run(&mut s, "channel.set", json!({"volume": 7, "pan": -9, "name": "x".repeat(500)}));
    run(&mut s, "note.add", json!({"start": 1e30, "key": 900, "vel": 3, "len": 0}));
    let ch = &s.project.channels[0];
    assert_eq!((s.project.tempo, ch.volume, ch.pan, ch.name.len()), (522.0, 1.0, -1.0, 64));
    let n = &s.project.patterns[0].notes[&1][0];
    assert_eq!((n.key, n.vel, n.len), (127, 1.0, 1));
    assert_eq!(run(&mut s, "transport.masterPitch", json!({"cents": -5000}))["cents"], -1200.0);
}

#[test]
fn drags_merge_into_one_undo_step() {
    let mut s = Session::default();
    for v in [0.1, 0.2, 0.3] {
        run(&mut s, "channel.set", json!({"volume": v, "drag": "vol0"}));
    }
    run(&mut s, "edit.undo", json!({}));
    assert_eq!(s.project.channels[0].volume, 0.78);
    assert!(!s.can_undo());
    // The master pitch knob's drag too, and its reset is a step of its own.
    for cents in [10, 20, 35] {
        run(&mut s, "transport.masterPitch", json!({"cents": cents, "drag": "pitch"}));
    }
    run(&mut s, "transport.masterPitch", json!({"cents": 0}));
    run(&mut s, "edit.undo", json!({}));
    assert_eq!(s.project.master_pitch, 35.0);
    run(&mut s, "edit.undo", json!({}));
    assert_eq!((s.project.master_pitch, s.can_undo()), (0.0, false));
}

#[test]
fn a_command_that_changes_nothing_is_no_undo_step() {
    let mut s = Session::default();
    run(&mut s, "channel.step", json!({"step": 4}));
    s.dirty = false;
    let (revision, level) = (s.revision, s.project.mixer[1].volume);
    // A fader let go where it was, a note set to what it is, tools with nothing to do.
    for (id, p) in [
        ("mixer.set", json!({"insert": 1, "volume": level})),
        ("note.set", json!({"index": 0, "start": 4 * STEP, "key": 60})),
        ("note.edit", json!({"dstart": 0})),
        ("pattern.transpose", json!({"semitones": 0})),
        ("playlist.resetEmptyTracks", json!({})),
    ] {
        run(&mut s, id, p.clone());
        assert!(s.history().0 == ["Toggle step"] && !s.dirty && s.revision == revision, "{id} {p}");
    }
    // A drag that ends where it began leaves no step either; one that ends elsewhere leaves one.
    for volume in [0.1, 0.4, 0.78] {
        run(&mut s, "channel.set", json!({"volume": volume, "drag": "fader"}));
    }
    assert_eq!(s.history().0, ["Toggle step"]);
    for volume in [0.1, 0.78, 0.3] {
        run(&mut s, "channel.set", json!({"volume": volume, "drag": "fader"}));
    }
    assert_eq!(s.history().0, ["Toggle step", "Channel settings"]);
    run(&mut s, "edit.undo", json!({}));
    assert_eq!(s.project.channels[0].volume, 0.78);
    // The same commands with something to do are steps as ever.
    run(&mut s, "mixer.set", json!({"insert": 1, "volume": 0.5}));
    assert!(s.dirty && s.history().0 == ["Toggle step", "Mixer track settings"]);
}

#[test]
fn mixer_tracks_selected_together_move_as_one_until_they_are_renumbered() {
    let mut s = Session::default();
    for insert in 1..=3 {
        run(&mut s, "mixer.set", json!({"insert": insert, "volume": 0.5}));
    }
    let levels = |s: &Session| s.project.mixer[1..=3].iter().map(|ins| ins.volume).collect::<Vec<_>>();
    run(&mut s, "mixer.select", json!({"insert": 3, "inserts": [1, 3]}));
    assert_eq!(s.inserts(), [1, 3]);
    let steps = s.history().0.len();
    for volume in [0.4, 0.3] {
        run(&mut s, "mixer.set", json!({"insert": 3, "inserts": [1, 3], "volume": volume, "drag": "fader"}));
        // Playback takes each move whole: never one track moved and the other not yet.
        let heard = s.with_renderer(|r| r.project());
        assert_eq!(heard.mixer[1..=3].iter().map(|ins| ins.volume).collect::<Vec<_>>(), [volume, 0.5, volume]);
    }
    assert_eq!(s.history().0.len(), steps + 1, "the drag is one undo step");
    run(&mut s, "edit.undo", json!({}));
    assert_eq!(levels(&s), [0.5, 0.5, 0.5]);
    assert!(s.execute("mixer.set", &json!({"inserts": [1, 99], "volume": 0.1})).is_err());
    assert_eq!(levels(&s), [0.5, 0.5, 0.5], "a track that is not there sets none");

    // Selecting one track alone ends it, whatever selects it.
    run(&mut s, "mixer.select", json!({"insert": 1}));
    assert_eq!(s.inserts(), [1]);
    // The group is positions: a move ends it, and so does any undo or redo (it may hold a move).
    run(&mut s, "mixer.moveInsert", json!({"insert": 3, "to": 1}));
    run(&mut s, "mixer.select", json!({"insert": 1, "inserts": [1, 3]}));
    run(&mut s, "edit.undo", json!({}));
    assert_eq!(s.inserts(), [s.insert]);
    // A script's move is undone and redone as one step with the rest of the script: either way ends it.
    run(&mut s, "script.run", json!({"text": "mixer.moveInsert {\"insert\": 3, \"to\": 1}"}));
    for step in ["edit.undo", "edit.redo"] {
        run(&mut s, "mixer.select", json!({"insert": 1, "inserts": [1, 3]}));
        run(&mut s, step, json!({}));
        assert_eq!(s.inserts(), [s.insert], "{step}");
    }
    run(&mut s, "mixer.select", json!({"insert": 1, "inserts": [1, 3]}));
    run(&mut s, "mixer.addInsert", json!({}));
    assert_eq!(s.inserts(), [s.insert]);
    // Another edit leaves it be.
    run(&mut s, "mixer.select", json!({"insert": 1, "inserts": [1, 3]}));
    run(&mut s, "mixer.set", json!({"insert": 2, "name": "Bus"}));
    assert_eq!(s.inserts(), [1, 3]);
}

#[test]
fn mixer_tracks_moved_together_are_heard_together() {
    // The same tone on tracks 1, 2 and 3, held through the pattern.
    let mut s = Session::default();
    for insert in 1..=3 {
        let added = run(&mut s, "channel.add", json!({"kind": "fm"}));
        let channel = added["channel"].clone();
        run(&mut s, "channel.set", json!({"channel": channel, "insert": insert}));
        run(&mut s, "channel.select", json!({"channel": channel}));
        run(&mut s, "note.add", json!({"start": 0, "key": 60, "len": 16 * STEP}));
        run(&mut s, "mixer.set", json!({"insert": insert, "volume": 0.5}));
    }
    run(&mut s, "transport.play", json!({}));
    let mut block = vec![0.0f32; 2 * 960];
    // Each track's peak over a block, against the middle track's.
    let mut heard = |s: &Session| {
        s.with_renderer(|r| r.render(&mut block));
        let peaks = s.with_renderer(|r| r.peaks.clone());
        let middle = peaks[2][0];
        assert!(middle > 0.01, "{peaks:?}");
        [peaks[1][0] / middle, peaks[3][0] / middle]
    };
    let near = |[a, b]: [f32; 2], to: f32| (a - to).abs() < 0.02 && (b - to).abs() < 0.02;
    assert!(near(heard(&s), 1.0));
    let steps = s.history().0.len();
    for volume in [0.25, 0.125] {
        run(&mut s, "mixer.set", json!({"insert": 3, "inserts": [1, 3], "volume": volume, "drag": "fader"}));
        // The next block is the first at the new level: both moved tracks, the middle one as it was.
        let ratios = heard(&s);
        assert!(near(ratios, volume / 0.5), "{volume}: {ratios:?}");
        assert_eq!(s.project.mixer[2].volume, 0.5);
    }
    assert_eq!(s.history().0.len(), steps + 1);
    run(&mut s, "edit.undo", json!({}));
    assert!(near(heard(&s), 1.0));
}

#[test]
fn a_moved_mixer_track_takes_its_meter_peak_with_it_not_the_place_it_left() {
    // A tone on track 1; track 2 is silent.
    let mut s = Session::default();
    let added = run(&mut s, "channel.add", json!({"kind": "fm"}));
    run(&mut s, "channel.set", json!({"channel": added["channel"].clone(), "insert": 1}));
    run(&mut s, "channel.select", json!({"channel": added["channel"].clone()}));
    run(&mut s, "note.add", json!({"start": 0, "key": 60, "len": 16 * STEP}));
    run(&mut s, "transport.play", json!({}));
    let mut block = vec![0.0f32; 2 * 960];
    s.with_renderer(|r| r.render(&mut block));
    // Moved to track 2 before the interface read the meters, then heard there.
    run(&mut s, "mixer.moveInsert", json!({"insert": 1, "to": 2}));
    s.with_renderer(|r| r.render(&mut block));
    let mut heard = Snapshot::default();
    s.with_renderer(|r| r.snapshot(&mut heard));
    assert!(heard.peaks[1][0] == 0.0 && heard.peaks[2][0] > 0.01, "{:?}", heard.peaks);
}

#[test]
fn a_failed_script_that_moved_a_mixer_track_leaves_no_meter_peak_where_it_had_been() {
    // A tone on track 1; track 2 is silent.
    let mut s = Session::default();
    let added = run(&mut s, "channel.add", json!({"kind": "fm"}));
    run(&mut s, "channel.set", json!({"channel": added["channel"].clone(), "insert": 1}));
    run(&mut s, "channel.select", json!({"channel": added["channel"].clone()}));
    run(&mut s, "note.add", json!({"start": 0, "key": 60, "len": 64 * STEP}));
    run(&mut s, "transport.play", json!({}));
    // The audio callback keeps playing while the script moves the track to 2 and then fails. It
    // notes when it has heard the tone on track 2, which only the script's order routes there.
    use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
    let (renderer, done, moved) = (s.renderer.clone(), Arc::new(AtomicBool::new(false)), Arc::new(AtomicBool::new(false)));
    let playing = {
        let (done, moved) = (done.clone(), moved.clone());
        std::thread::spawn(move || {
            let mut block = vec![0.0f32; 2 * 64];
            while !done.load(Relaxed) {
                if let Ok(mut r) = renderer.lock() {
                    r.render(&mut block);
                    if r.peaks.get(2).is_some_and(|p| p[0] > 0.0) {
                        moved.store(true, Relaxed);
                    }
                }
                std::thread::yield_now();
            }
        })
    };
    let text = "mixer.moveInsert {\"insert\": 1, \"to\": 2}\nrepeat 400 {\nmixer.set {\"insert\": 5, \"volume\": 0.5}\n}\nmixer.moveInsert {\"insert\": 999, \"to\": 1}";
    // Run again until a block has been heard under the script's order, so the peak to forget exists.
    for _ in 0..1000 {
        assert!(s.execute("script.run", &json!({"text": text})).is_err());
        if moved.load(Relaxed) {
            break;
        }
    }
    done.store(true, Relaxed);
    playing.join().ok();
    assert!(moved.load(Relaxed), "no block was heard while the track was on 2");
    // Heard again under the order put back, then read once.
    let mut block = vec![0.0f32; 2 * 960];
    s.with_renderer(|r| r.render(&mut block));
    let mut heard = Snapshot::default();
    s.with_renderer(|r| r.snapshot(&mut heard));
    assert!(heard.peaks[2][0] == 0.0 && heard.peaks[1][0] > 0.01, "{:?}", heard.peaks);
}

#[test]
fn undo_and_redo_keep_the_rack_selection_on_its_channels() {
    let mut s = Session::default();
    let added = run(&mut s, "channel.add", json!({"kind": "pluck"}));
    let (index, id) = (added["channel"].as_u64().unwrap() as usize, added["id"].as_u64().unwrap() as u32);
    run(&mut s, "channel.selectMany", json!({"channels": [1, index]}));
    assert_eq!(s.view.rack.selected, [2, id]);
    // The new channel goes: its id is no longer selected, so the next channel to be given it is not.
    run(&mut s, "edit.undo", json!({}));
    assert_eq!(s.view.rack.selected, [2]);
    run(&mut s, "channel.add", json!({"kind": "pluck"}));
    assert_eq!((s.project.channels[index].id, &s.view.rack.selected), (id, &vec![2]));
    // The focus follows its channel through a step that moves it.
    run(&mut s, "channel.select", json!({"channel": 3}));
    run(&mut s, "channel.move", json!({"channel": 0, "to": 3}));
    run(&mut s, "channel.select", json!({"channel": 2}));
    let focused = s.project.channels[2].id;
    run(&mut s, "edit.undo", json!({}));
    assert_eq!((s.channel, s.project.channels[3].id), (3, focused));
}

#[test]
fn removing_channels_and_patterns_keeps_references_valid() {
    let mut s = Session::default();
    run(&mut s, "channel.step", json!({"channel": 1, "step": 0}));
    run(&mut s, "pattern.add", json!({}));
    run(&mut s, "playlist.addClip", json!({"start": 0, "pattern": 0}));
    run(&mut s, "playlist.addClip", json!({"start": 384, "pattern": 1, "track": 1}));
    assert_eq!(run(&mut s, "channel.clone", json!({"channel": 1}))["channel"], 2);
    let clone_id = s.project.channels[2].id;
    assert!(s.project.patterns[0].step_on(clone_id, 0));
    run(&mut s, "channel.remove", json!({"channel": 1}));
    assert!(!s.project.patterns[0].notes.contains_key(&2));
    run(&mut s, "pattern.remove", json!({"pattern": 0}));
    assert_eq!(s.project.clips.len(), 1);
    assert_eq!(s.project.clips[0].source, ClipSource::Pattern { index: 0 });
    run(&mut s, "pattern.remove", json!({}));
    assert_eq!(s.project.patterns.len(), 1);
    assert!(s.project.clips.is_empty() && s.pattern == 0);
}

#[test]
fn mixer_effects_and_plugin_params() {
    let mut s = Session::default();
    assert_eq!(run(&mut s, "mixer.addEffect", json!({"insert": 1, "kind": "delay"}))["slot"], 0);
    run(&mut s, "mixer.effect", json!({"insert": 1, "slot": 0, "param": "feedback", "value": 0.9, "mix": 0.5, "enabled": false}));
    let slot = &s.project.mixer[1].effects[0];
    assert_eq!((slot.plugin.get(1), slot.mix, slot.enabled), (0.9, 0.5, false));
    run(&mut s, "channel.param", json!({"param": "kind", "value": 4.4}));
    assert_eq!(s.project.channels[0].plugin.get(0), 4.0);
    run(&mut s, "mixer.removeEffect", json!({"insert": 1, "slot": 0}));
    assert!(s.project.mixer[1].effects.is_empty());
    for _ in 0..commands::MAX_EFFECTS {
        run(&mut s, "mixer.addEffect", json!({"kind": "reverb"}));
    }
    assert!(s.execute("mixer.addEffect", &json!({"kind": "reverb"})).is_err());
}

#[test]
fn a_tracks_effect_chain_is_bypassed_whole_and_comes_back_as_it_was() {
    let dir = std::env::temp_dir().join(format!("loopcraft-engine-bypass-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let mut s = Session::default();
    let insert = 1;
    run(&mut s, "channel.set", json!({"channel": 0, "insert": insert}));
    run(&mut s, "channel.step", json!({"channel": 0, "step": 0}));
    run(&mut s, "mixer.set", json!({"insert": insert, "volume": 0.8, "pan": -0.3}));
    s.edit().mixer[insert].sends.push(loopcraft_project::Send { to: 5, level: 0.5, sidechain: false });
    let render = |s: &Session| loopcraft_audio::render_offline(s.project.clone(), s.bank(), 22050, PlayMode::Pattern(0), 1.0).channels;
    let dry = render(&s);
    assert!(dry[0].iter().any(|x| x.abs() > 0.01), "the channel sounds");

    run(&mut s, "mixer.addEffect", json!({"insert": insert, "kind": "delay"}));
    run(&mut s, "mixer.addEffect", json!({"insert": insert, "kind": "distortion"}));
    run(&mut s, "mixer.effect", json!({"insert": insert, "slot": 1, "enabled": false, "mix": 0.6}));
    let wet = render(&s);
    assert_ne!(wet, dry, "the delay is heard");
    run(&mut s, "mixer.set", json!({"insert": insert, "muted": true}));
    let processed = s.project.mixer[insert].clone();
    assert!(processed.muted);

    run(&mut s, "mixer.set", json!({"insert": insert, "bypass": true}));
    let bypassed = s.project.mixer[insert].clone();
    assert!(bypassed.bypass);
    assert_eq!(loopcraft_project::Insert { bypass: false, ..bypassed.clone() }, processed, "nothing else on the strip changes");

    let saved = run(&mut s, "file.save", json!({"path": dir.join("bypass").to_str().unwrap()}));
    run(&mut s, "file.new", json!({}));
    run(&mut s, "file.open", json!({"path": saved["path"]}));
    assert_eq!(s.project.mixer[insert], bypassed, "the bypass and the strip survive a save and reopen");

    run(&mut s, "mixer.set", json!({"insert": insert, "bypass": false}));
    assert_eq!(s.project.mixer[insert], processed);
    run(&mut s, "mixer.set", json!({"insert": insert, "muted": false}));
    assert!(!s.project.mixer[insert].effects[1].enabled, "the distortion stays off");
    assert_eq!(render(&s), wet, "the delay is back");
    run(&mut s, "mixer.set", json!({"insert": insert, "bypass": true}));
    assert_eq!(render(&s), dry, "a bypassed chain renders dry");
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn save_open_export_round_trip() {
    let dir = std::env::temp_dir().join(format!("loopcraft-engine-test-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let mut s = Session::default();
    run(&mut s, "file.openDemo", json!({}));
    let demo = s.project.clone();
    let saved = run(&mut s, "file.save", json!({"path": dir.join("demo").to_str().unwrap()}));
    let path = saved["path"].as_str().unwrap().to_string();
    assert!(path.ends_with(".loopproj") && !s.dirty);
    run(&mut s, "file.new", json!({}));
    assert_ne!(*s.project, *demo);
    run(&mut s, "file.open", json!({"path": path}));
    assert_eq!(*s.project, *demo);

    std::fs::write(dir.join("bad.loopproj"), b"{ not json").unwrap();
    assert!(s.execute("file.open", &json!({"path": dir.join("bad.loopproj").to_str().unwrap()})).is_err());
    assert_eq!(*s.project, *demo, "a failed open keeps the open project");

    let wav = dir.join("pattern.wav");
    let out = run(&mut s, "file.export", json!({"path": wav.to_str().unwrap(), "mode": "pattern", "bits": 16, "sample_rate": 22050, "tail": 0.5}));
    assert!(out["peak"].as_f64().unwrap() > 0.05);
    let audio = loopcraft_audiofile::decode(std::fs::read(&wav).unwrap(), Some("wav")).unwrap();
    assert_eq!(audio.frames() as u64, out["frames"].as_u64().unwrap());

    // The exported file is a sample the sampler can load back and place as an audio clip.
    let added = run(&mut s, "file.importSample", json!({"path": wav.to_str().unwrap()}));
    assert_eq!(added["warnings"].as_array().unwrap().len(), 0);
    let ch = added["channel"].as_u64().unwrap();
    assert_eq!(s.project.channels[ch as usize].name, "pattern");
    let clip = run(&mut s, "playlist.addClip", json!({"start": 0, "audio": ch, "track": 9}))["clip"].as_u64().unwrap() as usize;
    assert!(s.project.clips[clip].len >= 4 * 4 * STEP, "audio clip spans its sample: {}", s.project.clips[clip].len);
    assert!(run(&mut s, "channel.sample", json!({"path": "/missing.wav"}))["warnings"].as_array().unwrap().len() == 1);
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn a_portamento_note_keeps_its_flag_through_save_and_open() {
    let dir = std::env::temp_dir().join(format!("loopcraft-engine-porta-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let mut s = Session::default();
    run(&mut s, "note.add", json!({"start": 0, "key": 57, "len": 48}));
    run(&mut s, "note.add", json!({"start": 48, "key": 69, "len": 48, "porta": true}));
    let path = run(&mut s, "file.save", json!({"path": dir.join("porta").to_str().unwrap()}))["path"].as_str().unwrap().to_string();
    // Only the flagged note writes the flag: the file of a project without one is what it was.
    let text = std::fs::read_to_string(&path).unwrap();
    assert_eq!(text.matches("\"porta\": true").count(), 1, "{text}");
    let file: serde_json::Value = serde_json::from_str(&text).unwrap();
    let written = file["patterns"][0]["notes"].as_object().into_iter().flat_map(|m| m.values()).flat_map(|n| n.as_array().into_iter().flatten());
    assert_eq!(written.map(|n| n.get("porta").is_some()).collect::<Vec<_>>(), [false, true], "{text}");
    let saved = s.project.clone();
    run(&mut s, "file.new", json!({}));
    run(&mut s, "file.open", json!({"path": path}));
    assert_eq!(*s.project, *saved);
    let notes = &s.project.patterns[0].notes[&s.project.channels[0].id];
    assert_eq!(notes.iter().map(|n| n.porta).collect::<Vec<_>>(), [false, true]);
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn demo_song_renders_music() {
    let mut s = Session::default();
    run(&mut s, "file.openDemo", json!({}));
    assert_eq!(s.project.song_len(), 16 * 384);
    let audio = loopcraft_audio::render_offline(s.project.clone(), s.bank(), 22050, PlayMode::Song, 1.0);
    let secs = audio.frames() as f32 / 22050.0;
    assert!((30.0..33.0).contains(&secs), "{secs}");
    assert!(audio.peak() > 0.3 && audio.peak() <= 1.0);
}

#[test]
fn transport_and_inspect() {
    let mut s = Session::default();
    assert_eq!(run(&mut s, "transport.toggle", json!({}))["playing"], true);
    let mut block = [0.0f32; 4096];
    s.with_renderer(|r| r.render(&mut block));
    let state = s.inspect();
    assert_eq!(state["transport"]["playing"], true);
    assert!(state["transport"]["tick"].as_f64().unwrap() > 0.0);
    assert_eq!(state["project"]["channels"].as_array().unwrap().len(), 4);
    assert_eq!(run(&mut s, "transport.mode", json!({}))["mode"], "song");
    assert_eq!(run(&mut s, "transport.toggle", json!({}))["playing"], false);
    assert_eq!(run(&mut s, "view.pianoRoll", json!({}))["open"], true);
    assert_eq!(run(&mut s, "view.mixer", json!({"open": false}))["open"], false);
    run(&mut s, "channel.noteOn", json!({"key": 64}));
    run(&mut s, "channel.noteOff", json!({"key": 64}));
}

#[test]
fn asking_for_the_current_mode_keeps_the_position() {
    let mut s = Session::default();
    run(&mut s, "file.openDemo", json!({}));
    let at = |s: &Session| (s.inspect()["transport"]["tick"].as_f64(), s.live.start);
    for mode in ["song", "pattern"] {
        run(&mut s, "transport.mode", json!({"mode": mode}));
        run(&mut s, "transport.seek", json!({"tick": 96}));
        assert_eq!(run(&mut s, "transport.mode", json!({"mode": mode}))["mode"], mode);
        assert_eq!(at(&s), (Some(96.0), 96.0), "{mode}");
    }
    // A real change, asked for or toggled, still starts over.
    run(&mut s, "transport.mode", json!({}));
    assert_eq!(at(&s), (Some(0.0), 0.0));
}

#[test]
fn pattern_reordering_keeps_clips_on_their_patterns() {
    let mut s = Session::default();
    run(&mut s, "file.openDemo", json!({}));
    let named = |s: &Session| {
        s.project
            .clips
            .iter()
            .map(|c| if let ClipSource::Pattern { index } = c.source { s.project.patterns[index].name.clone() } else { String::new() })
            .collect::<Vec<_>>()
    };
    let before = named(&s);
    assert_eq!(run(&mut s, "pattern.moveDown", json!({"pattern": 0}))["pattern"], 1);
    assert_eq!(s.project.patterns[1].name, "Drums");
    run(&mut s, "pattern.insert", json!({"pattern": 0}));
    assert_eq!(run(&mut s, "pattern.moveUp", json!({"pattern": 3}))["pattern"], 2);
    assert_eq!(named(&s), before);
    assert!(s.execute("pattern.moveUp", &json!({"pattern": 0})).is_err());
    assert!(s.execute("pattern.moveDown", &json!({"pattern": 99})).is_err());
    assert_eq!(run(&mut s, "pattern.firstEmpty", json!({}))["pattern"], 0);

    let lead = s.project.patterns.iter().position(|p| p.name == "Lead").unwrap();
    let key = s.project.patterns[lead].notes.values().next().unwrap()[0].key;
    run(&mut s, "pattern.transpose", json!({"pattern": lead, "semitones": 12}));
    run(&mut s, "pattern.transpose", json!({"pattern": lead, "semitones": 500}));
    assert_eq!(s.project.patterns[lead].notes.values().next().unwrap()[0].key, 127);
    run(&mut s, "edit.undo", json!({}));
    assert_eq!(s.project.patterns[lead].notes.values().next().unwrap()[0].key, key + 12);

    let color = s.project.patterns[lead].color;
    run(&mut s, "pattern.randomColor", json!({"pattern": lead}));
    assert_ne!(s.project.patterns[lead].color, color);
    let drums = s.project.patterns.iter().position(|p| p.name == "Drums").unwrap();
    let count = s.project.patterns.len();
    assert_eq!(run(&mut s, "pattern.splitByChannel", json!({"pattern": drums}))["patterns"].as_array().unwrap().len(), 4);
    assert_eq!(s.project.patterns.len(), count + 4);
    assert_eq!(s.project.patterns[count].name, "Drums - Kick");
}

#[test]
fn midi_export_and_import_round_trip() {
    let dir = std::env::temp_dir().join(format!("loopcraft-midi-test-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let mid = dir.join("song.mid");
    let mut s = Session::default();
    run(&mut s, "file.openDemo", json!({}));
    let out = run(&mut s, "file.exportMidi", json!({"path": mid.to_str().unwrap()}));
    assert_eq!(out["tracks"], 9, "every channel with notes in the arrangement");
    let smf = loopcraft_midi::read(&std::fs::read(&mid).unwrap()).unwrap();
    assert_eq!(smf.tracks.iter().map(|t| t.name.as_str()).collect::<Vec<_>>(), ["Kick", "Clap", "Hat", "Open Hat", "Snare", "Bass", "Chords", "Lead", "Arp"]);
    let kick = &smf.tracks[0].notes;
    assert_eq!(kick[0].start, 4 * 384, "drums enter at bar 5");
    assert_eq!(kick.len() as u64, 12 * 4 + 3, "twelve bars of four, plus the extra kick in each of three fills");

    let mut fresh = Session::default();
    run(&mut fresh, "file.newFromTemplate", json!({}));
    assert!(fresh.project.channels.is_empty());
    let imported = run(&mut fresh, "file.importMidi", json!({"path": mid.to_str().unwrap()}));
    assert_eq!(imported["bpm"], 126.0);
    assert_eq!(fresh.project.channels.len(), smf.tracks.len());
    let total: usize = fresh.project.patterns[fresh.pattern].notes.values().map(Vec::len).sum();
    assert_eq!(total as u64, out["notes"].as_u64().unwrap());
    std::fs::write(&mid, b"MThd junk").unwrap();
    assert!(fresh.execute("file.importMidi", &json!({"path": mid.to_str().unwrap()})).is_err());
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn versions_revert_metronome_and_view() {
    let dir = std::env::temp_dir().join(format!("loopcraft-version-test-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let mut s = Session::default();
    assert!(s.execute("file.saveNewVersion", &json!({})).is_err() && s.execute("file.revert", &json!({})).is_err());
    run(&mut s, "file.save", json!({"path": dir.join("beat").to_str().unwrap()}));
    assert!(run(&mut s, "file.saveNewVersion", json!({}))["path"].as_str().unwrap().ends_with("beat_2.loopproj"));
    assert!(run(&mut s, "file.saveNewVersion", json!({}))["path"].as_str().unwrap().ends_with("beat_3.loopproj"));
    // From the reopened original, a new version skips the numbers taken and leaves them as they are.
    let beat_2 = std::fs::read(dir.join("beat_2.loopproj")).unwrap();
    run(&mut s, "file.open", json!({"path": dir.join("beat.loopproj").to_str().unwrap()}));
    assert!(run(&mut s, "file.saveNewVersion", json!({}))["path"].as_str().unwrap().ends_with("beat_4.loopproj"));
    assert_eq!(std::fs::read(dir.join("beat_2.loopproj")).unwrap(), beat_2);
    run(&mut s, "transport.tempo", json!({"bpm": 77}));
    run(&mut s, "file.revert", json!({}));
    assert_eq!(s.project.tempo, 130.0);
    assert_eq!(run(&mut s, "options.metronome", json!({}))["on"], true);
    assert!(s.with_renderer(|r| r.metronome) && s.inspect()["transport"]["metronome"] == true);
    run(&mut s, "playlist.track", json!({"track": 3, "name": "Unused"}));
    run(&mut s, "playlist.resetEmptyTracks", json!({}));
    assert_eq!(s.project.tracks[3].name, "");
    run(&mut s, "view.closeAll", json!({}));
    assert!(!s.view.playlist && !s.view.mixer);
    assert_eq!(run(&mut s, "transport.swing", json!({"amount": 7}))["amount"], 1.0);
    assert_eq!(run(&mut s, "options.typingKeyboard", json!({}))["on"], false);
    run(&mut s, "transport.panic", json!({}));
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn a_sample_file_replaced_on_disk_plays_as_it_is_now_after_open_revert_or_load() {
    let dir = std::env::temp_dir().join(format!("loopcraft-replaced-sample-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let tone = |amp: f32| {
        let audio = loopcraft_dsp::AudioBuffer { sample_rate: 22050, channels: vec![(0..4000).map(|i| (i as f32 * 0.06).sin() * amp).collect()] };
        loopcraft_audiofile::encode_wav(&audio, loopcraft_audiofile::WavFormat::Pcm16)
    };
    let (wav, song) = (dir.join("kick.wav"), dir.join("song.loopproj"));
    let (wav, song) = (wav.to_str().unwrap(), song.to_str().unwrap());
    let heard = |s: &Session| s.sample(wav).map_or(0.0, |audio| audio.channels[0].iter().fold(0.0f32, |m, x| m.max(x.abs())));
    std::fs::write(wav, tone(0.8)).unwrap();
    let mut s = Session::default();
    let added = run(&mut s, "channel.add", json!({"kind": "sampler", "sample": wav}));
    let pads = run(&mut s, "channel.add", json!({"kind": "drum-pads"}));
    run(&mut s, "channel.sample", json!({"channel": pads["channel"], "path": wav}));
    run(&mut s, "file.saveAs", json!({"path": song}));
    assert!(heard(&s) > 0.7);
    // Each way of reading the song or the sample again plays the file that is there now.
    for (amp, id, params) in [
        (0.1, "file.open", json!({"path": song})),
        (0.4, "file.revert", json!({})),
        (0.3, "channel.sample", json!({"channel": added["channel"], "path": wav})),
        (0.2, "channel.sample", json!({"channel": pads["channel"], "path": wav, "pad": 0})),
    ] {
        std::fs::write(wav, tone(amp)).unwrap();
        let revision = s.sample_revision(wav);
        run(&mut s, id, params);
        assert!((heard(&s) - amp).abs() < 0.01, "{id} plays {} where the file now holds {amp}", heard(&s));
        assert!(s.sample_revision(wav) > revision, "{id} redraws the new audio");
    }
    // A file that has gone since keeps playing from memory, as before.
    std::fs::remove_file(wav).unwrap();
    run(&mut s, "file.revert", json!({}));
    assert!((heard(&s) - 0.2).abs() < 0.01);
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn loading_an_unchanged_sample_elsewhere_keeps_the_editors_work_on_it_and_a_replaced_one_restarts_it() {
    let dir = std::env::temp_dir().join(format!("loopcraft-reread-editor-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let tone = |amp: f32| {
        let audio = loopcraft_dsp::AudioBuffer { sample_rate: 22050, channels: vec![(0..4000).map(|i| (i as f32 * 0.06).sin() * amp).collect()] };
        loopcraft_audiofile::encode_wav(&audio, loopcraft_audiofile::WavFormat::Pcm16)
    };
    let wav = dir.join("kick.wav");
    let wav = wav.to_str().unwrap();
    std::fs::write(wav, tone(0.8)).unwrap();
    let mut s = Session::default();
    let first = run(&mut s, "channel.add", json!({"kind": "sampler", "sample": wav}));
    let other = run(&mut s, "channel.add", json!({"kind": "sampler"}));
    let pads = run(&mut s, "channel.add", json!({"kind": "drum-pads"}));
    run(&mut s, "audio.edit", json!({"channel": first["channel"]}));
    run(&mut s, "audio.op", json!({"op": "gain", "db": -6}));
    let (editing, revision) = (s.view.audio_editor.channel, s.sample_revision(wav));
    assert!(s.editor_pending());
    for params in [json!({"channel": other["channel"], "path": wav}), json!({"channel": pads["channel"], "path": wav, "pad": 0})] {
        run(&mut s, "channel.sample", params.clone());
        assert!(s.editor_pending() && s.view.audio_editor.channel == editing, "{params}: the pending gain is kept");
        assert_eq!(s.sample_revision(wav), revision, "{params}: the same audio is not redrawn");
    }
    // The file replaced: loading it again starts the editor afresh on what it holds now.
    std::fs::write(wav, tone(0.3)).unwrap();
    run(&mut s, "channel.sample", json!({"channel": pads["channel"], "path": wav, "pad": 0}));
    assert!(!s.editor_pending() && s.sample_revision(wav) > revision);
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn work_on_a_file_the_editor_wrote_is_kept_until_another_file_is_read_in_its_place() {
    let dir = std::env::temp_dir().join(format!("loopcraft-reread-written-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let tone = |amp: f32| {
        let audio = loopcraft_dsp::AudioBuffer { sample_rate: 22050, channels: vec![(0..4000).map(|i| (i as f32 * 0.06).sin() * amp).collect()] };
        loopcraft_audiofile::encode_wav(&audio, loopcraft_audiofile::WavFormat::Pcm16)
    };
    let (wav, song) = (dir.join("kick.wav"), dir.join("song.loopproj"));
    std::fs::write(&wav, tone(0.8)).unwrap();
    let mut s = Session::default();
    run(&mut s, "file.saveAs", json!({"path": song.to_str().unwrap()}));
    let first = run(&mut s, "channel.add", json!({"kind": "sampler", "sample": wav.to_str().unwrap()}));
    let other = run(&mut s, "channel.add", json!({"kind": "sampler"}));
    let pads = run(&mut s, "channel.add", json!({"kind": "drum-pads"}));
    run(&mut s, "audio.edit", json!({"channel": first["channel"]}));
    run(&mut s, "audio.op", json!({"op": "gain", "db": -5}));
    run(&mut s, "audio.commit", json!({}));
    let edited = s.project.channels[first["channel"].as_u64().unwrap() as usize].plugin.sample.clone();
    let written = std::fs::read(&edited).unwrap();
    let decoded = loopcraft_audiofile::decode(written.clone(), Some("wav")).unwrap();
    assert!(**s.sample(&edited).unwrap() != decoded, "the file holds the edit rounded to its bits");
    run(&mut s, "audio.op", json!({"op": "gain", "db": -6}));
    let revision = s.sample_revision(&edited);
    let loads = [json!({"channel": other["channel"], "path": edited}), json!({"channel": pads["channel"], "path": edited, "pad": 0})];
    for params in &loads {
        let loaded = run(&mut s, "channel.sample", params.clone());
        assert!(s.editor_pending() && s.sample_revision(&edited) == revision, "{params}: the file is as it was written");
        assert_eq!(loaded["warnings"], json!([]));
    }
    // A file that does not read, for now, is no replacement: that is told, and the work is kept.
    std::fs::write(&edited, &written[..20]).unwrap();
    for params in &loads {
        let loaded = run(&mut s, "channel.sample", params.clone());
        assert!(s.editor_pending() && s.sample_revision(&edited) == revision, "{params}: nothing was read in its place");
        assert_eq!(loaded["warnings"].as_array().unwrap().len(), 1, "{loaded}");
    }
    std::fs::write(&edited, &written).unwrap();
    run(&mut s, "channel.sample", loads[0].clone());
    assert!(s.editor_pending() && s.sample_revision(&edited) == revision, "it reads again as before");
    // The first look at the file fails (locked for a moment), and the same bytes are then read.
    PRINTS_FAIL.with(|fails| fails.set(1));
    run(&mut s, "channel.sample", loads[1].clone());
    assert!(PRINTS_FAIL.with(std::cell::Cell::get) == 0, "the look failed");
    assert!(s.editor_pending() && s.sample_revision(&edited) == revision, "the bytes read are those held");
    // Another file in its place restarts the editor.
    std::fs::write(&edited, tone(0.3)).unwrap();
    run(&mut s, "channel.sample", loads[1].clone());
    assert!(!s.editor_pending() && s.sample_revision(&edited) > revision);
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn a_file_the_editor_writes_is_known_by_the_bytes_written_not_by_reading_it_back() {
    let dir = std::env::temp_dir().join(format!("loopcraft-written-print-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let (read, recordings) = (dir.join("read"), dir.join("recordings"));
    std::fs::create_dir_all(&read).unwrap();
    std::fs::create_dir_all(&recordings).unwrap();
    let wav = read.join("kick.wav");
    let audio = loopcraft_dsp::AudioBuffer { sample_rate: 22050, channels: vec![(0..4000).map(|i| (i as f32 * 0.06).sin() * 0.8).collect()] };
    std::fs::write(&wav, loopcraft_audiofile::encode_wav(&audio, loopcraft_audiofile::WavFormat::Pcm16)).unwrap();
    let mut s = Session { path: Some(dir.join("song.loopproj").to_str().unwrap().to_string()), ..Session::default() };
    // The edit goes where the command may write and not read.
    s.hold_to(Some(Roots::new(std::slice::from_ref(&read), std::slice::from_ref(&recordings)).unwrap()));
    let channel = run(&mut s, "channel.add", json!({"kind": "sampler", "sample": wav}))["channel"].clone();
    run(&mut s, "audio.edit", json!({"channel": channel}));
    run(&mut s, "audio.op", json!({"op": "gain", "db": -5}));
    // Any look at the file would fail.
    PRINTS_FAIL.with(|fails| fails.set(u32::MAX));
    run(&mut s, "audio.commit", json!({}));
    PRINTS_FAIL.with(|fails| fails.set(0));
    let edited = s.project.channels[channel.as_u64().unwrap() as usize].plugin.sample.clone();
    assert!(edited.starts_with(recordings.to_str().unwrap()), "{edited}");
    assert_eq!(s.bank.prints.get(&edited).copied(), bytes_print(&std::fs::read(&edited).unwrap()), "known by the bytes written");
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn half_speed_plays_slower_but_never_while_audio_is_captured() {
    let mut s = Session::default();
    assert_eq!(run(&mut s, "transport.halfSpeed", json!({}))["on"], true);
    let renderer = |s: &Session| s.with_renderer(|r| r.half_speed());
    assert!(renderer(&s) && s.checked("transport.halfSpeed") == Some(true) && s.inspect()["transport"]["half_speed"] == true);
    // Audio takes are cut at the real tempo: armed to record audio in song mode, it plays at full speed.
    run(&mut s, "tools.recordAudio", json!({}));
    run(&mut s, "transport.stop", json!({}));
    let state = run(&mut s, "transport.halfSpeed", json!({"on": true}));
    assert_eq!(state, json!({"on": true, "active": false, "suspended": "Audio recording is armed in Song mode"}));
    let transport = &s.inspect()["transport"];
    assert_eq!(transport["half_speed"], state["on"]);
    assert_eq!(transport["half_speed_active"], renderer(&s));
    assert_eq!(transport["half_speed_suspended"], state["suspended"]);
    assert!(!renderer(&s));
    run(&mut s, "transport.record", json!({"on": false}));
    let transport = &s.inspect()["transport"];
    assert!(renderer(&s) && transport["half_speed_active"] == true && transport["half_speed_suspended"].is_null());
}

#[test]
fn a_note_index_that_is_not_a_whole_number_picks_no_note() {
    let mut s = Session::default();
    run(&mut s, "pattern.clear", json!({}));
    for key in [60, 62, 64] {
        run(&mut s, "note.add", json!({"start": 0, "key": key}));
    }
    let keys = |s: &Session| s.project.patterns[0].notes[&1].iter().map(|n| n.key).collect::<Vec<_>>();
    for bad in [json!(-1), json!(-0.5), json!(0.9), json!(1.5), json!("1")] {
        assert!(s.execute("note.set", &json!({"index": bad, "key": 72})).is_err(), "note.set index {bad}");
        assert!(s.execute("note.remove", &json!({"index": bad})).is_err(), "note.remove index {bad}");
    }
    assert_eq!(keys(&s), [60, 62, 64], "no note was changed or deleted");
    // A whole number written with a fraction part is still that note.
    run(&mut s, "note.set", json!({"index": 1.0, "key": 72}));
    run(&mut s, "note.remove", json!({"index": 2}));
    assert_eq!(keys(&s), [60, 72]);
}

#[test]
fn new_versions_stay_beside_an_extensionless_project_in_a_dotted_folder() {
    let dir = std::env::temp_dir().join(format!("loopcraft-version-folder-{}", std::process::id()));
    let songs = dir.join("my.songs");
    let other = dir.join("my_2.songs");
    std::fs::create_dir_all(&songs).unwrap();
    std::fs::create_dir_all(&other).unwrap();
    let mut s = Session::default();
    run(&mut s, "file.save", json!({"path": songs.join("beat.loopproj")}));
    std::fs::rename(songs.join("beat.loopproj"), songs.join("beat")).unwrap();
    std::fs::write(songs.join("beat_2.loopproj"), b"keep").unwrap();
    run(&mut s, "file.open", json!({"path": songs.join("beat")}));
    let saved = run(&mut s, "file.saveNewVersion", json!({}));
    assert_eq!(saved["path"], json!(songs.join("beat_3.loopproj")));
    assert_eq!(json!(s.path), saved["path"]);
    assert!(songs.join("beat_3.loopproj").is_file());
    assert_eq!(std::fs::read(songs.join("beat_2.loopproj")).unwrap(), b"keep");
    assert!(!other.join("beat").exists());
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn concurrent_version_saves_keep_both_projects() {
    let dir = std::env::temp_dir().join(format!("loopcraft-concurrent-versions-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let original = dir.join("beat.loopproj");
    run(&mut Session::default(), "file.save", json!({"path": original}));
    let ready = std::sync::Barrier::new(2);
    let save = |bpm| {
        let mut s = Session::default();
        run(&mut s, "file.open", json!({"path": original}));
        run(&mut s, "transport.tempo", json!({"bpm": bpm}));
        ready.wait();
        let result = run(&mut s, "file.saveNewVersion", json!({}));
        assert_eq!(json!(s.path), result["path"]);
        std::path::PathBuf::from(s.path.unwrap())
    };
    let (first, second) = std::thread::scope(|scope| {
        let first = scope.spawn(|| save(90));
        let second = save(110);
        (first.join().unwrap(), second)
    });
    let mut paths = [first.clone(), second.clone()];
    paths.sort();
    assert_eq!(paths, [dir.join("beat_2.loopproj"), dir.join("beat_3.loopproj")]);
    for (path, bpm) in [(first, 90.0), (second, 110.0)] {
        let saved: Project = serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
        assert_eq!(saved.tempo, bpm);
    }
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn note_edit_snaps_to_a_full_bar_without_passing_the_tick_limit() {
    use loopcraft_project::{MAX_TICK, PPQ};

    let mut s = Session::default();
    let bar = 32 * 4 * PPQ; // 32/1
    for start in [8000, MAX_TICK - 1] {
        run(&mut s, "note.add", json!({"start": start, "key": 60}));
    }
    run(&mut s, "note.edit", json!({"quantize": bar}));
    let notes = &s.project.patterns[0].notes[&1];
    assert_eq!(notes[0].start, bar);
    assert_eq!(notes[1].start, MAX_TICK);
}

#[test]
fn editing_several_notes_at_once() {
    let mut s = Session::default();
    for (start, key) in [(0, 60), (30, 62), (50, 64), (96, 65)] {
        run(&mut s, "note.add", json!({"start": start, "key": key, "len": 20}));
    }
    let notes = |s: &Session| s.project.patterns[0].notes[&1].iter().map(|n| (n.start, n.key, n.len)).collect::<Vec<_>>();
    run(&mut s, "note.edit", json!({"indexes": [1, 2], "quantize": 24, "dkey": 12, "dlen": 4}));
    assert_eq!(notes(&s), [(0, 60, 20), (24, 74, 24), (48, 76, 24), (96, 65, 20)]);
    run(&mut s, "note.edit", json!({"dkey": -500, "dstart": -500}));
    assert!(notes(&s).iter().all(|n| n.0 == 0 && n.1 == 0));
    run(&mut s, "edit.undo", json!({}));
    // Shortened together, no note goes below the shortest length asked for, and the rest keep the delta.
    run(&mut s, "note.edit", json!({"indexes": [0, 3], "dlen": -4, "shortest": 12}));
    assert!(notes(&s)[0].2 == notes(&s)[3].2 && notes(&s)[0].2 < 20 && notes(&s)[0].2 > 12, "both shortened alike, above the floor");
    run(&mut s, "note.edit", json!({"indexes": [0, 1], "dlen": -100, "shortest": 12}));
    assert!(notes(&s)[0].2 == 12 && notes(&s)[1].2 == 12, "a floor, not nothing");
    run(&mut s, "edit.undo", json!({}));
    run(&mut s, "edit.undo", json!({}));

    assert_eq!(run(&mut s, "note.duplicate", json!({"indexes": [1, 2]}))["indexes"], json!([4, 5]));
    assert_eq!(notes(&s)[4..], [(72, 74, 24), (96, 76, 24)], "the copy starts where the original span ends");
    assert_eq!(run(&mut s, "edit.cut", json!({"indexes": [0, 3, 3]}))["copied"], 2);
    assert_eq!(notes(&s).len(), 4);
    run(&mut s, "pattern.add", json!({}));
    assert_eq!(run(&mut s, "edit.paste", json!({"start": 384}))["indexes"], json!([0, 1]));
    assert_eq!(notes_in(&s, 1), [(384, 60, 20), (480, 65, 20)]);
    run(&mut s, "edit.paste", json!({}));
    assert_eq!(notes_in(&s, 1)[2..], [(0, 60, 20), (96, 65, 20)]);
    assert_eq!(run(&mut s, "note.removeMany", json!({"indexes": [0, 2]}))["removed"], 2);
    assert_eq!(notes_in(&s, 1), [(480, 65, 20), (96, 65, 20)]);
    assert_eq!(run(&mut s, "edit.copy", json!({}))["copied"], 2);
    for bad in [json!({"indexes": [9]}), json!({"indexes": "all"}), json!({"indexes": [-1]})] {
        assert!(s.execute("note.edit", &bad).is_err());
    }
}

/// A note drag sends `note.edit` with the total since the press on every pass: the engine applies
/// it to the notes as the drag found them, so a total that went past a clamp edge and came back
/// lands where the total says, not where the clamped steps would add up to.
#[test]
fn a_drag_of_notes_moves_by_its_total_from_where_it_began() {
    let mut s = Session::default();
    for (start, key) in [(48, 120), (96, 110)] {
        run(&mut s, "note.add", json!({"start": start, "key": key, "len": 24}));
    }
    let original = s.project.patterns[0].notes[&1].clone();
    let steps = s.history().0.len();
    let drag = |s: &mut Session, dstart: i64, dkey: i64| {
        run(s, "note.edit", json!({"indexes": [0, 1], "dstart": dstart, "dkey": dkey, "drag": "move"}));
    };
    // Past the top key and before the start, then back up to two keys and a step later.
    drag(&mut s, -96, 12);
    assert_eq!(s.project.patterns[0].notes[&1][0].key, 127, "the first pass clamps at the top key");
    drag(&mut s, 24, 2);
    let moved = notes_in(&s, 0);
    assert_eq!(moved, [(72, 122, 24), (120, 112, 24)], "the total from where the drag began");
    assert_eq!(s.history().0.len(), steps + 1, "the drag is one undo step");
    run(&mut s, "edit.undo", json!({}));
    assert_eq!(s.project.patterns[0].notes[&1], original, "and its undo gives the notes back as they were");
}

#[test]
fn a_patterns_notes_for_the_channel_paste_into_another_at_a_tick_in_one_step() {
    let mut s = Session::default();
    for (start, key) in [(0, 60), (96, 64)] {
        run(&mut s, "note.add", json!({"start": start, "key": key, "len": 20}));
    }
    run(&mut s, "pattern.add", json!({}));
    run(&mut s, "note.add", json!({"start": 0, "key": 50, "len": 20}));
    let steps = s.undo.len();
    assert_eq!(run(&mut s, "note.pastePattern", json!({"from": 0, "start": 384}))["indexes"], json!([1, 2]));
    assert_eq!(notes_in(&s, 1), [(0, 50, 20), (384, 60, 20), (480, 64, 20)]);
    assert_eq!(s.undo.len(), steps + 1);
    // Into the pattern itself, at its start when no tick is given.
    run(&mut s, "note.pastePattern", json!({"from": 0, "pattern": 0}));
    assert_eq!(notes_in(&s, 0), [(0, 60, 20), (96, 64, 20), (0, 60, 20), (96, 64, 20)]);
    // A pattern with nothing for the channel, or one that is not there, pastes nothing.
    let before = s.project.clone();
    for bad in [json!({"from": 0, "channel": 1}), json!({"from": 9}), json!({}), json!({"from": -1}), json!({"from": 0, "channel": 99})] {
        assert!(s.execute("note.pastePattern", &bad).is_err(), "{bad}");
    }
    assert!(Arc::ptr_eq(&s.project, &before) || *s.project == *before);
}

#[test]
fn stacked_notes_name_the_extras_of_exact_stacks() {
    let mut s = Session::default();
    for (len, key) in [(96, 60), (96, 60), (48, 60), (96, 64), (96, 60)] {
        run(&mut s, "note.add", json!({"start": 96, "len": len, "key": key}));
    }
    let undo = s.history().0.len();
    assert_eq!(run(&mut s, "note.stacked", json!({}))["indexes"], json!([1, 4]));
    assert_eq!(s.history().0.len(), undo, "finding them changes nothing");
    run(&mut s, "note.removeMany", json!({"indexes": [1, 4]}));
    assert_eq!(notes_in(&s, 0), [(96, 60, 96), (96, 60, 48), (96, 64, 96)]);
    // A channel with no notes has no stacks; a pattern that is not there is an error.
    assert_eq!(run(&mut s, "note.stacked", json!({"channel": 1}))["indexes"], json!([]));
    assert!(s.execute("note.stacked", &json!({"pattern": 9})).is_err());

    // As many notes as a MIDI import may bring, nearly all distinct, with three extras stacked.
    let notes = s.edit().patterns[0].notes.entry(1).or_default();
    notes.clear();
    notes.extend((0..500_000).chain([7, 7, 400_000]).map(|start| Note { start, len: 24, key: 60, ..Note::default() }));
    assert_eq!(run(&mut s, "note.stacked", json!({}))["indexes"], json!([500_000, 500_001, 500_002]));
}

fn notes_in(s: &Session, pattern: usize) -> Vec<(u32, u8, u32)> {
    s.project.patterns[pattern].notes[&1].iter().map(|n| (n.start, n.key, n.len)).collect()
}

#[test]
fn automation_commands() {
    let mut s = Session::default();
    run(&mut s, "mixer.addEffect", json!({"insert": 1, "kind": "filter"}));
    let a = run(&mut s, "automation.add", json!({"target": {"type": "effect-param", "insert": 1, "slot": 0, "param": 1}, "place": true}));
    assert_eq!((a["automation"].as_u64(), a["clip"].as_u64()), (Some(0), Some(0)));
    assert_eq!(s.project.automation[0].name, "Filter Cutoff");
    assert_eq!(s.project.clips[0].len, 4 * 384);
    run(&mut s, "automation.points", json!({"automation": 0, "points": [[384, 1.0], [0, 0.0]]}));
    assert_eq!(run(&mut s, "automation.point", json!({"automation": 0, "tick": 192, "value": 9}))["index"], 1);
    run(&mut s, "automation.point", json!({"automation": 0, "index": 1, "tick": 9999, "value": 0.25}));
    let pts: Vec<_> = s.project.automation[0].points.iter().map(|p| (p.tick, p.value)).collect();
    assert_eq!(pts, [(0, 0.0), (384, 0.25), (384, 1.0)], "a moved point stops at its neighbour");
    assert_eq!(s.project.automation[0].value_at(96.0, 130.0), Some(0.0625));
    run(&mut s, "automation.removePoint", json!({"automation": 0, "index": 1}));
    run(&mut s, "automation.add", json!({"target": {"type": "channel-pan", "channel": 1}, "points": [[0, 0.5]]}));
    run(&mut s, "playlist.addClip", json!({"automation": 1, "track": 3, "start": 0}));
    run(&mut s, "automation.remove", json!({"automation": 0}));
    assert_eq!(s.project.clips.len(), 1);
    assert_eq!(s.project.clips[0].source, ClipSource::Automation { index: 0 });
    for bad in [
        json!({"target": {"type": "warp"}}),
        json!({"target": {"type": "channel-volume", "channel": 99}}),
        json!({"target": {"type": "effect-mix", "insert": 1, "slot": 5}}),
        json!({}),
    ] {
        assert!(s.execute("automation.add", &bad).is_err(), "{bad}");
    }
    assert!(s.execute("playlist.addClip", &json!({"automation": 7, "start": 0})).is_err());
}

#[test]
fn a_negative_or_fractional_automation_index_names_nothing() {
    let mut s = Session::default();
    for insert in [1, 2] {
        run(&mut s, "automation.add", json!({"target": {"type": "insert-volume", "insert": insert}, "points": [[0, 0.2], [96, 0.8], [192, 0.4]]}));
    }
    let before = s.project.clone();
    for (id, p) in [
        ("automation.removePoint", json!({"automation": 0, "index": -1})),
        ("automation.removePoint", json!({"automation": 0, "index": 0.9})),
        ("automation.removePoint", json!({"automation": -1, "index": 0})),
        ("automation.point", json!({"automation": -1, "tick": 48, "value": 0.5})),
        ("automation.point", json!({"automation": 0.5, "tick": 48, "value": 0.5})),
        ("automation.points", json!({"automation": -1, "points": [[0, 0.1]]})),
        ("automation.remove", json!({"automation": -1})),
        ("automation.remove", json!({"automation": 1.5})),
    ] {
        assert!(s.execute(id, &p).is_err(), "{id} {p}");
        assert_eq!(s.project, before, "{id} {p} changed the project");
    }
    // A whole number written with a fraction part is still the point or clip it names.
    run(&mut s, "automation.removePoint", json!({"automation": 1.0, "index": 2.0}));
    run(&mut s, "automation.remove", json!({"automation": 0.0}));
    assert_eq!((s.project.automation.len(), s.project.automation[0].points.len()), (1, 2));
}

#[test]
fn an_automation_clips_star_stays_with_it() {
    let mut s = Session::default();
    for name in ["First", "Second"] {
        run(&mut s, "automation.add", json!({"target": {"type": "tempo"}, "name": name}));
    }
    assert_eq!(run(&mut s, "automation.favorite", json!({"automation": 1})), json!({"automation": 1, "on": true}));
    // Deleting the clip before it moves the star along with it, to no other clip.
    run(&mut s, "automation.remove", json!({"automation": 0}));
    assert_eq!(s.project.automation.iter().map(|a| (a.name.as_str(), a.favorite)).collect::<Vec<_>>(), [("Second", true)]);
    run(&mut s, "automation.favorite", json!({"automation": 0, "on": false}));
    assert!(!s.project.automation[0].favorite);
    run(&mut s, "edit.undo", json!({}));
    assert!(s.project.automation[0].favorite, "starring is a step of the history");
    // Saved only when starred.
    let saved = serde_json::to_string(&s.project.automation).unwrap();
    assert!(saved.contains(r#""favorite":true"#), "{saved}");
    // Malformed requests change no star: not a negative or fractional index, not an `on` that is no switch.
    for bad in [
        json!({"automation": 5}),
        json!({}),
        json!({"automation": -1}),
        json!({"automation": 0.5}),
        json!({"automation": "0"}),
        json!({"automation": 0, "on": "no"}),
        json!({"automation": 0, "on": 0}),
        json!({"automation": 0, "on": null}),
    ] {
        assert!(s.execute("automation.favorite", &bad).is_err(), "{bad}");
        assert!(s.project.automation[0].favorite, "{bad}");
    }
}

#[test]
fn automation_reaches_the_tempo_and_instrument_parameters() {
    let mut s = Session::default();
    let decay = PluginKind::DrumSynth.param_index("decay").unwrap();
    let d = PluginKind::DrumSynth.params()[decay];
    let a = run(&mut s, "automation.add", json!({"target": {"type": "channel-param", "channel": 1, "param": decay}, "place": true}));
    run(&mut s, "automation.add", json!({"target": {"type": "tempo"}, "place": true}));
    // A new clip lies flat where its target stands, so making it changes nothing yet.
    let clips: Vec<_> = s.project.automation.iter().map(|a| (a.name.as_str(), a.points.iter().map(|p| (p.tick, p.value)).collect::<Vec<_>>())).collect();
    let (level, tempo) = ((d.default - d.min) / (d.max - d.min), 120.0 / 512.0);
    assert_eq!(clips, [("Kick Decay", vec![(0, level), (1536, level)]), ("Tempo", vec![(0, tempo), (1536, tempo)])]);
    assert_eq!((a["automation"].as_u64(), a["clip"].as_u64(), s.project.clips.len()), (Some(0), Some(0), 2));
    // The clips are part of the project and of what `inspect` shows; the song's length in seconds follows the tempo curve.
    let seen = s.inspect();
    assert_eq!(seen["project"]["automation"][0]["target"], json!({"type": "channel-param", "channel": 1, "param": decay}));
    assert_eq!(seen["project"]["automation"][1]["target"], json!({"type": "tempo"}));
    let secs = |s: &Session| s.inspect()["transport"]["song_secs"].as_f64().unwrap();
    assert!((secs(&s) - 16.0 * 60.0 / 130.0).abs() < 1e-3, "{}", secs(&s));
    run(&mut s, "automation.points", json!({"automation": 1, "points": [[0, 50.0 / 512.0]]}));
    assert!((secs(&s) - 16.0).abs() < 1e-3, "sixteen beats at 60 BPM: {}", secs(&s));
    run(&mut s, "transport.mode", json!({}));
    assert!((s.secs_at(96.0) - 1.0).abs() < 1e-3 && (s.secs_at(1536.0 + 96.0) - 16.0 - 60.0 / 130.0).abs() < 1e-3);
    run(&mut s, "edit.undo", json!({}));
    assert_eq!(s.project.automation[1].points.len(), 2, "one undo step");
    for bad in [
        json!({"target": {"type": "channel-param", "channel": 99, "param": 0}}),
        json!({"target": {"type": "channel-param", "channel": 1, "param": 99}}),
        json!({"target": {"type": "channel-param", "channel": 1, "param": -1}}),
        json!({"target": {"type": "channel-param", "channel": 1}}),
    ] {
        assert!(s.execute("automation.add", &bad).is_err(), "{bad}");
    }
    assert_eq!(s.project.automation.len(), 2);
}

#[test]
fn stems_export_one_file_per_sounding_channel() {
    let dir = std::env::temp_dir().join(format!("loopcraft-stems-test-{}", std::process::id()));
    let mut s = Session::default();
    run(&mut s, "channel.step", json!({"channel": 0, "step": 0}));
    run(&mut s, "channel.step", json!({"channel": 2, "step": 4}));
    run(&mut s, "channel.set", json!({"channel": 2, "name": "Hi/Hat?"}));
    let out = run(&mut s, "file.exportStems", json!({"path": dir.to_str().unwrap(), "sample_rate": 8000, "tail": 0.2, "bits": 16}));
    let files: Vec<&str> = out["files"].as_array().unwrap().iter().map(|f| f.as_str().unwrap()).collect();
    assert_eq!(files.len(), 2);
    assert!(files[0].ends_with("01 Kick.wav") && files[1].ends_with("03 Hi_Hat_.wav"), "{files:?}");
    assert!(std::fs::metadata(files[1]).unwrap().len() > 1000);
    assert!(!s.project.channels[0].solo, "the project itself is untouched");
    assert_eq!(run(&mut s, "file.exit", json!({}))["exit"], true);
    assert_eq!(run(&mut s, "help.about", json!({}))["open"], true);
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn history_is_labelled_and_can_be_walked() {
    let mut s = Session::default();
    run(&mut s, "transport.tempo", json!({"bpm": 100}));
    run(&mut s, "channel.step", json!({"step": 1}));
    run(&mut s, "pattern.add", json!({}));
    assert_eq!(s.history(), (vec!["Set tempo", "Toggle step", "New pattern"], vec![]));
    assert_eq!(run(&mut s, "edit.step", json!({"steps": -2}))["moved"], 2);
    assert_eq!(run(&mut s, "edit.history", json!({})), json!({"undo": ["Set tempo"], "redo": ["Toggle step", "New pattern"]}));
    assert_eq!(s.project.patterns.len(), 1);
    assert_eq!(run(&mut s, "edit.step", json!({"steps": 99}))["moved"], 2);
    assert_eq!(s.project.patterns.len(), 2);
}

/// The SoundFont writer of `loopcraft-audiofile`'s tests, to load a real file through a session.
#[path = "../../audiofile/src/sf2_fixture.rs"]
mod sf2_fixture;

#[test]
fn a_soundfont_file_loads_and_plays_its_zones_in_tune() {
    use sf2_fixture::{Sample, build, range};
    let dir = std::env::temp_dir().join(format!("loopcraft-sf2-test-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let at = |name: &str| dir.join(name).to_str().unwrap().to_string();
    // Two key zones at 44.1 kHz: one cycle of 100 Hz, looped, recorded at key 60 and played up to
    // key 63; half a second of 300 Hz recorded at key 72 above that.
    let sine =
        |period: usize, cycles: usize| (0..period * cycles).map(|i| ((std::f32::consts::TAU * i as f32 / period as f32).sin() * 20000.0) as i16).collect();
    let low = Sample { data: sine(441, 1), rate: 44100, pitch: 60, gens: vec![(43, range(0, 63)), (54, 1)] };
    let high = Sample { data: sine(147, 150), rate: 44100, pitch: 72, gens: vec![(43, range(64, 127))] };
    let file = build(&[low, high], &[], 1);
    std::fs::write(at("tiny.sf2"), &file).unwrap();
    std::fs::write(at("cut.sf2"), &file[..file.len() - 9]).unwrap();
    std::fs::write(at("noise.sf2"), [0xA5; 999]).unwrap();

    let mut s = Session::default();
    run(&mut s, "transport.tempo", json!({"bpm": 120}));
    for broken in ["cut.sf2", "noise.sf2", "missing.sf2"] {
        let added = run(&mut s, "channel.add", json!({"kind": "sound-font", "sample": at(broken)}));
        let newest = added["warnings"].as_array().unwrap().last().unwrap().as_str().unwrap();
        assert!(newest.contains(broken) && s.soundfont(&at(broken)).is_none(), "{added}");
    }
    // The file can be swapped on the channel, as a sampler's can; an effect or a synth takes none.
    let swapped = run(&mut s, "channel.sample", json!({"path": at("tiny.sf2")}));
    assert!(!swapped.to_string().contains("tiny.sf2"), "the sound file is not among the warnings: {swapped}");
    assert!(s.execute("channel.sample", &json!({"channel": 0, "path": at("tiny.sf2")})).is_err());
    let font = s.soundfont(&at("tiny.sf2")).unwrap();
    assert_eq!((font.name.as_str(), font.presets[0].name.as_str(), font.presets[0].regions.len()), ("Tiny", "Test", 2));

    // A note every second, each half a second long: the root and an octave below it in the low
    // zone, the root and an octave above it in the high one.
    for (beat, key) in [(0, 60), (2, 48), (4, 72), (6, 84)] {
        run(&mut s, "note.add", json!({"start": beat * 96, "len": 96, "key": key}));
    }
    let audio = loopcraft_audio::render_offline(s.project.clone(), s.bank(), 44100, PlayMode::Pattern(0), 0.0);
    let span = |from: f64, to: f64| &audio.channels[0][(from * 44100.0) as usize..(to * 44100.0) as usize];
    let cycles = |from: f64| span(from, from + 0.2).windows(2).filter(|w| w[0] < 0.0 && w[1] >= 0.0).count();
    for (from, hz) in [(0.1, 100), (1.1, 50), (2.1, 300), (3.02, 600)] {
        assert!(cycles(from).abs_diff(hz / 5) <= 1, "at {from} s: {} cycles in a fifth of a second, not {hz} Hz", cycles(from));
    }
    // The looped cycle (10 ms of audio) lasts the whole note and ends with it; the sample without
    // a loop is over after its quarter of a second at twice its speed.
    let peak = |from: f64, to: f64| span(from, to).iter().fold(0.0f32, |m, x| m.max(x.abs()));
    assert!(peak(0.4, 0.49) > 0.2 && peak(0.6, 0.95) == 0.0 && peak(3.1, 3.2) > 0.2 && peak(3.3, 3.5) == 0.0);
    assert!(audio.peak() <= 1.0 && audio.channels.iter().flatten().all(|x| x.is_finite()));
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn note_commands_that_change_nothing_leave_no_undo_step_and_no_unsaved_work() {
    let mut s = Session::default();
    let fresh = s.project.clone();
    // Each addresses a channel that has no notes in the pattern: there is nothing for it to do.
    for (id, p) in [
        ("note.clear", json!({})),
        ("note.removeMany", json!({})),
        ("note.edit", json!({"dkey": 3, "dstart": 24})),
        ("note.duplicate", json!({})),
        ("edit.copy", json!({})),
        ("edit.cut", json!({})),
        ("edit.paste", json!({})),
        ("channel.step", json!({"step": 2, "on": false})),
        ("step.clear", json!({})),
        ("step.rotate", json!({"by": 1})),
        ("pattern.transpose", json!({"semitones": 2})),
    ] {
        run(&mut s, id, p.clone());
        assert!(!s.can_undo() && !s.dirty && s.revision == 0 && Arc::ptr_eq(&s.project, &fresh), "{id} {p} changed an empty channel");
    }
    // Asking for a note that is not there fails, and leaves as little.
    assert!(s.execute("note.remove", &json!({"index": 0})).is_err() && s.execute("note.set", &json!({"index": 0, "key": 60})).is_err());
    assert!(!s.can_undo() && !s.dirty && s.project.patterns[0].notes.is_empty());

    // The list comes with the first note and goes with the last: the project is as it was before.
    let id = s.project.channels[0].id;
    run(&mut s, "note.add", json!({"start": 0, "key": 60}));
    assert_eq!(s.project.patterns[0].notes.get(&id).map(Vec::len), Some(1));
    for (take, p) in
        [("note.remove", json!({"index": 0})), ("note.clear", json!({})), ("channel.step", json!({"step": 0, "on": false})), ("edit.cut", json!({}))]
    {
        run(&mut s, take, p);
        assert!(*s.project == *fresh && !s.project.patterns[0].notes.contains_key(&id), "{take} left an empty list behind");
        run(&mut s, "edit.undo", json!({}));
        assert_eq!(s.project.patterns[0].notes[&id].len(), 1);
    }
    // A project that comes with empty lists (an older file) is held to the same.
    let mut old = (*fresh).clone();
    old.patterns[0].notes.insert(id, Vec::new());
    assert!(Session::new(old.clone()).project.patterns[0].notes.is_empty());
    s.replace_project(old, None).unwrap();
    assert!(s.project.patterns[0].notes.is_empty());
}

#[test]
fn note_set_and_remove_refuse_a_negative_or_fractional_index() {
    let mut s = Session::default();
    for start in [0, 24, 48] {
        run(&mut s, "note.add", json!({"start": start, "key": 60}));
    }
    let before = s.project.clone();
    for bad in [json!(-1), json!(-0.5), json!(0.9), json!(1.5), json!(null)] {
        assert!(s.execute("note.remove", &json!({"index": bad})).is_err(), "note.remove {bad}");
        assert!(s.execute("note.set", &json!({"index": bad, "key": 72})).is_err(), "note.set {bad}");
    }
    assert!(Arc::ptr_eq(&s.project, &before));
    // A whole index works however it is written.
    run(&mut s, "note.set", json!({"index": 1.0, "key": 72}));
    run(&mut s, "note.remove", json!({"index": 0}));
    let id = s.project.channels[0].id;
    assert_eq!(s.project.patterns[0].notes[&id].iter().map(|n| n.key).collect::<Vec<_>>(), [72, 60]);
}

#[test]
fn an_edit_moves_the_revision_of_the_panels_that_show_it_and_no_other() {
    let mut s = Session::default();
    run(&mut s, "file.openDemo", json!({}));
    let panels = |s: &Session| (s.rack_revision, s.mixer_revision);
    let opened = panels(&s);
    run(&mut s, "playlist.addClip", json!({"pattern": 0, "track": 9, "start": 0}));
    assert_eq!(panels(&s), opened, "a clip shows in neither panel");
    run(&mut s, "mixer.set", json!({"insert": 1, "volume": 0.3}));
    let faded = panels(&s);
    assert_eq!((faded.0, faded.1), (opened.0, s.revision), "a fader is the mixer's");
    run(&mut s, "channel.step", json!({"channel": 0, "step": 1, "on": true}));
    assert_eq!(panels(&s), (s.revision, faded.1), "a step is the rack's");
    run(&mut s, "edit.undo", json!({}));
    assert_eq!(s.rack_revision, s.revision, "taking an edit back shows where the edit did");
    run(&mut s, "channel.set", json!({"channel": 0, "name": "Boom"}));
    assert_eq!(panels(&s), (s.revision, s.revision), "a channel shows in both");
}

#[test]
fn undo_and_redo_keep_the_selected_mixer_track() {
    let name = |s: &Session| s.project.mixer[s.insert].name.clone();
    let named = || {
        let mut s = Session::default();
        for i in 1..=6 {
            run(&mut s, "mixer.set", json!({"insert": i, "name": format!("T{i}")}));
        }
        s
    };
    // The track selected, the command, and the track it leaves selected (a new one is unnamed).
    let cases = [
        (3, "mixer.moveInsert", json!({"insert": 3, "to": 5}), "T3"),
        (3, "mixer.moveInsert", json!({"insert": 1, "to": 5}), "T3"),
        (4, "mixer.removeInsert", json!({"insert": 2}), "T4"),
        (5, "mixer.addInsert", json!({"after": 1}), ""),
    ];
    for (selected, id, params, after) in cases {
        let mut s = named();
        run(&mut s, "mixer.select", json!({"insert": selected}));
        let chosen = name(&s);
        run(&mut s, id, params.clone());
        let (at, now) = (s.insert, name(&s));
        if !after.is_empty() {
            assert_eq!(now, after, "{id} {params}");
        }
        run(&mut s, "edit.undo", json!({}));
        assert_eq!((s.insert, name(&s)), (selected, chosen), "undo {id} {params}");
        run(&mut s, "edit.redo", json!({}));
        assert_eq!((s.insert, name(&s)), (at, now), "redo {id} {params}");
    }
    // A trim that deletes the selected track gives it back selected.
    let mut s = named();
    run(&mut s, "mixer.select", json!({"insert": 20}));
    run(&mut s, "mixer.trimUnused", json!({}));
    assert!(s.insert < 20);
    run(&mut s, "edit.undo", json!({}));
    assert_eq!(s.insert, 20);
    // A step that leaves the tracks where they are leaves the selection where the user put it.
    run(&mut s, "mixer.set", json!({"insert": 2, "volume": 0.5}));
    run(&mut s, "mixer.select", json!({"insert": 4}));
    run(&mut s, "edit.undo", json!({}));
    assert_eq!(s.insert, 4);
}
