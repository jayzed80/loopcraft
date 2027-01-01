//! The files that commands read and write, held to an agent's folders ([`Session::hold_to`]).

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use craft_mcp::roots::Roots;
use loopcraft_dsp::AudioBuffer;
use serde_json::{Value, json};

use crate::{Session, autosave};

/// Every file in `dir`, with what is in it.
fn contents(dir: &Path) -> Vec<(PathBuf, Vec<u8>)> {
    let paths = std::fs::read_dir(dir).unwrap().map(|file| file.unwrap().path()).filter(|path| path.exists());
    let mut files: Vec<_> = paths.flat_map(|path| if path.is_dir() { contents(&path) } else { vec![(path.clone(), std::fs::read(path).unwrap())] }).collect();
    files.sort();
    files
}

fn run(s: &mut Session, id: &str, p: Value) -> Value {
    s.execute(id, &p).unwrap_or_else(|e| panic!("{id} {p}: {e}"))
}

/// A sampler that a pattern on the first playlist track plays, saved in `dir`. Its sample is open in
/// the audio editor, with a marker and an edit that is not applied.
fn session(dir: &Path) -> Session {
    let mut s = Session::default();
    s.jobs.sliced = true;
    let sample = dir.join("pad.wav");
    let audio = AudioBuffer { sample_rate: 8000, channels: vec![(0..4000).map(|i| (i as f32 * 0.05).sin() * 0.5).collect()] };
    std::fs::write(&sample, loopcraft_audiofile::encode_wav(&audio, loopcraft_audiofile::WavFormat::Pcm24)).unwrap();
    let channel = run(&mut s, "channel.add", json!({"kind": "sampler", "sample": sample}))["channel"].clone();
    run(&mut s, "note.add", json!({"channel": channel, "key": 60, "start": 0, "len": 96}));
    run(&mut s, "playlist.addClip", json!({"pattern": 0, "track": 0, "start": 0}));
    run(&mut s, "file.save", json!({"path": dir.join("song.loopproj")}));
    run(&mut s, "file.exportZip", json!({"path": dir.join("song.zip")}));
    run(&mut s, "preset.save", json!({"channel": channel, "name": "Mine"}));
    run(&mut s, "audio.edit", json!({"channel": channel}));
    run(&mut s, "audio.op", json!({"op": "reverse"}));
    run(&mut s, "audio.marker", json!({"at": 2000}));
    run(&mut s, "script.record", json!({}));
    s
}

/// Runs `id`, to its end where it goes on in the background.
fn finish(s: &mut Session, id: &str, p: Value) {
    run(s, id, p);
    while s.jobs.busy() {
        s.poll_jobs();
    }
    assert!(s.jobs.finished.iter().all(|ended| ended.result.is_ok()), "{id}: {:?}", s.jobs.finished);
}

/// Every command that writes a file, with parameters for one in the folder `outside`.
fn writers(outside: &Path) -> Vec<(&'static str, Value)> {
    let at = |name: &str| json!({"path": outside.join(name)});
    let in_background = json!({"background": true});
    vec![
        ("file.save", json!({})),
        ("file.save", at("new.loopproj")),
        ("file.saveAs", at("new.loopproj")),
        ("file.saveNewVersion", json!({})),
        ("file.saveAsTemplate", json!({"name": "Mine"})),
        ("file.export", at("new.wav")),
        ("file.export", json!({"path": outside.join("new.wav"), "background": true})),
        ("file.export", json!({"path": outside.join("stems"), "split": "channels"})),
        ("file.export", at("new.mid")),
        ("file.exportFlac", at("new.flac")),
        ("file.exportMp3", at("new.mp3")),
        ("file.exportOgg", at("new.ogg")),
        ("file.exportStems", at("stems")),
        ("file.exportMidi", at("new.mid")),
        ("file.exportZip", at("new.zip")),
        ("file.exportData", at("data")),
        ("file.openZip", at("song.zip")),
        ("file.open", at("song.zip")),
        ("channel.saveState", at("new.loopchan")),
        ("mixer.saveState", at("new.loopmix")),
        ("preset.save", json!({"name": "Other"})),
        ("preset.rename", json!({"kind": "sampler", "from": "Mine", "name": "Other"})),
        ("preset.delete", json!({"kind": "sampler", "name": "Mine"})),
        ("script.save", json!({"name": "Mine", "text": "transport.play"})),
        ("script.stop", json!({"name": "Mine"})),
        ("audio.batch", json!({"folder": outside, "out": outside.join("processed"), "ops": ["normalize"]})),
        ("audio.commit", json!({})),
        ("audio.apply", json!({"op": "reverse"})),
        ("audio.edit", json!({"open": false})),
        ("audio.toPlaylist", json!({})),
        ("audio.markersToPads", json!({})),
        ("audio.markersToSlicer", json!({})),
        ("pattern.quickRender", json!({})),
        ("pattern.render", in_background.clone()),
        ("pattern.renderAndReplace", json!({})),
        ("playlist.consolidate", json!({"clips": [0]})),
        ("playlist.consolidate", json!({"clips": [0], "background": true})),
        ("playlist.freezeTrack", json!({"track": 0})),
        ("mixer.renderTracks", json!({"inserts": [0]})),
        ("mixer.renderTracks", json!({"inserts": [0], "background": true})),
    ]
}

#[test]
fn commands_write_only_in_the_write_roots() {
    let dir = autosave::data_dir().unwrap();
    let (inside, outside) = (dir.join("inside"), dir.join("outside"));
    for (command, params) in writers(&outside) {
        for held in [true, false] {
            std::fs::create_dir_all(&inside).unwrap();
            std::fs::create_dir_all(&outside).unwrap();
            let mut s = session(&outside);
            let (before, project) = (contents(&dir), s.project.clone());
            s.hold_to(held.then(|| Roots::new(std::slice::from_ref(&dir), std::slice::from_ref(&inside)).unwrap()));
            if held {
                // At once, also what would go on in the background.
                let refused = s.execute(command, &params).unwrap_err().to_string();
                assert!(refused.contains("outside the write root"), "{command} {params}: {refused}");
                assert!(contents(&dir) == before && s.project == project, "{command} {params}");
            } else {
                finish(&mut s, command, params.clone());
                assert!(contents(&dir) != before, "{command} {params}");
            }
            drop(s);
            std::fs::remove_dir_all(&dir).unwrap();
        }
    }
}

/// Every folder in `dir`.
fn folders(dir: &Path) -> Vec<PathBuf> {
    let inside = std::fs::read_dir(dir).unwrap().map(|file| file.unwrap().path()).filter(|path| path.is_dir());
    inside.flat_map(|folder| [vec![folder.clone()], folders(&folder)].concat()).collect()
}

/// Runs every command there is, each on a [`session`] of its own in `folder`, that `prepare` makes
/// ready. Each of `ways` has parameters for all commands: one takes those it knows. Answers the
/// commands for which what `look` answers was another afterwards.
fn commands_that_change<T: PartialEq>(folder: &Path, ways: &[Value], prepare: impl Fn(&mut Session), look: impl Fn() -> T) -> BTreeSet<&'static str> {
    let mut found = BTreeSet::new();
    for command in crate::COMMANDS.iter().map(|command| command.id) {
        for params in ways {
            std::fs::create_dir_all(folder).unwrap();
            let mut s = session(folder);
            prepare(&mut s);
            let before = look();
            let _ = s.execute(command, params);
            while s.jobs.busy() {
                s.poll_jobs();
            }
            if look() != before {
                found.insert(command);
            }
            drop(s);
            std::fs::remove_dir_all(autosave::data_dir().unwrap()).unwrap();
        }
    }
    found
}

/// Parameters that name `path` in each way a command takes a file or a folder to write.
fn naming(path: &Path) -> Value {
    json!({
        "path": path, "folder": path.parent(), "out": path, "name": "Other", "from": "Mine", "kind": "sampler", "text": "transport.play",
        "ops": ["normalize"], "op": "reverse", "open": false, "inserts": [0], "clips": [0], "track": 0,
    })
}

/// One that writes with parameters as these has to have a row in [`writers`].
#[test]
fn every_command_that_writes_is_held_to_the_write_roots() {
    let dir = autosave::data_dir().unwrap();
    let (inside, outside) = (dir.join("inside"), dir.join("outside"));
    let ways = [json!({}), naming(&outside.join("new")), naming(&outside.join("song.zip")), json!({"kind": "sampler", "name": "Mine"})];
    // (Its preferences, library and backups LoopCraft writes whoever runs a command.)
    let kept = |file: &Path| ["prefs.json", "library.json", "backups"].iter().any(|own| file.starts_with(dir.join(own)));
    let look = || {
        let files: Vec<_> = contents(&dir).into_iter().filter(|(file, _)| !kept(file)).collect();
        let folders: BTreeSet<_> = folders(&dir).into_iter().filter(|folder| !kept(folder)).collect();
        (files, folders)
    };
    let hold = |s: &mut Session| {
        std::fs::create_dir_all(&inside).unwrap();
        s.hold_to(Some(Roots::new(std::slice::from_ref(&dir), std::slice::from_ref(&inside)).unwrap()));
    };
    assert_eq!(commands_that_change(&outside, &ways, hold, look), BTreeSet::new());
    assert_eq!(commands_that_change(&outside, &ways, |_| {}, look), writers(&outside).into_iter().map(|(command, _)| command).collect());
}

/// Whose session it is, and whatever folders are granted.
#[test]
fn no_command_writes_over_a_recovery_copy() {
    let dir = autosave::data_dir().unwrap();
    for (name, kept) in [("autosave-0123456789abcdef0123456789abcdef.loopproj", true), ("autosave.loopproj", true), ("song.loopproj", false)] {
        for held in [true, false] {
            let file = dir.join(name);
            let prepare = |s: &mut Session| {
                std::fs::write(&file, "of another session").unwrap();
                s.hold_to(held.then(|| Roots::new(std::slice::from_ref(&dir), std::slice::from_ref(&dir)).unwrap()));
            };
            let changed = commands_that_change(&dir.join("songs"), &[naming(&file)], prepare, || std::fs::read(&file).ok());
            let others: &[_] = if kept { &[] } else { &["file.save", "file.saveAs", "file.export", "file.exportMidi", "file.exportZip", "channel.saveState"] };
            assert!(changed.is_empty() == kept && others.iter().all(|command| changed.contains(command)), "{name}, held: {held}: {changed:?}");
        }
    }
}

/// Each reads a file it is given, or one it finds by a name.
#[test]
fn commands_read_only_in_the_read_roots() {
    let dir = autosave::data_dir().unwrap();
    let (inside, outside) = (dir.join("inside"), dir.join("outside"));
    let at = |name: &str| json!({"path": outside.join(name)});
    let commands = [
        ("file.open", at("song.loopproj")),
        ("file.open", at("song.zip")),
        ("file.openZip", at("song.zip")),
        ("file.newFromTemplate", json!({"template": "Mine"})),
        ("file.newFromTemplate", json!({"template": "Mine", "own": true})),
        ("file.midiInfo", at("song.mid")),
        ("file.importMidi", at("song.mid")),
        ("view.midiImport", at("song.mid")),
        ("channel.loadState", at("pad.loopchan")),
        ("mixer.loadState", at("pad.loopmix")),
        ("preset.apply", json!({"name": "Mine"})),
        ("pads.fromFolder", json!({"path": outside, "channel": 1})),
        ("browser.list", json!({"path": outside})),
        ("browser.addFolder", json!({"path": outside})),
        ("browser.favorite", at("pad.wav")),
        ("browser.preview", at("pad.wav")),
        ("browser.preview", at("song.mid")),
        ("script.run", at("one.loopscript")),
        ("script.check", at("one.loopscript")),
        ("audio.batch", json!({"folder": outside, "out": inside.join("processed"), "ops": ["normalize"]})),
    ];
    for (command, params) in commands {
        for held in [true, false] {
            std::fs::create_dir_all(&inside).unwrap();
            std::fs::create_dir_all(&outside).unwrap();
            let mut s = session(&outside);
            for (command, name) in [("file.exportMidi", "song.mid"), ("channel.saveState", "pad.loopchan"), ("mixer.saveState", "pad.loopmix")] {
                run(&mut s, command, at(name));
            }
            run(&mut s, "file.saveAsTemplate", json!({"name": "Mine"}));
            std::fs::write(outside.join("one.loopscript"), "transport.stop").unwrap();
            let pads = run(&mut s, "channel.add", json!({"kind": "drum-pads"}))["channel"].clone();
            run(&mut s, "channel.select", json!({"channel": pads.as_u64().unwrap() - 1}));
            let mut params = params.clone();
            if command == "pads.fromFolder" {
                params["channel"] = pads;
            }
            let (before, project) = (contents(&dir), s.project.clone());
            // (What may be written is not to be read for that.)
            s.hold_to(held.then(|| Roots::new(std::slice::from_ref(&inside), &[inside.clone(), outside.clone()]).unwrap()));
            if held {
                let refused = s.execute(command, &params).unwrap_err().to_string();
                assert!(refused.contains("outside the read root"), "{command} {params}: {refused}");
                assert!(contents(&dir) == before && s.project == project, "{command} {params}");
            } else {
                finish(&mut s, command, params.clone());
            }
            drop(s);
            std::fs::remove_dir_all(&dir).unwrap();
        }
    }
}

fn wav(level: f32) -> Vec<u8> {
    let audio = AudioBuffer { sample_rate: 8000, channels: vec![vec![level; 800]] };
    loopcraft_audiofile::encode_wav(&audio, loopcraft_audiofile::WavFormat::Pcm24)
}

/// Who opened the project that an agent's commands work on.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Opened {
    User,
    /// The agent, in a session that has not read its files.
    Agent,
    /// The agent, where the user had it open before: its files are loaded.
    Again,
}

/// A project may name files anywhere: samples, a SoundFont, an impulse response. They are read, and
/// go into what a command writes, from the agent's folders only, also where the user has them open.
#[test]
fn files_that_a_project_names_are_held_to_the_grants() {
    let dir = autosave::data_dir().unwrap();
    let [read, write, other] = ["read", "write", "other"].map(|name| dir.join(name));
    // What an agent's edits and takes are, in its write root, it may use while they are loaded.
    for (held, opened, used) in
        [(true, Opened::User, 4), (true, Opened::Agent, 2), (true, Opened::Again, 4), (false, Opened::User, 6), (false, Opened::Agent, 6)]
    {
        let case = format!("held: {held}, opened: {opened:?}");
        let mut s = Session::default();
        let mut files = Vec::new();
        for (level, folder) in [(0.1, &read), (0.2, &write), (0.3, &other)] {
            std::fs::create_dir_all(folder).unwrap();
            let [sample, impulse] = ["sample", "impulse"].map(|name| folder.join(format!("{name} {level}.wav")));
            for file in [&sample, &impulse] {
                std::fs::write(file, wav(level)).unwrap();
                files.push(file.clone());
            }
            run(&mut s, "channel.add", json!({"kind": "sampler", "sample": sample}));
            let slot = run(&mut s, "mixer.addEffect", json!({"insert": 1, "kind": "convolution"}))["slot"].clone();
            run(&mut s, "mixer.effect", json!({"insert": 1, "slot": slot, "sample": impulse}));
        }
        let song = json!({"path": read.join("song.loopproj")});
        run(&mut s, "file.save", song.clone());
        if opened == Opened::Agent {
            s = Session::default();
        }
        let roots = held.then(|| Roots::new(std::slice::from_ref(&read), std::slice::from_ref(&write)).unwrap());
        s.hold_to(roots.clone());
        let loaded = |s: &Session| files.iter().filter(|file| s.sample(file.to_str().unwrap()).is_some()).count();
        if opened != Opened::User {
            let answer = run(&mut s, "file.open", song.clone());
            assert_eq!(answer["warnings"].to_string().matches("outside the read root").count(), 6 - used, "{case}: {answer}");
            assert_eq!(loaded(&s), used, "{case}");
        }
        let copied = run(&mut s, "file.exportData", json!({"path": write.join("data")}));
        assert_eq!((copied["copied"].as_array().unwrap().len(), copied["missing"].as_array().unwrap().len()), (used, 6 - used), "{case}: {copied}");
        let zipped = run(&mut s, "file.exportZip", json!({"path": write.join("song.zip")}));
        assert_eq!(zipped["warnings"].to_string().matches("outside the read root").count(), 6 - used, "{case}: {zipped}");
        assert_eq!(zipped["samples"], used, "{case}");
        // What is loaded next, for whom ever, brings in none of them, until the user opens the project.
        s.hold_to(None);
        let left_out = if opened == Opened::User { 0 } else { 6 - used };
        let copied = run(&mut s, "file.exportData", json!({"path": write.join("data of the user")}));
        assert_eq!(copied["missing"].as_array().unwrap().len(), left_out, "{case}: {copied}");
        let zipped = run(&mut s, "file.exportZip", json!({"path": write.join("song of the user.zip")}));
        assert_eq!(zipped["warnings"].to_string().matches("open it again").count(), left_out, "{case}: {zipped}");
        let added = run(&mut s, "channel.add", json!({"kind": "sampler", "sample": files[0]}));
        assert_eq!(added["warnings"].to_string().matches("open it again").count(), left_out, "{case}: {added}");
        assert_eq!(loaded(&s), 6 - left_out, "{case}");
        run(&mut s, "file.open", song);
        assert_eq!(loaded(&s), 6, "{case}");
        std::fs::remove_dir_all(&dir).unwrap();
    }
}

/// Left in the project, a file that was not read for the agent would be by what loads files next.
#[test]
fn a_command_puts_no_file_from_outside_the_read_root_in_the_project() {
    let dir = autosave::data_dir().unwrap();
    let [read, other] = ["read", "other"].map(|name| dir.join(name));
    for folder in [&read, &other] {
        std::fs::create_dir_all(folder).unwrap();
    }
    let (near, far) = (read.join("near.wav"), other.join("far.wav"));
    for file in [&near, &far] {
        std::fs::write(file, wav(0.5)).unwrap();
    }
    let mut user = Session::default();
    run(&mut user, "channel.add", json!({"kind": "sampler", "sample": far}));
    run(&mut user, "channel.saveState", json!({"path": read.join("far.loopchan")}));
    let slot = run(&mut user, "mixer.addEffect", json!({"insert": 1, "kind": "convolution"}))["slot"].clone();
    run(&mut user, "mixer.effect", json!({"insert": 1, "slot": slot, "sample": far}));
    run(&mut user, "mixer.saveState", json!({"insert": 1, "path": read.join("far.loopmix")}));
    let commands = [
        ("channel.add", json!({"kind": "sampler", "sample": far})),
        ("channel.sample", json!({"path": far})),
        ("pads.load", json!({"path": far})),
        ("mixer.effect", json!({"insert": 2, "slot": 0, "sample": far})),
        ("channel.loadState", json!({"path": read.join("far.loopchan")})),
        ("mixer.loadState", json!({"insert": 3, "path": read.join("far.loopmix")})),
    ];
    for (command, params) in commands {
        for (held, loaded) in [(true, true), (true, false), (false, false)] {
            let case = format!("{command}, held: {held}, loaded: {loaded}");
            let mut s = Session::default();
            let sampler = run(&mut s, "channel.add", json!({"kind": "sampler", "sample": near}))["channel"].clone();
            let kit = run(&mut s, "channel.add", json!({"kind": "drum-pads"}))["channel"].clone();
            run(&mut s, "mixer.addEffect", json!({"insert": 2, "kind": "convolution"}));
            let far = far.to_str().unwrap();
            if loaded {
                // By the user, in a project that is not open any more or in a step that was undone.
                run(&mut s, "channel.add", json!({"kind": "sampler", "sample": far}));
                run(&mut s, "edit.undo", json!({}));
                assert!(s.sample(far).is_some());
            }
            let mut params = params.clone();
            match command {
                "channel.sample" | "channel.loadState" => params["channel"] = sampler,
                "pads.load" => params["channel"] = kit,
                _ => {}
            }
            let project = s.project.clone();
            s.hold_to(held.then(|| Roots::new(std::slice::from_ref(&read), std::slice::from_ref(&read)).unwrap()));
            let result = s.execute(command, &params);
            if held {
                let refused = result.unwrap_err().to_string();
                assert!(refused.contains("outside the read root") && s.project == project, "{case}: {refused}");
                // The user's own step comes back with its file.
                s.execute("edit.redo", &json!({})).unwrap();
            } else {
                assert!(result.is_ok() && s.sample(far).is_some(), "{case}: {result:?}");
            }
        }
    }
    std::fs::remove_dir_all(&dir).unwrap();
}

/// A project that an agent opened can come back by an undo, and one of the user's after a script
/// that opened another: each plays what it did.
#[test]
fn a_project_that_comes_back_plays_the_files_it_did() {
    let dir = autosave::data_dir().unwrap();
    let [read, other] = ["read", "other"].map(|name| dir.join(name));
    for folder in [&read, &other] {
        std::fs::create_dir_all(folder).unwrap();
    }
    let (far, song) = (other.join("far.wav"), read.join("song.loopproj"));
    std::fs::write(&far, wav(0.5)).unwrap();
    let mut user = Session::default();
    run(&mut user, "channel.add", json!({"kind": "sampler", "sample": far}));
    run(&mut user, "note.add", json!({"channel": 0, "key": 60, "start": 0, "len": 96}));
    run(&mut user, "file.save", json!({"path": song}));
    run(&mut user, "file.exportMidi", json!({"path": read.join("song.mid")}));
    let far = far.to_str().unwrap();
    let agent = Some(Roots::new(std::slice::from_ref(&read), std::slice::from_ref(&read)).unwrap());

    let mut s = Session::default();
    s.hold_to(agent.clone());
    run(&mut s, "file.open", json!({"path": song}));
    for held in [true, false] {
        s.hold_to(if held { agent.clone() } else { None });
        run(&mut s, "file.importMidi", json!({"path": read.join("song.mid"), "mode": "newProject"}));
        run(&mut s, "edit.undo", json!({}));
        s.hold_to(None);
        run(&mut s, "channel.add", json!({"kind": "sampler"}));
        assert!(s.project.plugins().any(|plugin| plugin.sample == far) && s.sample(far).is_none(), "held: {held}");
    }

    let script = format!("file.open {}\nchannel.select {{\"channel\": 999}}", json!({"path": song}));
    user.hold_to(agent);
    let revision = user.sample_revision(far);
    user.execute("script.run", &json!({"text": script})).unwrap_err();
    assert!(user.sample(far).is_some() && user.sample_revision(far) != revision);
    std::fs::remove_dir_all(&dir).unwrap();
}

/// What an agent may not read is exported as it was loaded: what is in the file by now is not its to see.
#[test]
fn an_export_reads_no_file_from_outside_the_read_root() {
    let dir = autosave::data_dir().unwrap();
    let [read, write, out] = ["read", "write", "write/out"].map(|name| dir.join(name));
    let level = |wav: Vec<u8>| loopcraft_audiofile::decode(wav, Some("wav")).unwrap().channels[0][0];
    for held in [true, false] {
        for changed in [Some(0.9), None] {
            let case = format!("held: {held}, on the disk now: {changed:?}");
            [&read, &out].into_iter().for_each(|folder| std::fs::create_dir_all(folder).unwrap());
            let mut s = Session::default();
            let files = [read.join("near.wav"), write.join("far.wav")];
            for file in &files {
                std::fs::write(file, wav(0.2)).unwrap();
                run(&mut s, "channel.add", json!({"kind": "sampler", "sample": file}));
            }
            for file in &files {
                changed.map_or_else(|| std::fs::remove_file(file), |level| std::fs::write(file, wav(level))).unwrap();
            }
            s.hold_to(held.then(|| Roots::new(std::slice::from_ref(&read), std::slice::from_ref(&write)).unwrap()));
            // (A copy is of the file on the disk; a package has what is loaded where there is none.)
            let copied = run(&mut s, "file.exportData", json!({"path": out}));
            let copies: Vec<f32> = copied["copied"].as_array().unwrap().iter().map(|copy| level(std::fs::read(copy.as_str().unwrap()).unwrap())).collect();
            let expected: Vec<f32> = changed.into_iter().chain(if held { Some(0.2) } else { changed }).collect();
            assert!(copies.len() == expected.len() && copies.iter().zip(&expected).all(|(a, b)| (a - b).abs() < 0.01), "{case}: {copies:?}, not {expected:?}");
            run(&mut s, "file.exportZip", json!({"path": write.join("song.zip")}));
            let mut opened = Session::default();
            run(&mut opened, "file.openZip", json!({"path": write.join("song.zip")}));
            let packed: Vec<f32> =
                opened.project.plugins().flat_map(loopcraft_project::Plugin::files).map(|file| opened.sample(file).unwrap().channels[0][0]).collect();
            let expected = [changed.unwrap_or(0.2), changed.filter(|_| !held).unwrap_or(0.2)];
            assert!(packed.len() == 2 && packed.iter().zip(expected).all(|(a, b)| (a - b).abs() < 0.01), "{case}: {packed:?}, not {expected:?}");
            std::fs::remove_dir_all(&dir).unwrap();
        }
    }
}

/// A file that was left out of the project an agent opened is left out of nothing else: not of the
/// user's next project, nor where the user names it.
#[test]
fn a_file_left_out_for_an_agent_loads_where_the_user_names_it() {
    let dir = autosave::data_dir().unwrap();
    let [read, other] = ["read", "other"].map(|name| dir.join(name));
    [&read, &other].into_iter().for_each(|folder| std::fs::create_dir_all(folder).unwrap());
    let (far, song) = (other.join("far.wav"), read.join("song.loopproj"));
    std::fs::write(&far, wav(0.5)).unwrap();
    let mut user = Session::default();
    run(&mut user, "channel.add", json!({"kind": "sampler", "sample": far}));
    run(&mut user, "note.add", json!({"channel": 0, "key": 60, "start": 0, "len": 96}));
    let sampler = user.project.channels.len() - 1;
    let kit = run(&mut user, "channel.add", json!({"kind": "drum-pads"}))["channel"].clone();
    run(&mut user, "pads.load", json!({"channel": kit, "path": far}));
    let slot = run(&mut user, "mixer.addEffect", json!({"insert": 1, "kind": "convolution"}))["slot"].clone();
    run(&mut user, "mixer.effect", json!({"insert": 1, "slot": slot, "sample": far}));
    run(&mut user, "file.save", json!({"path": song}));
    run(&mut user, "file.exportMidi", json!({"path": read.join("song.mid")}));
    let far = far.to_str().unwrap();

    // What a project is made of again in it, or in one started anew, names the file no more than it did.
    let same: [(&str, Value); 7] = [
        ("edit.undo", json!({})),
        ("channel.clone", json!({"channel": sampler})),
        ("pads.swap", json!({"channel": kit, "a": 0, "b": 5})),
        ("pads.copy", json!({"channel": kit, "from": 0, "to": 5})),
        ("pads.toChannels", json!({"channel": kit})),
        ("pads.fromChannels", json!({"channels": [sampler]})),
        ("channel.add", json!({"kind": "sampler"})),
    ];
    let named: [(&str, Value); 6] = [
        ("channel.add", json!({"kind": "sampler", "sample": far})),
        ("file.importSample", json!({"path": far})),
        ("channel.sample", json!({"channel": sampler, "path": far})),
        ("pads.load", json!({"channel": kit, "path": far})),
        ("pads.fromFolder", json!({"channel": kit, "path": other})),
        ("mixer.effect", json!({"insert": 1, "slot": slot, "sample": far})),
    ];
    let started: [Option<(&str, Value)>; 4] = [
        None,
        Some(("file.new", json!({}))),
        Some(("file.openDemo", json!({}))),
        Some(("file.importMidi", json!({"path": read.join("song.mid"), "mode": "newProject"}))),
    ];
    for start in &started {
        for (naming, (command, params)) in same.iter().map(|way| (false, way)).chain(named.iter().map(|way| (true, way))) {
            // (Another project has no channels like these.)
            if start.is_some() && !matches!(*command, "channel.add" | "file.importSample") {
                continue;
            }
            let case = format!("{start:?}, then {command}");
            let mut s = Session::default();
            s.hold_to(Some(Roots::new(std::slice::from_ref(&read), std::slice::from_ref(&read)).unwrap()));
            run(&mut s, "file.open", json!({"path": song}));
            run(&mut s, "transport.tempo", json!({"bpm": 99}));
            s.hold_to(None);
            if let Some((start, params)) = start {
                run(&mut s, start, params.clone());
            }
            let answer = run(&mut s, command, params.clone());
            assert_eq!(s.sample(far).is_some(), naming, "{case}: {answer}");
            // What loads the project's files next leaves the same ones out.
            run(&mut s, "channel.add", json!({"kind": "sampler"}));
            assert_eq!(s.sample(far).is_some(), naming, "{case}");
        }
    }
    std::fs::remove_dir_all(&dir).unwrap();
}

/// The temporary file of what is written is beside it: for a write root itself, outside of it.
#[test]
fn a_file_is_not_written_where_a_folder_is() {
    let dir = autosave::data_dir().unwrap();
    let inside = dir.join("inside.loopproj");
    std::fs::create_dir_all(&inside).unwrap();
    let mut s = session(&inside);
    let before = contents(&dir);
    s.hold_to(Some(Roots::new(std::slice::from_ref(&inside), std::slice::from_ref(&inside)).unwrap()));
    for command in ["file.save", "file.export", "file.exportMidi", "file.exportZip", "channel.saveState", "mixer.saveState"] {
        let refused = s.execute(command, &json!({"path": inside})).unwrap_err().to_string();
        assert!(refused.contains("is a folder"), "{command}: {refused}");
    }
    assert!(contents(&dir) == before);
    std::fs::remove_dir_all(&dir).unwrap();
}

/// What is at a path is looked up only once the path is granted: it can be another computer's.
#[test]
fn a_path_outside_the_roots_is_refused_whatever_is_there() {
    let dir = autosave::data_dir().unwrap();
    let (inside, outside) = (dir.join("inside"), dir.join("outside"));
    for folder in [&inside, &outside] {
        std::fs::create_dir_all(folder).unwrap();
    }
    let recovery = dir.join("autosave.loopproj");
    let mut s = session(&outside);
    run(&mut s, "file.saveAsTemplate", json!({"name": "mine"}));
    s.hold_to(Some(Roots::new(std::slice::from_ref(&inside), std::slice::from_ref(&inside)).unwrap()));
    let mut refused = |command: &str, params: Value| {
        let refused = s.execute(command, &params).unwrap_err().to_string();
        assert!(refused.contains("outside the"), "{command} {params}: {refused}");
    };
    for path in [&outside, &recovery] {
        for command in ["file.save", "file.export", "file.exportMidi", "file.exportZip", "channel.saveState", "mixer.saveState"] {
            refused(command, json!({"path": path, "format": if command == "file.export" { json!("wav") } else { Value::Null }}));
        }
    }
    refused("audio.batch", json!({"folder": outside, "out": outside.join("../outside"), "ops": ["normalize"]}));
    refused("file.restoreBackup", json!({"name": "none 2023-11-14 22-16-20.loopproj"}));
    refused("script.run", json!({"name": "none"}));
    refused("file.backups", json!({}));
    refused("file.saveAsTemplate", json!({"name": "mine"}));
    std::fs::remove_dir_all(&dir).unwrap();
}

/// A folder that may be read can hold links to elsewhere: what they lead to is not looked at.
#[cfg(unix)]
#[test]
fn a_link_out_of_the_read_root_is_left_out_of_what_a_command_finds() {
    let dir = autosave::data_dir().unwrap();
    let (inside, outside) = (dir.join("inside"), dir.join("outside"));
    for folder in [&inside, &outside.join("deeper")] {
        std::fs::create_dir_all(folder).unwrap();
    }
    for file in [inside.join("near.wav"), outside.join("far.wav"), outside.join("deeper/deep.wav")] {
        std::fs::write(file, wav(0.5)).unwrap();
    }
    for (link, to) in [("far.wav", "far.wav"), ("folder", "deeper"), ("gone.wav", "gone.wav"), ("folder.wav", "deeper")] {
        std::os::unix::fs::symlink(outside.join(to), inside.join(link)).unwrap();
    }
    let mut s = Session::default();
    s.jobs.sliced = true;
    let kit = run(&mut s, "channel.add", json!({"kind": "drum-pads"}))["channel"].clone();
    run(&mut s, "browser.addFolder", json!({"path": inside}));
    for held in [true, false] {
        s.hold_to(held.then(|| Roots::new(std::slice::from_ref(&inside), std::slice::from_ref(&inside)).unwrap()));
        let names = |found: &Value| -> Vec<String> {
            let mut names: Vec<_> = found.as_array().unwrap().iter().map(|entry| entry["name"].as_str().unwrap().to_owned()).collect();
            names.sort();
            names
        };
        let listed = names(&run(&mut s, "browser.list", json!({"path": inside}))["entries"]);
        assert_eq!(listed, if held { vec!["near.wav"] } else { vec!["far.wav", "folder", "folder.wav", "gone.wav", "near.wav"] });
        let found = names(&run(&mut s, "browser.search", json!({"query": ".wav"}))["matches"]);
        assert_eq!(found, if held { vec!["near.wav"] } else { vec!["deep.wav", "far.wav", "gone.wav", "near.wav"] });
        let out = dir.join(format!("inside/out {held}"));
        assert_eq!(run(&mut s, "audio.batch", json!({"folder": inside, "out": out, "ops": ["normalize"]}))["count"], if held { 1 } else { 2 });
        std::fs::remove_dir_all(out).unwrap();
        assert_eq!(run(&mut s, "pads.fromFolder", json!({"channel": kit, "path": inside}))["pads"], if held { 1 } else { 2 });
    }
    // A script that is a link to one that may not be read is not listed, but is not taken for gone.
    let scripts = dir.join("scripts");
    std::fs::create_dir_all(&scripts).unwrap();
    std::os::unix::fs::symlink(outside.join("gone"), scripts.join("Gone.loopscript")).unwrap();
    for held in [true, false] {
        s.hold_to(held.then(|| Roots::new(std::slice::from_ref(&scripts), &[]).unwrap()));
        assert_eq!(run(&mut s, "script.list", json!({}))["scripts"], json!([]));
        assert!(s.execute("options.shortcut", &json!({"script": "Gone", "shortcut": "Alt+G"})).is_err());
        assert_eq!(run(&mut s, "options.set", json!({"script_shortcuts": {"Gone": "Alt+K"}}))["script_shortcuts"]["Gone"].is_null(), !held);
    }
    std::fs::remove_dir_all(&dir).unwrap();
}

/// The user's templates, presets and scripts are kept in the user data folder, which an agent may not
/// be allowed to read: then nothing tells it what is there, or whether what it names is.
#[test]
fn what_the_user_keeps_is_listed_only_from_the_read_root() {
    let dir = autosave::data_dir().unwrap();
    let inside = dir.join("inside");
    let named = |list: &Value| list.as_array().unwrap().iter().any(|entry| entry == "Mine" || entry["name"] == "Mine");
    for data_is_inside in [true, false] {
        autosave::set_data_dir(if data_is_inside { inside.clone() } else { dir.join("outside") });
        let data = autosave::data_dir().unwrap();
        std::fs::create_dir_all(&inside).unwrap();
        let mut s = Session::default();
        run(&mut s, "channel.add", json!({"kind": "pluck"}));
        run(&mut s, "file.saveAsTemplate", json!({"name": "Mine"}));
        run(&mut s, "transport.tempo", json!({"bpm": 171}));
        run(&mut s, "file.saveAsTemplate", json!({"name": "Mixing"}));
        run(&mut s, "preset.save", json!({"name": "Mine"}));
        run(&mut s, "script.save", json!({"name": "Mine", "text": "transport.stop"}));
        for held in [true, false] {
            let case = format!("data folder inside: {data_is_inside}, held: {held}");
            let shown = data_is_inside || !held;
            // (What may be written is not to be read for that.)
            s.hold_to(held.then(|| Roots::new(std::slice::from_ref(&inside), std::slice::from_ref(&dir)).unwrap()));
            assert_eq!(named(&run(&mut s, "file.templates", json!({}))), shown, "{case}");
            assert_eq!(named(&run(&mut s, "preset.list", json!({}))), shown, "{case}");
            assert_eq!(named(&run(&mut s, "script.list", json!({}))["scripts"]), shown, "{case}");
            assert_eq!(s.execute("options.shortcut", &json!({"script": "Mine", "shortcut": "Alt+M"})).is_ok(), shown, "{case}");
            // The answer is the same whether what is named is there or not.
            let asked = [
                ("file.newFromTemplate", json!({"template": "Mine"}), json!({"template": "None"})),
                ("file.newFromTemplate", json!({"template": "Mine", "own": true}), json!({"template": "None", "own": true})),
                ("file.saveAsTemplate", json!({"name": "Mine"}), json!({"name": "None"})),
                ("preset.save", json!({"name": "Mine"}), json!({"name": "None"})),
                ("preset.apply", json!({"name": "Mine"}), json!({"name": "None"})),
                ("preset.rename", json!({"kind": "pluck", "from": "Mine", "name": "New"}), json!({"kind": "pluck", "from": "None", "name": "New"})),
                ("preset.delete", json!({"kind": "pluck", "name": "Mine"}), json!({"kind": "pluck", "name": "None"})),
            ];
            let before = contents(&data);
            for (command, there, missing) in asked.into_iter().filter(|_| !shown) {
                let [there, missing] = [there, missing].map(|params| s.execute(command, &params).unwrap_err().to_string());
                assert!(there == missing && there.contains("outside the read root"), "{command}, {case}: {there} / {missing}");
            }
            assert_eq!(contents(&data), before, "{case}");
            // A starter is no file of the user's: it opens where the user's of its name may not be looked for.
            run(&mut s, "file.newFromTemplate", json!({"template": "Mixing"}));
            assert_eq!(s.project.tempo == 171.0, shown, "{case}");
            run(&mut s, "file.newFromTemplate", json!({"template": "empty"}));
            run(&mut s, "channel.add", json!({"kind": "pluck"}));
        }
        autosave::set_data_dir(dir.clone());
        std::fs::remove_dir_all(&dir).unwrap();
    }
}

/// An agent that is let into the presets of one plugin finds, saves and removes those, and none of the
/// other folders of the user's is looked into for that.
#[test]
fn a_preset_is_looked_for_in_the_folder_of_its_plugin_alone() {
    let presets = autosave::data_dir().unwrap().join("presets");
    let mut user = Session::default();
    run(&mut user, "channel.add", json!({"kind": "pluck"}));
    run(&mut user, "preset.save", json!({"name": "Mine"}));
    run(&mut user, "mixer.addEffect", json!({"insert": 1, "kind": "tuner"}));
    run(&mut user, "preset.save", json!({"insert": 1, "slot": 0, "name": "Tuned"}));
    let pluck = presets.join("pluck");
    let mut s = Session::held(Roots::new(std::slice::from_ref(&pluck), std::slice::from_ref(&pluck)).unwrap());
    run(&mut s, "channel.add", json!({"kind": "pluck"}));
    let looked_into = || crate::userfolder::LOOKED_INTO.with(std::mem::take);
    looked_into();
    for (command, params) in [
        ("preset.apply", json!({"name": "mine"})),
        ("preset.save", json!({"name": "New"})),
        ("preset.save", json!({"name": "new"})),
        ("preset.rename", json!({"kind": "pluck", "from": "NEW", "name": "Other"})),
        ("preset.delete", json!({"kind": "pluck", "name": "other"})),
        ("preset.list", json!({})),
    ] {
        let answer = run(&mut s, command, params.clone());
        let folders = looked_into();
        assert!(!folders.is_empty() && folders.iter().all(|folder| *folder == pluck), "{command} {params}: {folders:?}");
        assert!(!answer.to_string().contains("Tuned"), "{command}: {answer}");
    }
    for params in [json!({"name": "None"}), json!({"name": "Tuned"})] {
        let refused = s.execute("preset.apply", &params).unwrap_err().to_string();
        assert!(refused.contains("Mine") && !refused[refused.find("(it has").unwrap()..].contains("Tuned"), "{refused}");
    }
    assert_eq!(crate::userpresets::all(None).iter().map(|(_, name)| name.as_str()).collect::<Vec<_>>().len(), 2);
    std::fs::remove_dir_all(presets).unwrap();
}

/// Folders of the user's that are links out of the read root are not looked into, and links among
/// what they hold are not listed.
#[cfg(unix)]
#[test]
fn what_the_user_keeps_behind_a_link_is_not_listed() {
    let dir = autosave::data_dir().unwrap();
    let (data, outside) = (dir.join("inside"), dir.join("outside"));
    autosave::set_data_dir(data.clone());
    let files = [("templates", "loopproj"), ("presets/pluck", "json"), ("scripts", "loopscript")];
    for whole_folder in [true, false] {
        for (folder, extension) in files {
            let (folder, target) = (data.join(folder), outside.join(folder));
            std::fs::create_dir_all(&target).unwrap();
            std::fs::create_dir_all(folder.parent().unwrap()).unwrap();
            std::fs::write(target.join(format!("Mine.{extension}")), "").unwrap();
            if whole_folder {
                std::os::unix::fs::symlink(&target, folder).unwrap();
            } else {
                std::fs::create_dir_all(&folder).unwrap();
                std::os::unix::fs::symlink(target.join(format!("Mine.{extension}")), folder.join(format!("Mine.{extension}"))).unwrap();
            }
        }
        for held in [true, false] {
            let grants = held.then(|| Roots::new(std::slice::from_ref(&data), &[]).unwrap());
            let grants = grants.as_ref();
            let kind = loopcraft_project::PluginKind::Pluck;
            let listed = [crate::bounce::templates(grants), crate::userpresets::of(kind, grants), crate::scripts::names(grants)];
            let expected = if held { vec![] } else { vec!["Mine".to_string()] };
            assert!(listed.iter().all(|names| *names == expected), "whole folder: {whole_folder}, held: {held}: {listed:?}");
            assert_eq!(crate::userpresets::all(grants).len(), expected.len());
            for own in [true, false] {
                let mut s = grants.map_or_else(Session::default, |grants| Session::held(grants.clone()));
                let refused = s.execute("file.newFromTemplate", &json!({"template": "Mine", "own": own})).unwrap_err().to_string();
                assert_eq!(refused.contains("outside the read root"), held, "whole folder: {whole_folder}, own: {own}: {refused}");
            }
        }
        std::fs::remove_dir_all(&data).unwrap();
    }
    // Nor is a folder outside looked into where what it holds are links into the read root.
    std::fs::rename(&outside, &data).unwrap();
    autosave::set_data_dir(outside.clone());
    for (folder, extension) in files {
        let file = format!("{folder}/Mine.{extension}");
        std::fs::create_dir_all(outside.join(folder)).unwrap();
        std::os::unix::fs::symlink(data.join(&file), outside.join(&file)).unwrap();
    }
    for held in [true, false] {
        let grants = held.then(|| Roots::new(std::slice::from_ref(&data), &[]).unwrap());
        let grants = grants.as_ref();
        let listed =
            [crate::bounce::templates(grants), crate::userpresets::all(grants).into_iter().map(|(_, name)| name).collect(), crate::scripts::names(grants)];
        assert!(listed.iter().all(|names| names.is_empty() == held), "held: {held}: {listed:?}");
        assert_eq!(crate::scripts::all_names(grants).is_none(), held);
    }
    autosave::set_data_dir(dir.clone());
    std::fs::remove_dir_all(&dir).unwrap();
}

/// They act for the user later: the newest recent project opens at the next start, held to nothing,
/// and a save makes and removes backups.
#[test]
fn only_the_user_chooses_what_the_next_start_opens_and_where_backups_go() {
    let dir = autosave::data_dir().unwrap();
    let (inside, outside) = (dir.join("inside"), dir.join("outside"));
    let grants = || Roots::new(std::slice::from_ref(&inside), std::slice::from_ref(&inside)).unwrap();
    let (mine, other, gone) = (outside.join("mine.loopproj"), inside.join("other.loopproj"), inside.join("gone.loopproj"));
    let theirs = [
        ("backup_folder", json!(inside)),
        ("backups_keep", json!(1)),
        ("plugin_folders", json!([inside])),
        ("recent_projects", json!([other, mine])),
        ("reopen_last", json!(false)),
    ];
    // Whether an agent may run it, and whether it changes one of these for the user.
    let mut commands: Vec<(&str, Value, bool, bool)> = theirs.iter().map(|(key, value)| ("options.set", json!({*key: value}), false, true)).collect();
    commands.extend([
        ("options.set", json!({"reopen_last": true, "metronome": true}), true, false),
        ("options.metronome", json!({"on": true}), true, false),
        ("options.reset", json!({}), false, true),
        ("file.recent", json!({}), true, false),
        ("file.recent", json!({"clear": true}), false, true),
        ("file.recent", json!({"index": 0}), false, false),
        ("file.recent", json!({"index": 2}), true, true),
        ("file.save", json!({"path": inside.join("new.loopproj")}), true, true),
        ("file.open", json!({"path": other}), true, true),
    ]);
    for (command, params, allowed, changes) in commands {
        for held in [true, false] {
            let case = format!("{command} {params}, held: {held}");
            std::fs::create_dir_all(&inside).unwrap();
            std::fs::create_dir_all(&outside).unwrap();
            let mut s = Session { keep_recent: true, ..Session::default() };
            for path in [&other, &gone, &mine] {
                run(&mut s, "file.save", json!({"path": path}));
            }
            std::fs::remove_file(&gone).unwrap();
            run(&mut s, "options.set", json!({"reopen_last": true, "backups_keep": 5, "backup_folder": outside}));
            let kept = |s: &Session| theirs.each_ref().map(|(key, _)| json!(s.prefs())[*key].clone());
            let before = kept(&s);
            s.hold_to(held.then(grants));
            assert_eq!(s.execute(command, &params).is_ok(), allowed || !held, "{case}");
            assert_eq!(kept(&s) != before, changes && !held, "{case}");
            // One that is gone is taken off the list for the user alone, who is told.
            assert!(s.execute("file.recent", &json!({"index": 1})).is_err() || changes && !held, "{case}");
            if held {
                assert_eq!((kept(&s), crate::prefs::reopen().as_deref()), (before, mine.to_str()), "{case}");
                let recent = run(&mut s, "file.recent", json!({}));
                let there: Vec<_> = recent["recent"].as_array().unwrap().iter().map(|recent| recent["exists"].clone()).collect();
                assert_eq!(there, [Value::Null, json!(false), json!(true)], "{case}");
            }
            s.hold_to(None);
            run(&mut s, "options.reset", json!({}));
            run(&mut s, "file.recent", json!({"clear": true}));
            drop(s);
            std::fs::remove_dir_all(&dir).unwrap();
        }
    }
}

/// A save keeps what it replaces as a backup, which an agent that may only write the file could then
/// read, or have another read, in a folder of its own.
#[test]
fn a_backup_shows_an_agent_no_file_that_it_may_not_read() {
    let dir = autosave::data_dir().unwrap();
    let [read, write, shared, apart] = ["read", "write", "shared", "apart"].map(|name| dir.join(name));
    let grants = || Roots::new(&[read.clone(), shared.clone()], &[write.clone(), shared.clone()]).unwrap();
    for (from, backups, kept) in
        [(&write, &read, false), (&write, &write, false), (&write, &shared, false), (&write, &apart, true), (&shared, &shared, true), (&shared, &apart, true)]
    {
        for held in [true, false] {
            let case = format!("{} to {}, held: {held}", from.display(), backups.display());
            for folder in [&read, &write, &shared, &apart] {
                std::fs::create_dir_all(folder).unwrap();
            }
            let song = from.join("song.loopproj");
            let mut s = Session::default();
            run(&mut s, "options.set", json!({"backup_folder": backups, "backups_keep": 5}));
            run(&mut s, "options.project", json!({"title": "Secret"}));
            run(&mut s, "file.save", json!({"path": song}));
            run(&mut s, "file.new", json!({}));
            s.hold_to(held.then(grants));
            // Nor does it choose where the backups of others go.
            for folder in [&shared, &write, Path::new("")] {
                let set = s.execute("options.set", &json!({"backup_folder": folder}));
                assert_eq!(set.is_err_and(|e| e.to_string().contains("only the user")), held && folder != backups, "{case}");
                if !held {
                    run(&mut s, "options.set", json!({"backup_folder": backups}));
                }
            }
            let saved = run(&mut s, "file.save", json!({"path": song}));
            let copies = contents(&dir).into_iter().filter(|(_, bytes)| String::from_utf8_lossy(bytes).contains("Secret")).count();
            assert_eq!((copies, saved["backup"].is_string()), (usize::from(kept || !held), kept || !held), "{case}: {saved}");
            assert_eq!(saved["warning"].to_string().contains("outside the read root"), held && !kept, "{case}: {saved}");
            assert!(s.project.title != "Secret" && !std::fs::read_to_string(&song).unwrap().contains("Secret"), "{case}: it is saved");
            std::fs::remove_dir_all(&dir).unwrap();
        }
    }
}

/// An earlier bridge names no write roots: what it runs with `engine.executeWithin` writes nothing.
#[test]
fn a_request_of_an_earlier_bridge_writes_nothing() {
    let dir = autosave::data_dir().unwrap();
    let inside = dir.join("inside");
    std::fs::create_dir_all(&inside).unwrap();
    let mut s = session(&inside);
    let before = contents(&dir);
    let mut ask =
        |command: &str, params: Value| s.control("engine.executeWithin", &json!({"command": command, "params": params, "read_roots": [dir]})).unwrap();
    assert_eq!(ask("mixer.addEffect", json!({"insert": 1, "kind": "delay", "preset": "Slapback"})).unwrap()["slot"], 0);
    let refused = ask("audio.apply", json!({"op": "reverse"})).unwrap_err();
    assert!(refused.contains("no write root") && contents(&dir) == before, "{refused}");
    std::fs::remove_dir_all(&dir).unwrap();
}

/// The audio editor too is as it was when a command is refused, or fails for a folder it cannot make.
#[test]
fn a_command_that_fails_leaves_the_audio_editor_as_it_was() {
    let dir = autosave::data_dir().unwrap();
    let (inside, outside) = (dir.join("inside"), dir.join("outside"));
    let commands = [
        ("audio.apply", json!({"op": "cut", "from": 100, "to": 200})),
        ("audio.apply", json!({"op": "normalize"})),
        ("audio.apply", json!({"op": "effect", "kind": "reverb"})),
        ("audio.commit", json!({})),
        ("audio.edit", json!({"open": false})),
        ("audio.toPlaylist", json!({})),
        ("audio.markersToPads", json!({})),
        ("audio.markersToSlicer", json!({})),
    ];
    for (command, params) in commands {
        for held in [true, false] {
            std::fs::create_dir_all(&inside).unwrap();
            std::fs::create_dir_all(&outside).unwrap();
            let mut s = session(&outside);
            run(&mut s, "audio.op", json!({"op": "fadeIn"}));
            run(&mut s, "audio.undo", json!({}));
            run(&mut s, "audio.op", json!({"op": "copy", "from": 0, "to": 50}));
            if held {
                s.hold_to(Some(Roots::new(&[], std::slice::from_ref(&inside)).unwrap()));
            } else {
                std::fs::write(outside.join("recordings"), "").unwrap();
            }
            let editor = |s: &Session| (s.view.audio_editor.clone(), s.editor_edits(), s.editor_audio(), s.editing.clipboard.as_ref().map(|cut| cut.frames()));
            let (before, project) = (editor(&s), s.project.clone());
            let refused = s.execute(command, &params).unwrap_err().to_string();
            assert!(editor(&s) == before && s.project == project, "{command}, held: {held}: {refused}");
            assert_eq!(run(&mut s, "audio.redo", json!({}))["changed"], true, "{command}, held: {held}");
            drop(s);
            std::fs::remove_dir_all(&dir).unwrap();
        }
    }
}

/// A render under way is held to what it was started under, whatever is in force when it ends.
#[test]
fn a_background_render_keeps_its_write_roots() {
    let dir = autosave::data_dir().unwrap();
    let (inside, outside) = (dir.join("inside"), dir.join("outside"));
    for held in [true, false] {
        std::fs::create_dir_all(&inside).unwrap();
        std::fs::create_dir_all(&outside).unwrap();
        let mut s = session(if held { &inside } else { &outside });
        let roots = || Some(Roots::new(&[], std::slice::from_ref(&inside)).unwrap());
        s.hold_to(if held { roots() } else { None });
        run(&mut s, "playlist.consolidate", json!({"clips": [0], "background": true}));
        s.hold_to(if held { None } else { roots() });
        // (Saved to another folder meanwhile.)
        s.path = Some(outside.join("song.loopproj").to_str().unwrap().to_owned());
        while s.jobs.busy() {
            s.poll_jobs();
        }
        assert_eq!((s.jobs.finished[0].result.is_err(), outside.join("recordings").exists()), (held, !held));
        assert_eq!(s.grants().is_none(), held);
        std::fs::remove_dir_all(&dir).unwrap();
    }
}

/// A take is held as what had it recorded was, though it begins later. Once begun it is kept.
#[test]
fn a_take_is_held_to_the_write_roots_it_was_asked_for_under() {
    let dir = autosave::data_dir().unwrap();
    let inside = dir.join("inside");
    std::fs::create_dir_all(&inside).unwrap();
    let in_a_project = || Session { path: Some(dir.join("song.loopproj").to_str().unwrap().to_owned()), ..Session::default() };
    let roots = Some(Roots::new(&[], &[inside]).unwrap());
    let refused = |s: &Session| s.take_file().is_err_and(|e| e.to_string().contains("outside the write root"));
    let mut s = in_a_project();
    s.hold_to(roots.clone());
    assert!(refused(&s), "a measurement");
    // What makes a take begin: with the song at a stop or playing, or passing a record marker.
    let steps: [(&[&str], &str, Value); 6] = [
        (&["transport.stop", "record", "audio"], "transport.play", json!({})),
        (&["record", "audio off", "transport.play"], "options.recordAudio", json!({"on": true})),
        (&["record off", "audio", "transport.play"], "transport.record", json!({"on": true, "play": false})),
        (&["record off", "audio", "transport.play"], "marker.add", json!({"tick": 960, "kind": "record"})),
        (&["marker", "record off", "audio"], "transport.play", json!({})),
        (&["marker", "record off", "audio", "transport.play"], "transport.mode", json!({"mode": "song"})),
    ];
    for (setup, begin, params) in steps {
        for held in [true, false, true] {
            let mut s = in_a_project();
            for step in setup {
                match step.split_once(' ').map_or((*step, true), |(step, _)| (step, false)) {
                    ("record", on) => run(&mut s, "transport.record", json!({"on": on, "play": false})),
                    ("audio", on) => run(&mut s, "options.recordAudio", json!({"on": on})),
                    ("marker", _) => run(&mut s, "marker.add", json!({"tick": 960, "kind": "record"})),
                    (command, _) => run(&mut s, command, json!({})),
                };
            }
            s.hold_to(if held { roots.clone() } else { None });
            run(&mut s, begin, params.clone());
            s.hold_to(if held { None } else { roots.clone() });
            run(&mut s, "transport.tempo", json!({"bpm": 120}));
            s.record_at_marker().unwrap();
            assert_eq!(refused(&s), held, "{setup:?}, {begin}");
            assert_eq!(s.grants().is_none(), held);
        }
    }
    std::fs::remove_dir_all(&dir).unwrap();
}

/// Another project is open by the time it ends.
#[test]
fn a_take_that_was_begun_is_kept_in_the_write_roots() {
    let dir = autosave::data_dir().unwrap();
    let (inside, outside) = (dir.join("inside"), dir.join("outside"));
    for held in [true, false] {
        std::fs::create_dir_all(&inside).unwrap();
        std::fs::create_dir_all(&outside).unwrap();
        let project_in = |folder: &Path| Some(folder.join("song.loopproj").to_str().unwrap().to_owned());
        let mut s = Session { path: project_in(&inside), ..Session::default() };
        s.hold_to(held.then(|| Roots::new(std::slice::from_ref(&dir), std::slice::from_ref(&inside)).unwrap()));
        let mut capture = s.take_file().unwrap();
        capture.begin(1, 8000);
        capture.write(&[0.5; 800]);
        // It ends while another's command runs.
        s.hold_to(if held { None } else { Some(Roots::new(&[], std::slice::from_ref(&inside)).unwrap()) });
        s.path = project_in(&outside);
        let audio = capture.read().unwrap();
        let kept = s.commit_captured_take(audio, 0, &crate::recording::Take::default(), &mut capture).unwrap();
        let folder = if held { &inside } else { &outside };
        assert!(Path::new(kept["path"].as_str().unwrap()).starts_with(folder.join("recordings")), "held: {held}: {kept}");
        assert_eq!(s.grants().is_none(), held);
        drop(capture);
        std::fs::remove_dir_all(&dir).unwrap();
    }
}

/// A name that a link has is taken, also where the link leads nowhere.
#[cfg(unix)]
#[test]
fn no_file_is_written_through_a_link() {
    let dir = autosave::data_dir().unwrap();
    let (inside, outside) = (dir.join("inside"), dir.join("outside"));
    let samples = inside.join("samples");
    let commands = [
        ("audio.commit", json!({})),
        ("audio.toPlaylist", json!({})),
        ("pattern.quickRender", json!({})),
        ("playlist.consolidate", json!({"clips": [0]})),
        ("mixer.renderTracks", json!({"inserts": [0]})),
        ("file.exportData", json!({"path": inside.join("data")})),
        ("audio.batch", json!({"folder": samples, "out": inside.join("processed"), "ops": ["normalize"]})),
    ];
    for (command, params) in commands {
        std::fs::create_dir_all(&samples).unwrap();
        std::fs::create_dir_all(&outside).unwrap();
        let start = || {
            let s = session(&inside);
            std::fs::copy(inside.join("pad.wav"), samples.join("pad.wav")).unwrap();
            s
        };
        let mut s = start();
        let before = contents(&inside);
        finish(&mut s, command, params.clone());
        let made: Vec<_> = contents(&inside).into_iter().filter(|file| !before.contains(file)).map(|(path, _)| path).collect();
        assert!(!made.is_empty(), "{command}");
        for path in &made {
            std::fs::remove_file(path).unwrap();
            std::os::unix::fs::symlink(outside.join(path.file_name().unwrap()), path).unwrap();
        }
        s = start();
        s.hold_to(Some(Roots::new(std::slice::from_ref(&dir), std::slice::from_ref(&inside)).unwrap()));
        finish(&mut s, command, params);
        assert!(contents(&outside).is_empty() && made.iter().all(|path| path.is_symlink()), "{command}: {made:?}");
        drop(s);
        std::fs::remove_dir_all(&dir).unwrap();
    }
}

/// Also a name that is taken by something the agent may not write.
#[cfg(unix)]
#[test]
fn a_new_version_takes_the_next_free_number() {
    let dir = autosave::data_dir().unwrap();
    let inside = dir.join("inside");
    std::fs::create_dir_all(&inside).unwrap();
    std::os::unix::fs::symlink(dir.join("nowhere.loopproj"), inside.join("song_2.loopproj")).unwrap();
    std::fs::create_dir(inside.join("song_3.loopproj")).unwrap();
    let version = inside.join("song_4.loopproj");
    for held in [true, false] {
        let mut s = session(&inside);
        s.hold_to(held.then(|| Roots::new(std::slice::from_ref(&inside), std::slice::from_ref(&inside)).unwrap()));
        assert_eq!(run(&mut s, "file.saveNewVersion", json!({}))["path"], json!(version), "held: {held}");
        std::fs::remove_file(&version).unwrap();
    }
    std::fs::remove_dir_all(&dir).unwrap();
}

/// A folder in the read root can hold links to files that are not: they are no pads.
#[cfg(unix)]
#[test]
fn a_kit_from_a_folder_leaves_out_links_that_lead_out_of_the_read_root() {
    let dir = autosave::data_dir().unwrap();
    let [read, other] = ["read", "other"].map(|name| dir.join(name));
    for folder in [&read, &other] {
        std::fs::create_dir_all(folder).unwrap();
        std::fs::write(folder.join("pad.wav"), wav(0.5)).unwrap();
    }
    std::os::unix::fs::symlink(other.join("pad.wav"), read.join("a link.wav")).unwrap();
    for held in [true, false] {
        let mut s = Session::default();
        run(&mut s, "channel.add", json!({"kind": "drum-pads"}));
        s.hold_to(held.then(|| Roots::new(std::slice::from_ref(&read), &[]).unwrap()));
        assert_eq!(run(&mut s, "pads.fromFolder", json!({"path": read}))["pads"], if held { 1 } else { 2 });
    }
    std::fs::remove_dir_all(&dir).unwrap();
}

/// The file manager's window lists the folder that what it shows is in.
#[cfg(unix)]
#[test]
fn the_file_manager_shows_only_what_is_in_a_folder_in_the_read_root() {
    let dir = autosave::data_dir().unwrap();
    std::fs::create_dir_all(&dir).unwrap();
    let dir = dir.canonicalize().unwrap();
    let (inside, outside) = (dir.join("inside"), dir.join("outside"));
    for folder in [&inside.join("deeper"), &outside] {
        std::fs::create_dir_all(folder).unwrap();
        std::fs::write(folder.join("pad.wav"), "").unwrap();
    }
    for (link, to) in [("out.wav", outside.join("pad.wav")), ("in.wav", inside.join("deeper/pad.wav")), ("whole", inside.clone())] {
        std::os::unix::fs::symlink(to, inside.join(link)).unwrap();
    }
    let shown = [
        ("inside/deeper", "inside/deeper"),
        ("inside/deeper/pad.wav", "inside/deeper/pad.wav"),
        ("inside/none.wav", "inside/none.wav"),
        ("inside/in.wav", "inside/deeper/pad.wav"),
    ];
    let refused = ["inside", "inside/deeper/..", "inside/whole", "inside/out.wav", "outside/pad.wav", "outside/none.wav"];
    let mut s = Session::default();
    for path in shown.map(|(path, _)| path).iter().chain(&refused) {
        assert_eq!(s.to_reveal(&dir.join(path)).unwrap(), dir.join(path), "{path}, for the user");
    }
    s.hold_to(Some(Roots::new(std::slice::from_ref(&inside), &[]).unwrap()));
    for (path, found) in shown {
        assert_eq!(s.to_reveal(&dir.join(path)).unwrap(), dir.join(found), "{path}");
    }
    for path in refused {
        let why = s.to_reveal(&dir.join(path)).unwrap_err().to_string();
        assert!(why.contains("outside the read root"), "{path}: {why}");
    }
    std::fs::remove_dir_all(&dir).unwrap();
}
