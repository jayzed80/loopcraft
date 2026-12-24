//! One small test per kind of bug the fuzzer found: each failed before its fix.

use super::*;

fn session() -> Session {
    root();
    Session::default()
}

/// The first automation clip's target.
fn driven(s: &Session) -> Value {
    json!(s.project.automation.first().map(|clip| &clip.target))
}

#[test]
fn a_path_that_is_no_file_is_an_error_not_a_read_without_end() {
    let mut s = session();
    // A device never ends (the console waits for a key, `/dev/zero` fills memory); a folder is no file either.
    let device = if cfg!(windows) { "CON" } else { "/dev/zero" };
    for path in [device.to_string(), root().join("out").to_string_lossy().into_owned()] {
        for id in ["file.open", "file.openZip", "file.importMidi", "mixer.loadState", "browser.preview", "record.import"] {
            assert!(s.execute(id, &json!({"path": path})).is_err(), "{id} {path}");
        }
        // A sample that cannot be read is a warning, and the export of the project's data leaves it out.
        let added = run(&mut s, "file.importSample", json!({"path": path}));
        assert_eq!(added["warnings"].as_array().map(Vec::len), Some(1), "{path}: {added}");
        let copied = run(&mut s, "file.exportData", json!({"path": root().join("out/data").to_string_lossy()}));
        assert_eq!((copied["copied"].as_array().map(Vec::len), copied["missing"].as_array().map(Vec::len)), (Some(0), Some(1)), "{path}: {copied}");
        run(&mut s, "channel.remove", json!({}));
    }
}

#[test]
fn a_command_that_fails_leaves_the_selection_with_the_project() {
    let mut s = session();
    let (channels, selected) = (s.project.channels.len(), (s.pattern, s.channel, s.insert));
    // Its own copy of the MIDI file: the random runs beside this one may write over the shared seed files.
    let song = root().join("regression-song.mid");
    let bytes = seeds().into_iter().find(|(name, _)| *name == "song.mid").map(|(_, bytes)| bytes).unwrap();
    std::fs::write(&song, bytes).unwrap();
    // It adds a channel for the take and selects it, then finds the file is no audio.
    assert!(s.execute("record.import", &json!({"path": song.to_string_lossy()})).is_err());
    assert_eq!((s.project.channels.len(), (s.pattern, s.channel, s.insert)), (channels, selected));
    sound(&s).unwrap();
}

#[test]
fn deltas_and_lengths_past_every_range_are_held_not_overflowed() {
    let mut s = session();
    run(&mut s, "note.add", json!({"start": 96, "key": 60, "len": 24}));
    for huge in [1e300, -1e300, 1.8e19, -9.3e18, f64::MAX] {
        run(&mut s, "note.edit", json!({"dstart": huge, "dkey": huge, "dlen": huge, "quantize": 96}));
        run(&mut s, "note.edit", json!({"dstart": -huge, "dkey": -huge, "dlen": -huge}));
        sound(&s).unwrap();
    }
    // A song that ends at the end of time: a new automation clip is as long, and no longer.
    run(&mut s, "playlist.addClip", json!({"start": 1e300, "len": 1e300}));
    let made = run(&mut s, "automation.add", json!({"target": {"type": "tempo"}, "place": true}));
    assert_eq!(s.project.automation[made["automation"].as_u64().unwrap() as usize].end(), loopcraft_project::MAX_TICK);
    sound(&s).unwrap();
    // Nothing that moves, copies or opens up time pushes anything past it.
    run(&mut s, "marker.add", json!({"tick": 1e300}));
    for (id, p) in [
        ("playlist.insertSpace", json!({"tick": 0, "len": 1e300})),
        ("playlist.insertSilence", json!({"start": 0, "end": 1e300})),
        ("playlist.duplicateClip", json!({"clip": 0})),
        ("playlist.duplicateClips", json!({"clips": [0, 1]})),
        ("playlist.copyTime", json!({"start": 0, "end": 1e300})),
        ("playlist.pasteTime", json!({"at": 1e300})),
        ("note.duplicate", json!({"offset": 1e300})),
        ("edit.copy", json!({})),
        ("edit.paste", json!({"start": 1e300})),
        ("transport.seek", json!({"tick": 1e300})),
        ("marker.add", json!({})),
    ] {
        run(&mut s, id, p.clone());
        sound(&s).unwrap_or_else(|what| panic!("{id} {p}: {what}"));
    }
}

#[test]
fn mixer_track_renders_reject_non_object_arguments() {
    let mut s = session();
    let before = s.project.clone();
    let steps = s.history().0.len();
    for bad in [json!([]), json!("tracks"), json!(3), json!(false)] {
        assert!(matches!(s.execute("mixer.renderTracks", &bad), Err(loopcraft_engine::Error::BadParam(_))));
        assert!(s.project == before && !s.jobs.busy() && s.history().0.len() == steps);
    }
}

#[test]
fn a_render_longer_than_can_be_held_is_refused() {
    let mut s = session();
    run(&mut s, "channel.step", json!({"step": 0}));
    run(&mut s, "playlist.addClip", json!({"start": u32::MAX / 2, "len": 96}));
    // Some hundred thousand minutes of song: an error at once, not hours of rendering into memory.
    let out = root().join("out/endless.wav");
    let began = Instant::now();
    for (id, p) in
        [("file.export", json!({"path": out.to_string_lossy(), "mode": "song"})), ("file.exportStems", json!({"path": out.to_string_lossy(), "mode": "song"}))]
    {
        let refused = s.execute(id, &p).unwrap_err().to_string();
        assert!(refused.contains("more than is rendered at once"), "{id}: {refused}");
    }
    run(&mut s, "note.add", json!({"start": u32::MAX / 2, "key": 60}));
    assert!(s.execute("pattern.render", &json!({})).is_err() && s.execute("file.export", &json!({"path": out.to_string_lossy(), "mode": "pattern"})).is_err());
    assert!(began.elapsed() < Duration::from_secs(5) && !out.exists());
    // What fits still renders: the limit is the session's to set.
    run(&mut s, "note.clear", json!({}));
    run(&mut s, "channel.step", json!({"step": 0}));
    assert!(run(&mut s, "file.export", json!({"path": out.to_string_lossy(), "mode": "pattern", "sample_rate": 8000}))["frames"].as_u64().unwrap() > 8000);
    s.render_limit = 4000;
    assert!(s.execute("file.export", &json!({"path": out.to_string_lossy(), "mode": "pattern", "sample_rate": 8000})).is_err());
}

#[test]
fn what_drives_a_channel_an_effect_or_a_send_goes_or_follows_when_that_does() {
    let mut s = session();
    // A sampler channel nothing plays, driven by an automation clip and layered under another: purged, both go.
    let unused = run(&mut s, "channel.add", json!({"kind": "sampler"}));
    run(&mut s, "automation.add", json!({"target": {"type": "channel-volume", "channel": unused["id"]}, "place": true}));
    run(&mut s, "channel.layer", json!({"channel": 0, "children": [unused["channel"]]}));
    run(&mut s, "controller.link", json!({"target": {"type": "channel-pan", "channel": unused["id"]}, "cc": 7}));
    assert_eq!(run(&mut s, "tools.purgeAudioClips", json!({}))["removed"], 1);
    assert!(
        s.project.automation.is_empty() && s.project.clips.is_empty() && s.project.controllers.is_empty() && s.project.channels[0].settings.layer.is_empty()
    );
    sound(&s).unwrap();

    // A send is named by the track it goes to, so what drives one drives it whatever is done to the other.
    for to in [2, 3] {
        run(&mut s, "mixer.send", json!({"insert": 1, "to": to, "level": 0.5}));
    }
    run(&mut s, "automation.add", json!({"target": {"type": "send-level", "insert": 1, "to": 3}}));
    run(&mut s, "mixer.send", json!({"insert": 1, "to": 2, "level": 0.25}));
    assert_eq!(s.project.mixer[1].sends.iter().map(|send| send.to).collect::<Vec<_>>(), [2, 3]);
    // The first send goes: the automation stays with the second, which is now the first.
    run(&mut s, "mixer.send", json!({"insert": 1, "to": 2, "level": 0}));
    assert_eq!(driven(&s), json!({"type": "send-level", "insert": 1, "to": 3}));
    // A send named the old way, by its place, is turned away rather than taken for another.
    assert!(s.execute("automation.add", &json!({"target": {"type": "send-level", "insert": 1, "send": 0}})).is_err());
    // The track it goes to is deleted, or the track is reset: the send goes, and the automation with it.
    run(&mut s, "mixer.removeInsert", json!({"insert": 3}));
    assert!(s.project.automation.is_empty() && s.project.mixer[1].sends.is_empty());
    run(&mut s, "mixer.send", json!({"insert": 1, "to": 2, "level": 1}));
    run(&mut s, "mixer.addEffect", json!({"insert": 1, "kind": "delay"}));
    for target in [json!({"type": "send-level", "insert": 1, "to": 2}), json!({"type": "effect-mix", "insert": 1, "slot": 0})] {
        run(&mut s, "automation.add", json!({"target": target}));
    }
    run(&mut s, "mixer.reset", json!({"insert": 1}));
    assert!(s.project.automation.is_empty());
    sound(&s).unwrap();

    // A parameter that waits for a controller and is gone when one arrives is not linked.
    let gone = run(&mut s, "channel.add", json!({"kind": "pluck"}));
    run(&mut s, "controller.learn", json!({"target": {"type": "channel-volume", "channel": gone["id"]}}));
    run(&mut s, "channel.remove", json!({"channel": gone["channel"]}));
    run(&mut s, "controller.input", json!({"cc": 20, "value": 0.5}));
    assert!(s.project.controllers.is_empty());
    sound(&s).unwrap();
}

#[test]
fn a_saved_project_is_one_this_version_wrote_and_opens_without_a_word() {
    let mut s = session();
    let path = root().join("out/versioned.loopproj");
    run(&mut s, "file.save", json!({"path": path.to_string_lossy()}));
    let saved: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    assert_eq!(saved["version"], loopcraft_project::VERSION);
    assert_eq!(run(&mut s, "file.open", json!({"path": path.to_string_lossy()}))["warnings"], json!([]));
    // The recovery copy and a template are held to the same: what they needed repaired is said.
    let hostile = r#"{"version": 7, "tempo": 1e39, "channels": [{"id": 1, "insert": 900}]}"#;
    std::fs::create_dir_all(root().join("data/templates")).unwrap();
    std::fs::write(root().join("data/templates/Hostile.loopproj"), hostile).unwrap();
    run(&mut s, "file.newFromTemplate", json!({"template": "Hostile"}));
    assert_eq!((s.project.tempo, s.project.channels[0].insert, s.project.version), (130.0, 0, loopcraft_project::VERSION));
    sound(&s).unwrap();
}
