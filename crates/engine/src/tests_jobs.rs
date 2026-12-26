//! Render jobs: a job writes what the render at once writes, however it is driven; progress only
//! grows; a cancelled job leaves nothing; a bounce in the background lands as one undo step.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use loopcraft_audio::{PlayMode, render_span};
use loopcraft_project::ClipSource;
use serde_json::{Value, json};

use crate::Session;
use crate::package::RenderOptions;

/// The demo song, saved (as far as the session knows) in a folder of its own, with a loop region
/// over its second bar. Jobs are driven by `poll_jobs` alone.
fn demo(name: &str) -> (Session, PathBuf) {
    let dir = std::env::temp_dir().join(format!("loopcraft-jobs-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let mut s = Session::default();
    s.execute("file.openDemo", &json!({})).unwrap();
    s.path = Some(dir.join("song.loopproj").to_str().unwrap().to_string());
    let bar = s.project.bar_ticks();
    s.execute("transport.loop", &json!({"start": bar, "end": bar * 2})).unwrap();
    s.jobs.sliced = true;
    (s, dir)
}

fn with(mut options: Value, key: &str, value: Value) -> Value {
    options[key] = value;
    options
}

/// Every file below `dir`, by its path from there, with its bytes.
fn files(dir: &Path) -> Vec<(String, Vec<u8>)> {
    let mut found = Vec::new();
    let mut folders = vec![dir.to_path_buf()];
    while let Some(folder) = folders.pop() {
        for entry in std::fs::read_dir(folder).unwrap().map(|e| e.unwrap().path()) {
            if entry.is_dir() {
                folders.push(entry);
            } else {
                found.push((entry.strip_prefix(dir).unwrap().to_string_lossy().replace('\\', "/"), std::fs::read(&entry).unwrap()));
            }
        }
    }
    found.sort();
    found
}

/// Starts `id` in the background and carries it on to its end: the fractions `inspect` showed on
/// the way, and what `job.list` tells of it afterwards.
fn background(s: &mut Session, id: &str, params: &Value, mut between: impl FnMut(&mut Session, usize)) -> (Vec<f64>, Result<Value, String>) {
    let started = s.execute(id, &with(params.clone(), "background", json!(true))).unwrap();
    let job = started["job"].as_u64().unwrap_or_else(|| panic!("{id} did not start a job: {started}"));
    let mut seen = Vec::new();
    for round in 0..200_000 {
        let jobs = s.inspect()["jobs"].clone();
        let Some(running) = jobs.as_array().unwrap().iter().find(|j| j["id"] == job) else { break };
        assert!(running["cancellable"] == true && !running["label"].as_str().unwrap().is_empty() && !running["stage"].as_str().unwrap().is_empty());
        seen.push(running["progress"].as_f64().unwrap());
        between(s, round);
        if !s.jobs.sliced {
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        s.poll_jobs();
    }
    let list = s.execute("job.list", &json!({})).unwrap();
    let finished = list["finished"].as_array().unwrap().iter().find(|f| f["id"] == job).unwrap_or_else(|| panic!("job {job} never ended: {list}"));
    (seen, serde_json::from_value(finished["result"].clone()).unwrap())
}

#[test]
fn a_job_writes_byte_for_byte_what_the_render_at_once_writes() {
    let (mut s, dir) = demo("bytes");
    let base = json!({"sample_rate": 8000, "tail": 0.5});
    let cases = [
        ("song.wav", json!({"mode": "song"})),
        ("dither.wav", json!({"mode": "pattern", "bits": 16, "dither": true})),
        ("float.wav", json!({"mode": "loop", "bits": 32, "tail_mode": "wrap"})),
        ("cut.flac", json!({"format": "flac", "mode": "loop", "tail_mode": "cut", "bits": 16})),
        ("loud.flac", json!({"format": "flac", "mode": "pattern", "normalize": -1.0, "master_fx": false})),
        ("song.mp3", json!({"format": "mp3", "mode": "loop", "sample_rate": 32000, "bitrate": 128, "normalize": -3.0})),
        ("tracks", json!({"split": "tracks", "mode": "loop", "normalize": 0.0})),
        ("left.wav", json!({"mode": "pattern", "channels": "left", "bits": 16, "dither": true, "normalize": -1.0})),
        ("mono tracks", json!({"split": "tracks", "mode": "loop", "channels": "mono"})),
        ("channels", json!({"split": "channels", "mode": "pattern", "format": "flac", "tail_mode": "wrap"})),
    ];
    for (name, options) in cases {
        let mut params = base.clone();
        params.as_object_mut().unwrap().extend(options.as_object().unwrap().clone());
        let at = |way: &str| dir.join(way).join(name);
        let to = |way: &str| with(params.clone(), "path", json!(at(way).to_str().unwrap()));
        for way in ["once", "sliced", "threaded"] {
            std::fs::create_dir_all(dir.join(way)).unwrap();
        }
        let once = s.execute("file.export", &to("once")).unwrap();
        // The render the command made before there were jobs: the range in one go, shaped and encoded.
        if at("once").is_file() {
            let o: RenderOptions = serde_json::from_value(params.clone()).unwrap();
            let project = if o.master_fx { (*s.project).clone() } else { loopcraft_project::Project { mixer: unmastered(&s), ..(*s.project).clone() } };
            let (mode, span) = match params["mode"].as_str() {
                Some("song") => (PlayMode::Song, None),
                Some("loop") => (PlayMode::Song, s.loop_range),
                _ => (PlayMode::Pattern(s.pattern), None),
            };
            let tail = if params["tail_mode"] == "cut" { 0.0 } else { 0.5 };
            let (audio, body) = render_span(Arc::new(project), s.bank(), o.sample_rate, mode, span, tail);
            assert!(std::fs::read(at("once")).unwrap() == o.encode(o.shape(audio, body), &[]).unwrap(), "{name}: the command no longer writes what it did");
        }
        let (seen, sliced) = background(&mut s, "file.export", &to("sliced"), |_, _| {});
        assert!(seen.len() > 2 && seen.windows(2).all(|pair| pair[0] <= pair[1]) && seen.last() == Some(&1.0), "{name}: progress {seen:?}");
        s.jobs.sliced = false;
        let (_, threaded) = background(&mut s, "file.export", &to("threaded"), |_, _| {});
        s.jobs.sliced = true;
        // The results name their own files and are otherwise the same.
        let said = |result: Value, way: &str| result.to_string().replace(&json!(dir.join(way).to_str().unwrap()).to_string().replace('"', ""), "");
        assert_eq!((said(sliced.unwrap(), "sliced"), said(threaded.unwrap(), "threaded")), (said(once.clone(), "once"), said(once, "once")), "{name}");
        let made = files(&dir.join("once"));
        assert!(!made.is_empty() && made.iter().all(|(file, bytes)| !file.ends_with(".tmp") && bytes.len() > 100), "{name}");
        assert!(made == files(&dir.join("sliced")) && made == files(&dir.join("threaded")), "{name}: the files differ");
        for way in ["once", "sliced", "threaded"] {
            std::fs::remove_dir_all(dir.join(way)).unwrap();
        }
    }
    std::fs::remove_dir_all(&dir).unwrap();
}

/// The session's mixer with nothing on the master.
fn unmastered(s: &Session) -> Vec<loopcraft_project::Insert> {
    let mut mixer = s.project.mixer.clone();
    mixer[0].effects.clear();
    mixer
}

#[test]
fn a_cancelled_job_leaves_no_file_and_no_change() {
    let (mut s, dir) = demo("cancel");
    let at = |name: &str| dir.join(name).to_str().unwrap().to_string();
    let before = s.project.clone();
    // A file that is there already stays as it is until the job is done, and when it is cancelled.
    std::fs::write(at("song.wav"), b"earlier").unwrap();
    for (id, params) in [
        ("file.export", json!({"path": at("song.wav"), "sample_rate": 8000})),
        ("file.exportStems", json!({"path": at("stems"), "sample_rate": 8000})),
        ("pattern.render", json!({})),
        ("playlist.consolidate", json!({"clips": [0]})),
    ] {
        let job = s.execute(id, &with(params, "background", json!(true))).unwrap()["job"].as_u64().unwrap();
        // Under way: the stems until the first of them is written, under another name.
        (0..2).for_each(|_| s.poll_jobs());
        while id == "file.exportStems" && files(&dir).len() == 1 {
            s.poll_jobs();
        }
        assert_eq!(s.inspect()["jobs"][0]["id"], job, "{id} is still at it");
        assert_eq!(s.execute("job.cancel", &json!({"id": job})).unwrap(), json!({"cancelled": [job]}));
        (0..50).for_each(|_| s.poll_jobs());
        assert!(s.jobs().is_empty() && s.jobs.finished.is_empty() && Arc::ptr_eq(&before, &s.project) && !s.can_undo(), "{id}");
        assert_eq!(files(&dir), [("song.wav".to_string(), b"earlier".to_vec())], "{id}");
        assert!(!dir.join("stems").exists());
    }
    assert!(s.execute("job.cancel", &json!({"id": 99})).is_err() && s.execute("job.cancel", &json!({"id": "all"})).is_err());

    // On a worker: the session that ends stops its jobs and waits until they have tidied up.
    s.jobs.sliced = false;
    s.execute("file.exportMp3", &json!({"path": at("long.mp3"), "background": true})).unwrap();
    s.execute("file.export", &json!({"path": at("stems"), "split": "tracks", "background": true})).unwrap();
    assert_eq!(s.inspect()["jobs"].as_array().unwrap().len(), 2);
    drop(s);
    assert_eq!(files(&dir).len(), 1);
    assert!(!dir.join("stems").exists());

    // A job that fails leaves nothing either, and says why.
    let (mut s, _) = (demo("cancel-2").0, std::fs::remove_dir_all(std::env::temp_dir().join(format!("loopcraft-jobs-cancel-2-{}", std::process::id()))));
    let (_, failed) =
        background(&mut s, "file.export", &json!({"path": dir.join("no such folder").join("a.wav").to_str().unwrap(), "sample_rate": 8000}), |_, _| {});
    assert!(failed.unwrap_err().contains("a.wav") && files(&dir).len() == 1);
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn a_job_renders_the_project_as_it_was_when_it_began() {
    let (mut s, dir) = demo("snapshot");
    let export = |name: &str| json!({"path": dir.join(name).to_str().unwrap(), "sample_rate": 8000, "tail": 0.5});
    s.execute("file.export", &export("before.wav")).unwrap();
    let (seen, result) = background(&mut s, "file.export", &export("during.wav"), |s, round| {
        if round == 1 {
            s.execute("transport.tempo", &json!({"bpm": 60})).unwrap();
            s.execute("channel.set", &json!({"channel": 0, "muted": true})).unwrap();
        }
    });
    assert!(seen.len() > 3 && result.is_ok());
    s.execute("file.export", &export("after.wav")).unwrap();
    let read = |name: &str| std::fs::read(dir.join(name)).unwrap();
    assert!(read("before.wav") == read("during.wav") && read("before.wav") != read("after.wav"));
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn a_pattern_rendered_in_the_background_is_placed_when_it_is_done() {
    let (mut s, dir) = demo("render");
    let (clips, steps) = (s.project.clips.len(), s.history().0.len());
    let once = s.execute("pattern.render", &json!({"sample_rate": 8000, "tail": 0.2, "tick": 96})).unwrap();
    s.execute("edit.undo", &json!({})).unwrap();
    let (_, placed) = background(&mut s, "pattern.render", &json!({"sample_rate": 8000, "tail": 0.2, "tick": 96}), |s, _| {
        assert_eq!(s.project.clips.len(), clips, "nothing is placed before the render is done");
    });
    let placed = placed.unwrap();
    assert_eq!((s.project.clips.len(), s.history().0.len(), s.history().0.last()), (clips + 1, steps + 1, Some(&"Render as audio clip")));
    let read = |out: &Value| std::fs::read(out["path"].as_str().unwrap()).unwrap();
    assert!(placed["path"] != once["path"] && read(&placed) == read(&once), "the same audio, in a file of its own");
    s.execute("edit.undo", &json!({})).unwrap();
    assert_eq!(s.project.clips.len(), clips);

    // The project is closed under a bounce: its audio has nowhere to go, so the job goes too.
    s.execute("pattern.render", &json!({"sample_rate": 8000, "background": true})).unwrap();
    s.execute("file.export", &json!({"path": dir.join("kept.wav").to_str().unwrap(), "sample_rate": 8000, "background": true})).unwrap();
    s.execute("file.new", &json!({})).unwrap();
    let left: Vec<String> = s.jobs().into_iter().map(|job| job.label).collect();
    assert_eq!(left, ["Export kept.wav"], "an export has its own copy of the project and carries on");
    while !s.jobs().is_empty() {
        s.poll_jobs();
    }
    assert!(dir.join("kept.wav").is_file() && s.project.clips.is_empty());
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn a_pattern_renders_with_or_without_the_master_effects() {
    let dir = std::env::temp_dir().join(format!("loopcraft-jobs-master-fx-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let mut s = Session { path: Some(dir.join("song.loopproj").to_str().unwrap().to_string()), ..Session::default() };
    s.jobs.sliced = true;
    // A kick through a delay on its mixer track and a reverb on the master, twice in the playlist.
    s.execute("channel.step", &json!({"channel": 0, "step": 0})).unwrap();
    s.execute("mixer.addEffect", &json!({"insert": 1, "kind": "delay"})).unwrap();
    s.execute("mixer.addEffect", &json!({"insert": 0, "kind": "reverb"})).unwrap();
    for start in [0, 768] {
        s.execute("playlist.addClip", &json!({"start": start})).unwrap();
    }
    // Even an identical clone owns different clips.
    s.execute("pattern.clone", &json!({})).unwrap();
    s.execute("pattern.set", &json!({"name": s.project.patterns[0].name})).unwrap();
    assert_eq!(s.project.patterns[0], s.project.patterns[1]);
    s.execute("playlist.addClip", &json!({"start": 1536, "pattern": 1})).unwrap();
    s.pattern = 0;
    let (before, steps) = (s.project.clone(), s.history().0.len());
    let error = s.execute("pattern.renderAndReplace", &json!({"master_fx": 2})).unwrap_err();
    assert!(matches!(error, crate::Error::BadParam(message) if message.contains("master_fx")));
    // The pattern as it sounds through the mixer with what `keep` leaves of the effects.
    let heard = |keep: &dyn Fn(usize) -> bool| {
        let mut project = (*before).clone();
        project.mixer.iter_mut().enumerate().filter(|(i, _)| !keep(*i)).for_each(|(_, insert)| insert.effects.clear());
        loopcraft_audio::render_offline(Arc::new(project), s.bank(), 8000, PlayMode::Pattern(0), 1.0).channels
    };
    let (full, unmastered, dry) = (heard(&|_| true), heard(&|i| i != 0), heard(&|_| false));
    let apart = |a: &[Vec<f32>], b: &[Vec<f32>]| a[0].iter().zip(&b[0]).map(|(x, y)| (x - y).abs()).fold(0.0, f32::max);
    assert!(apart(&unmastered, &dry) > 1e-3 && apart(&full, &unmastered) > 1e-3, "the delay and the reverb are each audible");

    // What the WAV file at `path` holds, as written (24 bits).
    let written = |path: &str| loopcraft_audiofile::decode(std::fs::read(path).unwrap(), Some("wav")).unwrap().channels;
    let near = |a: &[Vec<f32>], b: &[Vec<f32>]| a[0].len() == b[0].len() && apart(a, b) < 1e-5;

    for (master_fx, expected, other) in [(false, &unmastered, &full), (true, &full, &unmastered)] {
        let params = json!({"sample_rate": 8000, "tail": 1, "master_fx": master_fx});
        let once = s.execute("pattern.renderAndReplace", &params).unwrap();
        let path = once["path"].as_str().unwrap();
        let wav = written(path);
        assert!(near(&wav, expected) && apart(&wav, other) > 1e-3 && apart(&wav, &dry) > 1e-3, "master_fx {master_fx}: the file has the right effects");
        let id = s.project.channels.last().unwrap().id;
        let placed: Vec<_> = s.project.clips.iter().map(|c| (c.start, c.source.clone())).collect();
        let audio = ClipSource::Audio { channel: id };
        assert_eq!(placed, [(0, audio.clone()), (768, audio), (1536, ClipSource::Pattern { index: 1 })], "both clips stay where they were");
        assert!(s.project.mixer == before.mixer && s.history().0.len() == steps + 1, "the live mixer is untouched; one undo step");
        s.execute("edit.undo", &json!({})).unwrap();
        assert_eq!(*s.project, *before);

        // In the background, with the pattern moved below the other, the other selected and the
        // other choice made before it ends: the same audio to the byte, in place of the pattern
        // it began with, and the latest choice kept.
        let mut moved = before.clone();
        let (_, done) = background(&mut s, "pattern.renderAndReplace", &params, |s, round| {
            if round == 0 {
                s.execute("pattern.moveDown", &json!({"pattern": 0})).unwrap();
                moved = s.project.clone();
                s.pattern = 0;
                s.view.composer.bypass_master = master_fx;
            }
        });
        let done = done.unwrap();
        assert!(done["replaced"] == 2 && std::fs::read(path).unwrap() == std::fs::read(done["path"].as_str().unwrap()).unwrap(), "master_fx {master_fx}");
        let id = s.project.channels.last().unwrap().id;
        let placed: Vec<_> = s.project.clips.iter().map(|c| (c.start, c.source.clone())).collect();
        let audio = ClipSource::Audio { channel: id };
        assert_eq!(placed, [(0, audio.clone()), (768, audio), (1536, ClipSource::Pattern { index: 0 })]);
        assert_eq!(s.view.composer.bypass_master, master_fx, "the choice made while it rendered");
        s.execute("edit.undo", &json!({})).unwrap();
        assert_eq!(s.project, moved, "one undo restores the original clips in the moved order");
        s.execute("edit.undo", &json!({})).unwrap();
        assert_eq!(*s.project, *before);
        s.pattern = 0;
    }

    // Undoing a move of the clone's clip while rendering leaves the original eligible.
    // Redoing a swap of the identical patterns must carry the target to its new place.
    for redo_swap in [false, true] {
        let (history, original) = if redo_swap {
            s.execute("pattern.moveDown", &json!({"pattern": 0})).unwrap();
            s.execute("edit.undo", &json!({})).unwrap();
            ("edit.redo", 1)
        } else {
            s.execute("playlist.moveClips", &json!({"clips": [2], "dstart": 96})).unwrap();
            ("edit.undo", 0)
        };
        let mut restored = before.clone();
        let (_, done) = background(&mut s, "pattern.renderAndReplace", &json!({"pattern": 0, "sample_rate": 8000}), |s, round| {
            if round == 0 {
                s.execute(history, &json!({})).unwrap();
                restored = s.project.clone();
            }
        });
        assert_eq!(done.unwrap()["replaced"], 2);
        let audio = ClipSource::Audio { channel: s.project.channels.last().unwrap().id };
        let placed: Vec<_> = s.project.clips.iter().map(|c| (c.start, c.source.clone())).collect();
        assert_eq!(placed, [(0, audio.clone()), (768, audio), (1536, ClipSource::Pattern { index: 1 - original })]);
        s.execute("edit.undo", &json!({})).unwrap();
        assert_eq!(s.project, restored);
        if redo_swap {
            s.execute("edit.undo", &json!({})).unwrap();
        }
        assert_eq!(s.project, before);
        s.pattern = 0;
    }

    let quick = json!({"sample_rate": 8000, "tail": 1});
    let ended = s.jobs.ended;
    s.execute("pattern.setRenderMasterFx", &json!({"master_fx": true})).unwrap();
    let error = s.execute("pattern.render", &json!({"master_fx": false, "background": "yes"})).unwrap_err();
    assert!(matches!(error, crate::Error::BadParam(message) if message.contains("background")));
    for (on, expected) in [(true, &full), (false, &unmastered)] {
        if !on {
            s.execute("pattern.setRenderMasterFx", &json!({"master_fx": false})).unwrap();
        }
        assert!(!s.jobs.busy() && s.jobs.ended == ended && s.project == before);
        let out = s.execute("pattern.quickRender", &quick).unwrap();
        assert!(near(&written(out["path"].as_str().unwrap()), expected));
        s.execute("edit.undo", &json!({})).unwrap();
    }

    // The last choice is kept when the windows are docked again or all closed, and a quick render keeps to it.
    for closing in ["view.arrange", "view.closeAll"] {
        s.execute("pattern.render", &json!({"sample_rate": 8000, "tail": 1, "master_fx": false})).unwrap();
        s.execute(closing, &json!({})).unwrap();
        let quick = s.execute("pattern.quickRender", &json!({"sample_rate": 8000, "tail": 1})).unwrap();
        assert!(s.view.composer.bypass_master && near(&written(quick["path"].as_str().unwrap()), &unmastered), "{closing}");
        s.execute("pattern.quickRender", &json!({"sample_rate": 8000, "tail": 1, "master_fx": true})).unwrap();
    }

    // A pattern changed while it renders is no longer what the audio is of: its clips stay.
    let (start, steps) = (s.project.clone(), s.history().0.len());
    let (_, done) = background(&mut s, "pattern.renderAndReplace", &json!({"sample_rate": 8000, "tail": 1}), |s, round| {
        if round == 0 {
            s.execute("channel.step", &json!({"channel": 0, "pattern": 0, "step": 8})).unwrap();
        }
    });
    let done = done.unwrap();
    assert!(done["replaced"] == 0 && done["warning"].is_string() && std::path::Path::new(done["path"].as_str().unwrap()).exists(), "{done}");
    assert!(s.project.clips == start.clips && s.history().0.len() == steps + 1, "only the step was added");

    // Deleting the original leaves its identical clone at the saved index.
    s.execute("edit.undo", &json!({})).unwrap();
    let mut remaining = start.clone();
    let (_, done) = background(&mut s, "pattern.renderAndReplace", &json!({"pattern": 0, "sample_rate": 8000}), |s, round| {
        if round == 0 {
            s.execute("pattern.remove", &json!({"pattern": 0})).unwrap();
            remaining = s.project.clone();
        }
    });
    let done = done.unwrap();
    assert!(done["replaced"] == 0 && done["warning"].is_string() && std::path::Path::new(done["path"].as_str().unwrap()).is_file());
    assert_eq!(s.project, remaining);

    // Parameters that are no object are turned away, the project untouched.
    let start = s.project.clone();
    for id in ["pattern.quickRender", "pattern.render", "pattern.renderAndReplace"] {
        for bad in [json!([1]), json!(3), json!("x")] {
            assert!(s.execute(id, &bad).is_err(), "{id} {bad}");
        }
    }
    assert_eq!(*s.project, *start);
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn clips_are_consolidated_to_one_audio_clip() {
    let (mut s, dir) = demo("consolidate");
    let before = s.project.clone();
    let track = before.clips[0].track;
    let on_track: Vec<usize> =
        (0..before.clips.len()).filter(|i| before.clips[*i].track == track && !matches!(before.clips[*i].source, ClipSource::Automation { .. })).collect();
    let (start, end) = (on_track.iter().map(|i| before.clips[*i].start).min().unwrap(), on_track.iter().map(|i| before.clips[*i].end()).max().unwrap());
    assert!(on_track.len() > 1, "the demo has a track with several clips");

    let out = s.execute("playlist.consolidate", &json!({"track": track, "start": start, "end": end, "sample_rate": 8000})).unwrap();
    assert_eq!((out["replaced"].as_u64(), s.project.clips.len()), (Some(on_track.len() as u64), before.clips.len() - on_track.len() + 1));
    let clip = s.project.clips.last().unwrap();
    let channel = s.project.channels.last().unwrap();
    assert_eq!((clip.track, clip.start, clip.len, &clip.source), (track, start, end - start, &ClipSource::Audio { channel: channel.id }));
    assert!(out["path"].as_str().unwrap().ends_with("Consolidated 1.wav") && channel.plugin.sample == out["path"].as_str().unwrap() && channel.insert == 0);
    let audio = s.sample(&channel.plugin.sample).unwrap();
    let seconds = loopcraft_audio::song_secs(&before, f64::from(end)) - loopcraft_audio::song_secs(&before, f64::from(start));
    assert!(audio.peak() > 0.05 && (audio.frames() as f64 - seconds * 8000.0).abs() < 2.0, "the span to the frame, with no tail");
    s.execute("edit.undo", &json!({})).unwrap();
    assert!(*s.project == *before && Path::new(out["path"].as_str().unwrap()).is_file(), "one undo step; the audio stays on disk");

    // In the background, by clip: the clips go when the render is done.
    let (_, done) = background(&mut s, "playlist.consolidate", &json!({"clips": on_track, "sample_rate": 8000, "effects": false}), |s, _| {
        assert!(*s.project == *before);
    });
    let done = done.unwrap();
    assert_eq!((done["replaced"].as_u64(), s.project.clips.len()), (Some(on_track.len() as u64), before.clips.len() - on_track.len() + 1));
    s.execute("edit.undo", &json!({})).unwrap();

    // One of them is moved while they render: the audio is kept and the playlist left alone.
    let (_, kept) = background(&mut s, "playlist.consolidate", &json!({"clips": on_track, "sample_rate": 8000}), |s, round| {
        if round == 0 {
            s.execute("playlist.moveClips", &json!({"clips": [on_track[0]], "dstart": 96})).unwrap();
        }
    });
    let (kept, moved) = (kept.unwrap(), s.project.clone());
    assert!(
        kept["replaced"] == 0 && kept["warning"].as_str().unwrap().contains("left as it is") && Path::new(kept["path"].as_str().unwrap()).is_file(),
        "{kept}"
    );
    assert!(moved.clips.len() == before.clips.len() && s.history().0.last() == Some(&"Move clips"));

    // What cannot be consolidated is an error that changes nothing and writes nothing.
    let written = files(&dir).len();
    for bad in
        [json!({}), json!({"clips": []}), json!({"clips": [9999]}), json!({"track": track, "start": 5, "end": 5}), json!({"track": 400, "start": 0, "end": 96})]
    {
        assert!(s.execute("playlist.consolidate", &bad).is_err(), "{bad}");
    }
    assert!(Arc::ptr_eq(&moved, &s.project) && files(&dir).len() == written);
    std::fs::remove_dir_all(&dir).unwrap();
}
