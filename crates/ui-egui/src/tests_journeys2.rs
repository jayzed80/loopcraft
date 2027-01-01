//! A second round of whole workflows walked through the UI (see [`super::tests_journeys`], whose
//! helpers these use): every action is a `ui.*` event, and the engine is only looked at.

use std::f32::consts::TAU;

use egui::{pos2, vec2};
use egui_kittest::kittest::Queryable;
use loopcraft_project::{ClipSource, PluginKind, Project, STEP, drum_pads as dp};
use serde_json::json;

use super::tests_journeys::*;
use crate::rig::Rig;

/// The row of the browser whose id ends in `tail`.
fn listed(rig: &Rig, tail: &str) -> String {
    let found = rig.keys("browser.").into_iter().find(|id| id.ends_with(tail));
    found.unwrap_or_else(|| panic!("the browser lists nothing ending in '{tail}': {:?}", seen(rig, "browser.")))
}

/// The ids on screen that start with `prefix`: what a failed step says it saw.
fn seen(rig: &Rig, prefix: &str) -> Vec<String> {
    rig.keys(prefix)
}

/// Noise that is the same every run, from -1 to 1.
fn noise(i: u32) -> f32 {
    ((i.wrapping_mul(2_654_435_761) >> 8) & 0xFFFF) as f32 / 32768.0 - 1.0
}

/// The browser's Files tab with the sandbox's folder of sounds (`<dir>/sounds`) added and open.
fn open_sounds(rig: &mut Rig, dir: &std::path::Path) {
    chord(rig, "alt", "F8");
    rig.click("browser.tab.files");
    answer(rig, &dir.join("sounds"));
    rig.click("browser.addFolder");
    let folder = listed(rig, "sounds");
    rig.click(&folder);
}

#[test]
fn journey_9_a_drum_kit_from_samples() {
    let (mut rig, dir) = start("journey9", |_| {});
    let (sounds, secs) = (dir.join("sounds"), |i: u32| i as f32 / 48_000.0);
    write_wav(&sounds.join("kick.wav"), 12_000, |i| (secs(i) * TAU * 60.0).sin() * 0.8 * (-secs(i) * 20.0).exp());
    write_wav(&sounds.join("snare.wav"), 9_600, |i| noise(i) * 0.6 * (-secs(i) * 25.0).exp());
    write_wav(&sounds.join("hat.wav"), 2_400, |i| (noise(i) - noise(i + 1)) * 0.3 * (-secs(i) * 80.0).exp());
    write_wav(&sounds.join("open.wav"), 38_400, |i| (noise(i) - noise(i + 1)) * 0.3 * (1.0 - secs(i) / 0.8));
    let files = ["kick.wav", "snare.wav", "hat.wav", "open.wav"];

    // The folder in the browser, a Drum Pads channel from the plugin picker, and a file dragged onto each of four pads.
    open_sounds(&mut rig, &dir);
    rig.key("F8");
    rig.click("picker.plugin.drum-pads");
    let kit = rig.app().session.project.channels.len() - 1;
    let tag = format!("plugin.Channel({kit})");
    let plugin = |rig: &Rig| rig.app().session.project.channels[kit].plugin.clone();
    assert!(plugin(&rig).kind == PluginKind::DrumPads && rig.has(&format!("{tag}.pad15")), "{}", rig.app().status);
    for (pad, file) in files.into_iter().enumerate() {
        let (from, to) = (listed(&rig, file), rig.rect(&format!("{tag}.pad{pad}")).center());
        rig.send("ui.drag", json!({"from": from, "to": [to.x, to.y]}));
    }
    let loaded = plugin(&rig).samples.clone();
    assert!(loaded.len() >= 4 && files.iter().zip(&loaded).all(|(file, pad)| pad.ends_with(file)), "{loaded:?} {}", rig.app().status);
    assert_eq!((dp::label(&plugin(&rig), 0), dp::label(&plugin(&rig), 3)), ("kick".to_string(), "open".to_string()));

    // A pad that is clicked is the one the knobs are of. The two hats share a choke group; the kick is tuned up.
    for pad in [2, 3] {
        rig.click(&format!("{tag}.pad{pad}"));
        rig.click(&format!("{tag}.pad{pad}.choke"));
        assert_eq!(plugin(&rig).get(pad * dp::STRIDE + dp::CHOKE), 1.0);
    }
    rig.click(&format!("{tag}.pad0"));
    let knob = rig.rect(&format!("{tag}.pad0.tune")).center();
    rig.drag(knob, knob - vec2(0.0, 20.0));
    let tuned = plugin(&rig).get(dp::TUNE);
    assert!(tuned > 1.0, "the kick is tuned up: {tuned}");

    // A pad pressed plays for as long as it is held, the harder the higher it is pressed.
    let strike = |rig: &mut Rig, pad: usize, height: f32, seconds: f64| {
        let face = rig.rect(&format!("{tag}.pad{pad}"));
        let at = pos2(face.center().x, face.bottom() - face.height() * height);
        let done = rig.post("ui.drag", json!({"from": [at.x, at.y], "to": [at.x + 2.0, at.y]}));
        rig.frames(4);
        let held = rig.app().held.clone();
        let sound = listen(rig, seconds);
        rig.frames(24);
        assert!(done.try_recv().unwrap()["ok"] == true && rig.app().held.is_empty());
        assert!(held.len() == 1 && (held[0].0, held[0].1.index(&rig.app().session.project)) == (dp::key_of(pad), Some(kit)), "{held:?}");
        (held[0].3.unwrap(), sound)
    };
    let (hard, loud) = strike(&mut rig, 1, 0.95, 0.3);
    let (soft, quiet) = strike(&mut rig, 1, 0.05, 0.3);
    assert!(hard > 0.9 && soft < 0.35, "{hard} {soft}");
    assert!(rms(&loud, 0.0, 0.1) > rms(&quiet, 0.0, 0.1) * 1.5 && rms(&quiet, 0.0, 0.1) > 0.001, "{} {}", rms(&loud, 0.0, 0.1), rms(&quiet, 0.0, 0.1));
    // The open hat rings on by itself, and is cut short by the closed one.
    let ringing = strike(&mut rig, 3, 0.9, 0.4).1;
    listen(&mut rig, 1.0);
    strike(&mut rig, 3, 0.9, 0.05);
    let choked = strike(&mut rig, 2, 0.9, 0.35).1;
    assert!(
        rms(&ringing, 0.25, 0.1) > 0.01 && rms(&choked, 0.2, 0.1) < rms(&ringing, 0.25, 0.1) * 0.2,
        "{} {}",
        rms(&ringing, 0.25, 0.1),
        rms(&choked, 0.2, 0.1)
    );

    // A beat recorded from the typing keyboard: Z is the first pad, S the second.
    rig.click("transport.record");
    rig.click("transport.play");
    for key in ["Z", "S", "Z", "S"] {
        hold(&mut rig, key, 0.5);
        advance(&mut rig, 0.5);
    }
    rig.click("transport.stop");
    rig.click("transport.record");
    assert_eq!(taken(&rig).iter().map(|note| (note.0, note.1)).collect::<Vec<_>>(), [(0, 60), (96, 61), (192, 60), (288, 61)], "{}", rig.app().status);

    // The piano roll names the notes by their pads.
    rig.key("Escape");
    rig.key("F7");
    assert!(rig.has("piano.note3") && rig.app().plugin_windows.is_empty());
    // (The note labels carry no key: they are found by their text in the harness's tree.)
    assert_eq!((rig.h.query_all_by_label_contains("kick, ").count(), rig.h.query_all_by_label_contains("snare, ").count()), (2, 2));

    // The kit's row in the rack splits it into a sampler channel a pad, the notes with them; undo is the kit again.
    let (before, row) = (project(&rig), rig.rect(&format!("rack.{kit}.name")).center());
    rig.pick(row, &format!("rack.{kit}.menu"), "splitKitIntoChannels");
    let split = project(&rig);
    assert_eq!(split.channels.len(), before.channels.len() + 4, "{}", rig.app().status);
    assert!(split.channels[kit + 1..].iter().all(|c| c.plugin.kind == PluginKind::Sampler));
    assert_eq!(split.patterns[0].notes.get(&split.channels[kit + 2].id).map(Vec::len), Some(2), "the snare's notes go with its channel");
    chord(&mut rig, "ctrl", "Z");
    assert!(project(&rig) == before);

    // Saved as a zipped package, the sounds deleted, and opened again: the kit plays from the package's own files.
    answer(&rig, &dir.join("picked 1"));
    for id in ["menu.file", "menu.file.sub.export", "menu.file.exportZip"] {
        rig.click(id);
    }
    let zip = dir.join("picked 1.zip");
    assert!(zip.is_file(), "{}", rig.app().status);
    std::fs::remove_dir_all(&sounds).unwrap();
    menu(&mut rig, "file", "file.new");
    rig.click("confirm.dontSave");
    assert!(rig.app().session.project.channels.len() == 4);
    answer(&rig, &zip);
    menu(&mut rig, "file", "file.openZip");
    let opened = rig.app().session.project.channels[kit].plugin.clone();
    assert!(opened.kind == PluginKind::DrumPads && opened.params == before.channels[kit].plugin.params, "{}", rig.app().status);
    for (pad, file) in files.into_iter().enumerate() {
        let path = &opened.samples[pad];
        assert!(path.ends_with(file) && std::path::Path::new(path).is_file() && rig.app().session.sample(path).is_some(), "{path}");
    }
    assert!(project(&rig).patterns == before.patterns);
    rig.click("transport.play");
    let beat = 60.0 / f64::from(rig.app().session.project.tempo);
    let bar = listen(&mut rig, beat * 4.0);
    assert!((0..4).all(|n| onset(&bar, beat * f64::from(n))), "the kick and the snare play from the package");
    rig.click("transport.stop");
    let _ = std::fs::remove_dir_all(dir);
}

/// How often `sound` crosses zero going up, a second, over `len` seconds from `from`: its pitch, for a plain wave.
fn pitch(sound: &(Vec<f32>, f64), from: f64, len: f64) -> f64 {
    let (at, n) = ((from * sound.1) as usize, (len * sound.1) as usize);
    let part = &sound.0[at.min(sound.0.len())..(at + n).min(sound.0.len())];
    part.windows(2).filter(|pair| pair[0] < 0.0 && pair[1] >= 0.0).count() as f64 / len
}

/// Turns the knob `id` by `by` of its range (up is more).
fn turn(rig: &mut Rig, id: &str, by: f32) {
    let knob = rig.rect(id).center();
    rig.drag(knob, knob - vec2(0.0, by * 140.0));
}

/// A note of the typing keyboard held for `held` seconds and let go: what is heard for `seconds`.
fn note(rig: &mut Rig, key: &str, held: f64, seconds: f64) -> (Vec<f32>, f64) {
    rig.send("ui.key", json!({"key": key, "action": "down"}));
    let mut sound = listen(rig, held);
    rig.send("ui.key", json!({"key": key, "action": "up"}));
    sound.0.extend(listen(rig, seconds - held).0);
    // Whatever still rings dies away before the next one.
    listen(rig, 3.0);
    sound
}

#[test]
fn journey_10_sound_design_in_the_sampler() {
    use loopcraft_engine::userpresets;
    let (mut rig, dir) = start("journey10", |_| {});
    // Half a second of a bright wave at 220 Hz: a ramp, which has every harmonic.
    let wave = dir.join("sounds").join("saw.wav");
    write_wav(&wave, 24_000, |i| ((i as f32 * 220.0 / 48_000.0).fract() - 0.5) * 0.6);

    // A Sampler from the plugin picker; a click on its display asks for the file.
    rig.key("F8");
    rig.click("picker.plugin.sampler");
    let first = rig.app().session.project.channels.len() - 1;
    let tag = format!("plugin.Channel({first})");
    let plugin = |rig: &Rig, channel: usize| rig.app().session.project.channels[channel].plugin.clone();
    let get = |rig: &Rig, param: &str| plugin(rig, first).get(PluginKind::Sampler.param_index(param).unwrap());
    answer(&rig, &wave);
    rig.click(&format!("{tag}.sample"));
    assert!(plugin(&rig, first).sample.ends_with("saw.wav") && rig.has(&format!("{tag}.edit")), "{}", rig.app().status);
    let plain = note(&mut rig, "Z", 1.2, 1.4);
    assert!(rms(&plain, 0.1, 0.1) > 0.05 && rms(&plain, 0.7, 0.3) < 0.001, "as loaded it plays once through: {}", rms(&plain, 0.7, 0.3));
    assert!((pitch(&plain, 0.1, 0.2) - 220.0).abs() < 6.0, "{}", pitch(&plain, 0.1, 0.2));

    // The Sample page: held notes, a region inside the file, a loop in the region with its ends crossed over.
    let knob = |id: &str| format!("{tag}.{id}");
    rig.click(&knob("one_shot"));
    rig.click(&knob("loop"));
    for (id, by) in [("start", 0.05), ("end", -0.05), ("loop_start", 0.25), ("loop_end", -0.25), ("crossfade", 0.1)] {
        turn(&mut rig, &knob(id), by);
    }
    let near = |rig: &Rig, param: &str, value: f32| (get(rig, param) - value).abs() < 0.04;
    assert!(get(&rig, "one_shot") == 0.0 && get(&rig, "loop") == 1.0 && near(&rig, "start", 0.05) && near(&rig, "end", 0.95), "{}", rig.app().status);
    assert!(
        near(&rig, "loop_start", 0.25) && near(&rig, "loop_end", 0.75) && get(&rig, "crossfade") > 20.0,
        "{} {} {}",
        get(&rig, "loop_start"),
        get(&rig, "loop_end"),
        get(&rig, "crossfade")
    );
    let looped = note(&mut rig, "Z", 1.2, 1.4);
    assert!(rms(&looped, 0.9, 0.2) > 0.05, "the loop sounds on past the end of the file: {}", rms(&looped, 0.9, 0.2));
    // (The crossfade keeps the loop's seam level: no window of it is much louder or softer than the rest.)
    let levels: Vec<f32> = (0..20).map(|n| rms(&looped, 0.2 + 0.05 * f64::from(n), 0.05)).collect();
    let (low, high) = levels.iter().fold((f32::MAX, 0.0f32), |(low, high), level| (low.min(*level), high.max(*level)));
    assert!(high < low * 1.5, "{levels:?}");

    // The Amp page: the note swells in and dies away after the key is let go.
    rig.click(&knob("page.amp"));
    assert!(rig.has(&knob("attack")) && !rig.has(&knob("loop")));
    turn(&mut rig, &knob("attack"), 0.1);
    turn(&mut rig, &knob("release"), 0.1);
    assert!((0.1..0.25).contains(&get(&rig, "attack")) && (0.2..0.5).contains(&get(&rig, "release")), "{} {}", get(&rig, "attack"), get(&rig, "release"));
    let shaped = note(&mut rig, "Z", 1.0, 3.0);
    assert!(rms(&shaped, 0.0, 0.04) < rms(&shaped, 0.3, 0.04) * 0.5, "it swells in: {} then {}", rms(&shaped, 0.0, 0.04), rms(&shaped, 0.3, 0.04));
    let (tail, gone) = (rms(&shaped, 1.05, 0.05), rms(&shaped, 2.5, 0.2));
    assert!(tail > 0.005 && tail < rms(&shaped, 0.8, 0.1) && gone < 0.001, "it dies away: {tail} then {gone}");

    // The Filter page: a low-pass that its envelope opens at the start of the note and lets close.
    rig.click(&knob("page.filter"));
    rig.click(&knob("filter"));
    turn(&mut rig, &knob("cutoff"), -0.7);
    turn(&mut rig, &knob("filter_env"), 0.3);
    turn(&mut rig, &knob("filter_decay"), 0.25);
    assert!(get(&rig, "filter") == 1.0 && near(&rig, "cutoff", 0.3) && get(&rig, "filter_env") > 3.0, "{}", get(&rig, "filter_env"));
    let swept = note(&mut rig, "Z", 1.0, 3.0);
    // How much of a tenth of a second of sound is in its overtones: the level of its curvature against its own.
    let bright = |sound: &(Vec<f32>, f64), from: f64| {
        let part = &sound.0[(from * sound.1) as usize..((from + 0.1) * sound.1) as usize];
        let curved = part.windows(3).map(|w| (w[2] - 2.0 * w[1] + w[0]).powi(2)).sum::<f32>();
        (curved / part.iter().map(|x| x * x).sum::<f32>().max(1e-12)).sqrt()
    };
    assert!(bright(&swept, 0.12) > bright(&swept, 0.85) * 1.5, "the filter closes: {} then {}", bright(&swept, 0.12), bright(&swept, 0.85));
    assert!(bright(&swept, 0.85) < bright(&shaped, 0.85) * 0.7, "and the note is duller than it was: {} {}", bright(&swept, 0.85), bright(&shaped, 0.85));

    // The LFO page: the pitch wavers, four times a second.
    rig.click(&knob("page.lfo"));
    turn(&mut rig, &knob("lfo_pitch"), 0.4);
    assert!(get(&rig, "lfo_pitch") > 3.0);
    let wavering = note(&mut rig, "Z", 1.0, 3.0);
    let pitches: Vec<f64> = (0..10).map(|n| pitch(&wavering, 0.4 + 0.05 * f64::from(n), 0.05)).collect();
    let (low, high) = pitches.iter().fold((f64::MAX, 0.0f64), |(low, high), hz| (low.min(*hz), high.max(*hz)));
    assert!(high > low * 1.3 && low < 215.0 && high > 225.0, "{pitches:?}");
    let steady: Vec<f64> = (0..10).map(|n| pitch(&swept, 0.4 + 0.05 * f64::from(n), 0.05)).collect();
    assert!(steady.iter().all(|hz| (hz - 220.0).abs() < 25.0), "before, it did not: {steady:?}");
    turn(&mut rig, &knob("lfo_pitch"), -1.0);

    // The Pitch page: the note starts an octave up and falls to its pitch.
    rig.click(&knob("page.pitch"));
    turn(&mut rig, &knob("pitch_env"), 0.17);
    turn(&mut rig, &knob("pitch_decay"), 0.1);
    assert!((10.0..20.0).contains(&get(&rig, "pitch_env")) && get(&rig, "pitch_decay") > 0.2, "{} {}", get(&rig, "pitch_env"), get(&rig, "pitch_decay"));
    let falling = note(&mut rig, "Z", 1.0, 3.0);
    let (start, settled) = (pitch(&falling, 0.02, 0.05), pitch(&falling, 0.8, 0.1));
    assert!(start > settled * 1.15 && (settled - 220.0).abs() < 12.0, "{start} Hz then {settled} Hz");

    // Saved as a preset of one's own from the PRESETS bar, and loaded on a second sampler: the same settings.
    rig.click(&knob("presets"));
    rig.click(&knob("presets.menu.save"));
    rig.text("Swell");
    rig.key("Enter");
    assert_eq!(userpresets::of(PluginKind::Sampler, None), ["Swell"], "{}", rig.app().status);
    rig.key("Escape");
    rig.key("F8");
    rig.click("picker.plugin.sampler");
    let second = first + 1;
    let other = format!("plugin.Channel({second})");
    assert!(plugin(&rig, second).params != plugin(&rig, first).params);
    for id in ["presets", "presets.menu.own0", "presets.menu.own0.load"] {
        rig.click(&format!("{other}.{id}"));
        if id == "presets.menu.own0" {
            rig.frames(30);
        }
    }
    assert_eq!(plugin(&rig, second).params, plugin(&rig, first).params, "{}", rig.app().status);
    let _ = std::fs::remove_dir_all(dir);
}

/// The notes the song plays: those of every pattern clip that start inside it, each where it
/// falls in the song with its key. (A drum has no key to compare: which one plays its sound is the
/// instrument's own business.)
fn sounded(project: &Project) -> Vec<(u32, Option<u8>)> {
    let mut notes = Vec::new();
    for clip in project.clips.iter().filter(|clip| !clip.muted) {
        let ClipSource::Pattern { index } = clip.source else { continue };
        for (id, of) in &project.patterns[index].notes {
            let kind = project.channels.iter().find(|c| c.id == *id).map(|c| c.plugin.kind);
            let drum = matches!(kind, Some(PluginKind::DrumSynth | PluginKind::DrumMachine | PluginKind::DrumPads));
            for note in of.iter().filter(|note| !note.muted && note.start >= clip.offset && note.start < clip.offset + clip.len) {
                notes.push((clip.start + note.start - clip.offset, (!drum).then_some(note.key)));
            }
        }
    }
    notes.sort_unstable();
    notes
}

#[test]
fn journey_11_a_song_out_as_midi_and_in_again() {
    let (mut rig, dir) = start("journey11", |_| {});
    // File > Demo songs > First Light, and out through the export dialog as a MIDI file.
    for id in ["menu.file", "menu.file.sub.demoSongs", "menu.file.openDemo"] {
        rig.click(id);
    }
    let demo = project(&rig);
    assert!(demo.clips.len() > 4 && demo.channels.len() > 4, "{}", rig.app().status);
    let file = dir.join("sounds").join("song.mid");
    answer(&rig, &file);
    for id in ["menu.file", "menu.file.sub.export", "menu.file.exportMidi"] {
        rig.click(id);
    }
    assert!(rig.has("export.format.midi") && rig.has("export.go"), "{:?}", seen(&rig, "export."));
    rig.click("export.go");
    finish_jobs(&mut rig);
    assert!(file.is_file() && rig.app().session.view.export.is_none(), "{}", rig.app().status);

    // File > New, then File > Import > MIDI file…: the dialog asks how. A project of its own, a
    // channel a track, a pattern every four bars.
    menu(&mut rig, "file", "file.new");
    if rig.has("confirm.dontSave") {
        rig.click("confirm.dontSave");
    }
    assert!(rig.app().session.project.clips.is_empty());
    answer(&rig, &file);
    for id in ["menu.file", "menu.file.sub.import", "menu.file.importMidi"] {
        rig.click(id);
    }
    assert!(rig.app().session.view.midi_import.is_some() && project(&rig).clips.is_empty(), "the dialog asks before anything is imported");
    for id in ["midiImport.mode.new", "midiImport.split.track", "midiImport.patterns.4", "midiImport.go"] {
        rig.click(id);
    }
    let song = project(&rig);
    assert!(rig.app().session.view.midi_import.is_none() && rig.app().session.song_mode, "{}", rig.app().status);
    // The channels that play in the demo come back by name, with the tempo and every note of the song.
    let playing = |project: &Project| -> Vec<String> {
        let used = |id: u32| {
            project.clips.iter().any(
                |clip| matches!(clip.source, ClipSource::Pattern { index } if project.patterns[index].notes.get(&id).is_some_and(|notes| !notes.is_empty())),
            )
        };
        project.channels.iter().filter(|c| used(c.id)).map(|c| c.name.clone()).collect()
    };
    assert_eq!(playing(&song), playing(&demo), "{}", rig.app().status);
    assert_eq!(song.tempo, demo.tempo);
    assert!(sounded(&song) == sounded(&demo), "the song comes back note for note: {} of {}", sounded(&song).len(), sounded(&demo).len());
    let bar = song.bar_ticks();
    assert!(song.clips.iter().all(|clip| clip.len <= 4 * bar && clip.start % bar == 0), "a pattern every four bars at most");
    // And it plays.
    rig.click("transport.play");
    let heard = listen(&mut rig, 4.0);
    assert!(rig.app().transport.playing && rms(&heard, 0.0, 4.0) > 0.01, "{}", rms(&heard, 0.0, 4.0));
    rig.click("transport.stop");

    // The same file dragged out of the browser onto the piano roll: its notes for the channel shown, in the pattern shown.
    open_sounds(&mut rig, &dir);
    rig.key("F7");
    rig.click("pattern.add");
    let (channel, pattern) = (rig.app().session.channel, rig.app().session.pattern);
    assert!(taken(&rig).is_empty() && pattern == song.patterns.len());
    let (from, to) = (listed(&rig, "song.mid"), rig.rect("piano").center());
    rig.send("ui.drag", json!({"from": from, "to": [to.x, to.y]}));
    // (A file of several tracks: the dialog asks which. All of them, as it stands.)
    assert!(rig.has("midiImport.part") && rig.has("midiImport.mode.pattern"), "{} {:?}", rig.app().status, seen(&rig, "midiImport."));
    rig.click("midiImport.go");
    let now = project(&rig);
    assert_eq!((now.channels.len(), now.clips.len(), now.patterns.len()), (song.channels.len(), song.clips.len(), song.patterns.len() + 1));
    assert_eq!((rig.app().session.channel, rig.app().session.pattern), (channel, pattern));
    assert_eq!(taken(&rig).len(), sounded(&demo).len(), "{}", rig.app().status);
    let _ = std::fs::remove_dir_all(dir);
}

/// What the transport's position display reads: `bar:step:tick`.
pub(super) fn position(rig: &Rig) -> String {
    let shown = rig.value("transport.position").unwrap_or_default();
    shown.trim_start_matches("Position in bars: ").to_string()
}

/// The pitch of the metronome's click that falls `at` seconds into `sound`, if there is one.
pub(super) fn click(sound: &(Vec<f32>, f64), at: f64) -> Option<f64> {
    let starts = (0..30).map(|ms| at - 0.01 + f64::from(ms) / 1000.0).find(|from| *from >= 0.0 && rms(sound, *from, 0.003) > 0.01)?;
    Some(pitch(sound, starts + 0.003, 0.005))
}

#[test]
fn journey_12_an_arrangement_through_changes_of_metre_and_tempo() {
    use loopcraft_project::MarkerKind;
    let (mut rig, dir) = start("journey12", |_| {});
    // (A wide window: twelve bars of the playlist in sight.)
    resize(&mut rig, 2560.0, 900.0);
    let begin = project(&rig);
    // Eight bars of the (still empty) pattern laid along the first track: the song the changes are made in.
    rig.click("playlist.tool.paint");
    let (grid, y, zoom) = (rig.rect("playlist.grid"), rig.rect("playlist.track0.name").center().y, rig.app().playlist.px_per_tick());
    rig.drag(pos2(grid.left() + 3.0, y), pos2(grid.left() + 3000.0 * zoom, y));
    rig.click("playlist.tool.draw");
    assert_eq!((clips(&rig).len(), project(&rig).song_len()), (8, 3072));
    let signatures = |rig: &Rig| {
        let markers = &rig.app().session.project.markers;
        markers.iter().filter(|m| m.kind == MarkerKind::Signature).map(|m| (m.tick, m.name.clone())).collect::<Vec<_>>()
    };

    // The key in the playlist's tool strip opens the lane under the ruler. Its menu adds a change
    // of signature where it was opened, on the nearest bar line: 3/4 from bar 5, 7/8 from bar 9.
    rig.click("playlist.tempoLane");
    let (lane, ppt) = (rig.rect("playlist.tempo"), rig.app().playlist.px_per_tick());
    let at = |tick: f32| pos2(lane.left() + tick * ppt, lane.center().y);
    assert!(at(3400.0).x < lane.right(), "the lane shows twelve bars: {ppt} points a tick in {lane:?}");
    for (tick, signature) in [(1500.0, "3/4"), (2700.0, "7/8")] {
        rig.pick(at(tick), "playlist.tempo.menu", "signature");
        rig.text(signature);
        rig.key("Enter");
    }
    assert_eq!(signatures(&rig), [(1536, "3/4".to_string()), (2688, "7/8".to_string())], "{}", rig.app().status);

    // A tempo change in bar 3 makes the tempo clip, flat; a click high on the clip in the playlist is a faster tempo from bar 5.
    rig.pick(at(770.0), "playlist.tempo.menu", "tempo");
    let points = |rig: &Rig| rig.app().session.project.automation[0].points.iter().map(|p| (p.tick, p.value)).collect::<Vec<_>>();
    assert!(points(&rig).len() == 3 && points(&rig)[1].0 == 768 && points(&rig).iter().all(|p| p.1 == points(&rig)[0].1), "{:?}", points(&rig));
    let clip = rig.rect("playlist.clip.8");
    rig.click_at(pos2(at(1536.0).x, clip.top() + clip.height() * 0.25), json!({}));
    let tempo = |rig: &Rig, tick: f64| loopcraft_engine::midiio::tempo_at(&rig.app().session.project, tick);
    assert!(points(&rig).len() == 4 && tempo(&rig, 1536.0) > tempo(&rig, 700.0) + 20.0, "{:?} {}", points(&rig), tempo(&rig, 1536.0));
    assert_eq!(tempo(&rig, 700.0), f64::from(begin.tempo));
    let song = project(&rig);
    let end = song.song_len();
    assert!(end >= 3072, "the tempo clip is as long as the bars in sight: {end}");

    // The ruler counts bars by the signature in force: a click on it puts the playhead there, and the transport reads the bar.
    rig.click("transport.mode");
    let ruler = rig.rect("playlist.ruler").center().y;
    for (tick, reads) in [(1536, "5:01:00"), (1536 + 288, "6:01:00"), (2688, "9:01:00"), (2688 + 336, "10:01:00"), (384, "2:01:00")] {
        rig.click_at(pos2(at(tick as f32).x + 1.0, ruler), json!({}));
        assert_eq!((rig.app().transport.tick, position(&rig).as_str()), (f64::from(tick), reads));
    }

    // Played from the start with the metronome on, the read-out follows the playhead through the changes…
    rig.click_at(pos2(at(0.0).x + 1.0, ruler), json!({}));
    rig.click("options.metronome");
    assert!(rig.app().session.metronome && rig.app().transport.tick == 0.0);
    rig.click("transport.play");
    let bars = song.bars();
    let mut seen_bars = Vec::new();
    for _ in 0..40 {
        let tick = rig.send("harness.advance", json!({"seconds": 0.45}))["tick"].as_f64().unwrap();
        rig.frames(2);
        let shown = rig.app().transport.tick as u32;
        let (bar, beat, _) = bars.locate(shown);
        assert!(position(&rig).starts_with(&format!("{}:", bar + 1)), "at {tick} the transport reads {} in bar {} beat {beat}", position(&rig), bar + 1);
        seen_bars.push(bar + 1);
        if !rig.app().transport.playing || seen_bars.len() > 2 && seen_bars[seen_bars.len() - 1] < seen_bars[seen_bars.len() - 2] {
            break;
        }
    }
    assert!(seen_bars.iter().any(|bar| (5..9).contains(bar)) && seen_bars.iter().any(|bar| *bar >= 9), "{seen_bars:?}");
    rig.click("transport.stop");

    // …and its clicks are high on the bar lines as they now are, low on the beats between, at the times the tempo curve makes.
    rig.click_at(pos2(at(0.0).x + 1.0, ruler), json!({}));
    rig.click("transport.play");
    let secs = |tick: u32| loopcraft_audio::song_secs(&song, f64::from(tick));
    let heard = listen(&mut rig, secs(end - 24));
    rig.click("transport.stop");
    assert!(secs(1536) > secs(2688) - secs(1536), "the bars are shorter and faster after the change: {} {}", secs(1536), secs(2688));
    let high = |tick: u32| click(&heard, secs(tick)).is_some_and(|hz| hz > 1400.0);
    let low = |tick: u32| click(&heard, secs(tick)).is_some_and(|hz| (600.0..1100.0).contains(&hz));
    for bar in [0, 384, 768, 1152, 1536, 1824, 2112, 2400, 2688, 3024] {
        assert!(high(bar), "a high click on the bar line at {bar}: {:?}", click(&heard, secs(bar)));
    }
    // (Tick 1920 was a bar line in 4/4; a beat of 7/8 is an eighth.)
    for beat in [96, 480, 1536 + 96, 1920, 2688 + 48, 2688 + 96] {
        assert!(low(beat), "a low click on the beat at {beat}: {:?}", click(&heard, secs(beat)));
    }
    let level = |tick: u32| rms(&heard, secs(tick), 0.005);
    assert!(level(1536 + 48) < 0.006 && level(2688 + 24) < 0.006, "nothing between the beats: {} {}", level(1536 + 48), level(2688 + 24));

    // A signature's flag is dragged along the lane by bars; the change after it moves on to the next bar line.
    // (Its key is its index in the project's markers: the 3/4 is the first.)
    let flag = rig.rect("playlist.tempo.signature.marker.0").center();
    rig.drag(flag, flag + vec2(384.0 * ppt, 0.0));
    assert_eq!(signatures(&rig), [(1920, "3/4".to_string()), (2784, "7/8".to_string())], "{}", rig.app().status);

    // And all of it is undone, step by step, to the project it began as.
    let steps = undo_all(&mut rig);
    assert!(project(&rig) == begin && steps >= 5, "{steps} steps");
    let _ = std::fs::remove_dir_all(dir);
}

/// What one press of a key changes the number `field` of the note tool `tool` by.
fn step_of(tool: &str, field: &str) -> f64 {
    let tool = crate::pianotools::TOOLS.iter().find(|of| of.id == tool).unwrap_or_else(|| panic!("no note tool {tool}"));
    match tool.fields.iter().find(|(key, ..)| *key == field) {
        Some((_, _, crate::pianotools::Input::Number(_, _, _, step))) => *step,
        _ => panic!("{} has no number {field}", tool.id),
    }
}

/// Types `value` into the field `field` of the open tool dialog (`piano.dialog.<field>`).
fn type_into(rig: &mut Rig, field: &str, value: f64) {
    rig.click(&format!("piano.dialog.{field}"));
    chord(rig, "ctrl", "A");
    rig.text(&value.to_string());
    rig.key("Enter");
}

/// Opens the menu of clip `clip` of the playlist (Alt+right-click, which a clip of any width takes) and picks `item`.
fn clip_menu(rig: &mut Rig, clip: usize, item: &str) {
    let shown = rig.rect(&format!("playlist.clip.{clip}"));
    rig.click_at(pos2(shown.left() + shown.width().min(10.0) / 2.0, shown.bottom() - 5.0), json!({"button": "secondary", "alt": true}));
    rig.click(&format!("playlist.menu.{item}"));
}

#[test]
fn journey_13_audio_edited_in_the_arrangement() {
    let (mut rig, dir) = start("journey13", |_| {});
    // Two seconds of sound: four bursts of a 440 Hz tone, half a second apart, with silence between.
    let burst = |i: u32| if i % 24_000 < 4_800 { (i as f32 * TAU * 440.0 / 48_000.0).sin() * 0.5 * (1.0 - (i % 24_000) as f32 / 4_800.0) } else { 0.0 };
    write_wav(&dir.join("sounds").join("hits.wav"), 96_000, burst);
    open_sounds(&mut rig, &dir);
    let file = listed(&rig, "hits.wav");
    let track = |rig: &Rig, n: usize| rig.rect(&format!("playlist.track{n}.name")).center().y;
    let clip = |rig: &Rig, n: usize| rig.app().session.project.clips[n].clone();
    let count = |rig: &Rig| rig.app().session.project.clips.len();
    let left = rig.rect("playlist.grid").left();
    rig.send("ui.drag", json!({"from": file, "to": [left + 3.0, track(&rig, 0)]}));
    let whole = clip(&rig, 0);
    let ppt = rig.rect("playlist.clip.0").width() / whole.len as f32;
    assert!(matches!(whole.source, ClipSource::Audio { .. }) && whole.len > 300, "{whole:?} {}", rig.app().status);

    // A second clip of it (Duplicate), dragged back over the end of the first: Crossfade, from the menu.
    clip_menu(&mut rig, 0, "duplicate");
    let second = rig.rect("playlist.clip.1");
    let hold = pos2(second.center().x, second.bottom() - 6.0);
    rig.drag(hold, hold - vec2(96.0 * ppt, 0.0));
    let overlap = whole.len - clip(&rig, 1).start;
    assert!((60..=130).contains(&overlap), "{overlap}");
    rig.click_at(hold - vec2(96.0 * ppt, 0.0), json!({}));
    clip_menu(&mut rig, 1, "crossfade");
    assert_eq!((clip(&rig, 0).audio.fade_out, clip(&rig, 1).audio.fade_in), (overlap, overlap), "{}", rig.app().status);

    // Shift+drag on its end stretches the second clip; its menu's dialog tunes it three semitones up.
    let second = rig.rect("playlist.clip.1");
    let end = pos2(second.right() - 1.0, second.bottom() - 6.0);
    rig.send("ui.drag", json!({"from": [end.x, end.y], "to": [end.x + 96.0 * ppt, end.y], "shift": true}));
    let stretched = clip(&rig, 1);
    assert!(stretched.audio.stretch > 1.1 && stretched.len > whole.len + 48, "{:?} {}", stretched.audio, rig.app().status);
    clip_menu(&mut rig, 1, "pitch");
    let up = 3.0 * step_of("clipPitch", "transpose");
    type_into(&mut rig, "transpose", up);
    assert!(rig.has("piano.dialog.go"), "committing the transpose field keeps the pitch dialog open");
    assert_eq!(clip(&rig, 1).audio.transpose, stretched.audio.transpose, "the field commit leaves the clip unchanged");
    rig.key("Enter");
    assert!(!rig.has("piano.dialog.go"), "a second Enter applies the pitch dialog");
    let tuned = clip(&rig, 1);
    assert_eq!((f64::from(tuned.audio.transpose), tuned.audio.stretch, tuned.len), (up, stretched.audio.stretch, stretched.len), "{}", rig.app().status);

    // Split at the playhead: the ruler sets it (in song mode), Ctrl+E cuts the selected clip there.
    let first = rig.rect("playlist.clip.0");
    rig.click("transport.mode");
    rig.click_at(pos2(left + 192.0 * ppt + 1.0, rig.rect("playlist.ruler").center().y), json!({}));
    rig.click_at(pos2(first.left() + 6.0, first.bottom() - 6.0), json!({}));
    chord(&mut rig, "ctrl", "E");
    let parts: Vec<_> = rig.app().session.project.clips.iter().map(|c| (c.start, c.len, c.offset)).collect();
    assert!(parts.len() == 3 && parts.contains(&(0, 192, 0)) && parts.contains(&(192, whole.len - 192, 192)), "{parts:?}");

    // Ctrl+Alt+drag slides the sound under the first part, which stays where it is. (A clip of the
    // whole sound has nothing to slide: there is no more of it either side.)
    let grab = pos2(first.left() + 96.0 * ppt, first.bottom() - 6.0);
    rig.send("ui.drag", json!({"from": [grab.x, grab.y], "to": [grab.x - 48.0 * ppt, grab.y], "ctrl": true, "alt": true}));
    let slipped = clip(&rig, 0);
    assert!((30..=60).contains(&slipped.offset) && (slipped.start, slipped.len) == (0, 192), "{slipped:?} {}", rig.app().status);

    // The sound again on the second track: Chop at transients… cuts it at its four hits.
    rig.send("ui.drag", json!({"from": file, "to": [left + 3.0, track(&rig, 1)]}));
    assert_eq!((count(&rig), clip(&rig, 3).track), (4, 1));
    clip_menu(&mut rig, 3, "chop");
    rig.click("piano.dialog.go");
    let chopped: Vec<_> = rig.app().session.project.clips.iter().filter(|c| c.track == 1).map(|c| (c.start, c.len)).collect();
    let quarter = whole.len / 4;
    assert!(chopped.len() == 4 && chopped.iter().map(|part| part.1).sum::<u32>() == whole.len, "{chopped:?} {}", rig.app().status);
    assert!(chopped.iter().enumerate().all(|(n, part)| part.0.abs_diff(n as u32 * quarter) <= 6), "a part a hit: {chopped:?}");

    // And on the third: Strip silence… leaves the four hits and drops what lies between.
    rig.send("ui.drag", json!({"from": file, "to": [left + 3.0, track(&rig, 2)]}));
    let fresh = count(&rig) - 1;
    assert_eq!(clip(&rig, fresh).track, 2);
    clip_menu(&mut rig, fresh, "stripSilence");
    rig.click("piano.dialog.go");
    let kept: Vec<_> = rig.app().session.project.clips.iter().filter(|c| c.track == 2).map(|c| (c.start, c.len)).collect();
    assert!(kept.len() == 4 && kept.iter().all(|part| part.1 < quarter * 2 / 3), "{kept:?} {}", rig.app().status);
    assert!(kept.iter().map(|part| part.1).sum::<u32>() < whole.len / 2, "the silence is gone: {kept:?}");

    // The first track frozen from its menu: its clips stay, muted, under one clip of the rendered audio. Unfrozen, the project is as it was.
    chord(&mut rig, "alt", "F8");
    let before = project(&rig);
    let name = pos2(rig.rect("playlist.track0.name").center().x, track(&rig, 0));
    rig.pick(name, "playlist.track0.menu", "freeze");
    finish_jobs(&mut rig);
    let frozen = project(&rig);
    let on_track: Vec<_> = frozen.clips.iter().filter(|c| c.track == 0).collect();
    assert!(on_track.len() == 4 && on_track.iter().filter(|c| c.muted).count() == 3 && on_track.iter().all(|c| c.audio.frozen != 0), "{}", rig.app().status);
    rig.click("transport.play");
    let heard = listen(&mut rig, 1.0);
    rig.click("transport.stop");
    assert!(rms(&heard, 0.0, 1.0) > 0.01, "the frozen track sounds: {}", rms(&heard, 0.0, 1.0));
    rig.pick(name, "playlist.track0.menu", "unfreeze");
    assert!(project(&rig) == before, "{}", rig.app().status);

    // Consolidate to audio with a tail: the dialog's Tail two of its steps long, the render in the background, one longer clip in place of the hits.
    let hit = rig.app().session.project.clips.iter().position(|c| c.track == 2).unwrap();
    let was = clip(&rig, hit);
    clip_menu(&mut rig, hit, "consolidate");

    let tail = 2.0 * step_of("consolidate", "tail");
    type_into(&mut rig, "tail", tail);
    rig.click("piano.dialog.go");
    finish_jobs(&mut rig);
    let now = project(&rig);
    let made: Vec<_> = now.clips.iter().filter(|c| c.track == 2 && c.start == was.start).collect();
    let tail_long = (f64::from(now.tempo) / 60.0 * 96.0 * tail) as u32;
    assert!(made.len() == 1 && now.clips.len() == before.clips.len(), "{} {}", now.clips.len(), rig.app().status);
    assert!(made[0].len >= was.len && made[0].len <= was.len + tail_long + 2, "{} ticks became {}", was.len, made[0].len);
    let _ = std::fs::remove_dir_all(dir);
}

/// The effect list of the selected mixer track's slot `slot`, and `kind` picked in it.
fn add_effect(rig: &mut Rig, slot: usize, kind: &str) {
    rig.click(&format!("mixer.slot{slot}"));
    rig.click(&format!("mixer.slot{slot}.menu.{kind}"));
}

/// What the mixer's peak read-outs tell, first track first: the level each holds, in dB.
fn peaks(rig: &Rig) -> Vec<String> {
    rig.keys("mixer.").into_iter().filter(|key| key.ends_with(".peak")).filter_map(|key| rig.value(&key)).collect()
}

/// The level a peak read-out tells, in dB.
fn level(read: &str) -> Option<f32> {
    read.trim_end_matches("dB").trim().trim_start_matches('+').parse().ok()
}

/// How many peak read-outs of the mixer say that their track clipped: they hold a level over 0 dB.
fn clipped(rig: &Rig) -> usize {
    peaks(rig).iter().filter(|read| level(read).is_some_and(|db| db > 0.0)).count()
}

#[test]
fn journey_14_mixing_in_depth() {
    use loopcraft_project::{Target, loudness};
    let (mut rig, dir) = start("journey14", |_| {});
    // A kick on one and three, hats on every second step, each on a mixer track of its own.
    for step in [0, 8] {
        rig.click(&format!("rack.0.step{step}"));
    }
    let hat = rig.rect("rack.2.name").center();
    rig.pick(hat, "rack.2.menu", "fillEach2Steps");
    let mixer = |rig: &Rig, insert: usize| rig.app().session.project.mixer[insert].clone();
    let step = 15.0 / f64::from(rig.app().session.project.tempo);
    // One bar of the pattern: how loud the hat is two steps after the kick, and six.
    let bar = |rig: &mut Rig| {
        rig.click("transport.play");
        let heard = listen(rig, step * 16.0);
        rig.click("transport.stop");
        (rms(&heard, step * 2.0, 0.04), rms(&heard, step * 6.0, 0.04))
    };

    // A Peak Controller on the kick's track, the track itself muted in the mix: the hats play alone, each as loud as the last.
    rig.click("mixer.1.select");
    add_effect(&mut rig, 0, "peak-controller");
    let window = "plugin.Effect(1, 0)";
    rig.click(&format!("{window}.mute"));
    let (near, far) = bar(&mut rig);
    assert!(near > 0.005 && (near / far - 1.0).abs() < 0.2, "the hats alone: {near} {far}");
    // LINK TO…, then the next fader that moves is what it drives: the hats' track ducks under the kick.
    rig.click(&format!("{window}.link"));
    assert_eq!(rig.app().session.controllers.linking, Some((1, 0)));
    let fader = rig.rect("mixer.3.volume.thumb").center();
    rig.drag(fader, fader - vec2(0.0, 3.0));
    let link = mixer(&rig, 1).effects[0].link.clone();
    assert!(matches!(link, Some(Target::InsertVolume { insert: 3 })) && rig.app().session.controllers.linking.is_none(), "{link:?} {}", rig.app().status);
    rig.frames(2);
    let name = loopcraft_engine::controllers::target_name(&rig.app().session, link.as_ref().unwrap());
    let tree = rig.tree();
    let button = rig.rect(&format!("{window}.link"));
    let shown = tree.keys().into_iter().any(|node| {
        tree.name_of(node) == Some(name.as_str()) && tree.bounds_of(node).is_some_and(|r| r.left() >= button.right() && button.y_range().contains(r.center().y))
    });
    assert!(shown, "the controller's Link row must show its target {name}");
    let (near, far) = bar(&mut rig);
    assert!(near < far * 0.6, "the hat is ducked after the kick: {near} against {far}");

    // The kick's track is sent to track 4's sidechain and its fader gets an automation clip; then the
    // track moves one to the right, and all of it goes with it.
    let send = rig.rect("mixer.4.send").center();
    rig.pick(send, "mixer.4.send.menu", "sidechainToThisTrack");
    let fader = rig.rect("mixer.1.volume").center();
    rig.pick(fader, "mixer.1.volume.menu", "createAutomationClip");
    assert_eq!(project(&rig).automation[0].target, Target::InsertVolume { insert: 1 }, "{}", rig.app().status);
    let head = rig.rect("mixer.1.select").center();
    rig.pick(head, "mixer.1.menu", "moveRight");
    let moved = project(&rig);
    assert_eq!((moved.channels[0].insert, moved.channels[1].insert, moved.channels[2].insert), (2, 1, 3), "{}", rig.app().status);
    assert_eq!(moved.mixer[2].sends.iter().map(|s| (s.to, s.sidechain)).collect::<Vec<_>>(), [(4, true)]);
    assert!(moved.mixer[1].sends.is_empty() && moved.mixer[1].effects.is_empty());
    assert_eq!(
        (moved.automation[0].target.clone(), moved.mixer[2].effects[0].link.clone()),
        (Target::InsertVolume { insert: 2 }, Some(Target::InsertVolume { insert: 3 }))
    );
    assert_eq!(rig.app().plugin_windows, [crate::PluginTarget::Effect(2, 0)], "the effect's window follows it");
    let (near, far) = bar(&mut rig);
    assert!(near < far * 0.6, "it ducks as before: {near} against {far}");

    // Copy state to: another track gets its effects and settings. Saved to a file and loaded on a third, the same.
    let head = rig.rect("mixer.2.select").center();
    rig.click_at(head, json!({"button": "secondary"}));
    rig.click("mixer.2.menu.copyTo");
    rig.click("mixer.2.menu.copyTo5");
    let same = |rig: &Rig, insert: usize| {
        let (from, to) = (mixer(rig, 2), mixer(rig, insert));
        to.effects.iter().map(|fx| &fx.plugin).eq(from.effects.iter().map(|fx| &fx.plugin)) && to.volume == from.volume && !to.effects.is_empty()
    };
    assert!(same(&rig, 5), "{}", rig.app().status);
    answer(&rig, &dir.join("picked 1"));
    rig.pick(head, "mixer.2.menu", "saveState");
    let state = std::fs::read_dir(&dir).unwrap().filter_map(|entry| Some(entry.ok()?.path())).find(|path| path.is_file());
    let state = state.unwrap_or_else(|| panic!("no state file was written: {}", rig.app().status));
    answer(&rig, &state);
    let head = rig.rect("mixer.6.select").center();
    rig.pick(head, "mixer.6.menu", "loadState");
    assert!(same(&rig, 6), "{}", rig.app().status);
    rig.key("Escape");

    // The clap, far too loud (a Stereo Imager's gain turned up on its track): the track's peak
    // read-out holds what it reached, in dB, and says that it clipped until it is clicked.
    for step in [4, 12] {
        rig.click(&format!("rack.1.step{step}"));
    }
    rig.click("mixer.1.select");
    add_effect(&mut rig, 0, "widener");
    turn(&mut rig, "plugin.Effect(1, 0).gain", 0.6);
    rig.key("Escape");
    let peaks = |rig: &Rig| -> Vec<String> { peaks(rig).into_iter().take(3).collect() };
    assert_eq!(clipped(&rig), 0);
    rig.click("transport.play");
    // Played on well past the clap's hits (four beats at a time): the meters hold the loudest
    // since the screen last looked, so a hit between two frames still shows and is flagged.
    rig.send("harness.advance", json!({"seconds": step * 4.0}));
    rig.send("harness.advance", json!({"seconds": step * 4.0}));
    rig.click("transport.stop");
    let held = peaks(&rig);
    assert!(clipped(&rig) >= 1 && held.get(1).and_then(|read| level(read)).is_some_and(|db| db > 0.0), "the clap went over: {held:?}");
    rig.frames(8);
    assert_eq!(peaks(&rig), held, "the peak is held after the sound has gone");
    for insert in 0..3 {
        rig.click(&format!("mixer.{insert}.peak"));
    }
    assert!(clipped(&rig) == 0 && peaks(&rig) != held, "a click on the read-out resets it: {:?}", peaks(&rig));

    // On the master: a Maximizer that looks ahead, and a loudness meter after it that reads while the song plays.
    rig.click("mixer.0.select");
    add_effect(&mut rig, 0, "maximizer");
    turn(&mut rig, "plugin.Effect(0, 0).lookahead", 0.5);
    let ahead = mixer(&rig, 0).effects[0].plugin.get(PluginKind::Maximizer.param_index("lookahead").unwrap());
    assert!(ahead > 5.0, "{ahead}");
    rig.key("Escape");
    add_effect(&mut rig, 1, "loudness");
    rig.click("transport.play");
    for _ in 0..6 {
        rig.send("harness.advance", json!({"seconds": 0.5}));
    }
    let read = rig.app().heard.spectra.iter().find(|(insert, slot, _)| (*insert, *slot) == (0, 1)).map(|(.., read)| read.clone()).unwrap_or_default();
    rig.click("transport.stop");
    assert!(read.len() == loudness::READINGS && read[..3].iter().all(|lufs| *lufs > loudness::FLOOR && *lufs < 0.0), "the meter reads: {read:?}");
    rig.key("Escape");

    // The pattern exported in floating point: no sample is over the Maximizer's ceiling.
    answer(&rig, &dir.join("picked 2"));
    chord(&mut rig, "ctrl", "R");
    for id in ["export.mode.pattern", "export.bits.32", "export.go"] {
        rig.click(id);
    }
    finish_jobs(&mut rig);
    let file = std::fs::read_dir(&dir).unwrap().filter_map(|entry| Some(entry.ok()?.path())).find(|path| path.extension().is_some_and(|ext| ext == "wav"));
    let (exported, _, secs) = read_wav(&file.unwrap_or_else(|| panic!("no file was exported: {}", rig.app().status)));
    let ceiling = 10f32.powf(-0.3 / 20.0);
    assert!(secs > 1.0 && peak(&exported) <= ceiling + 0.002 && peak(&exported) > 0.8, "peak {} under a ceiling of {ceiling}", peak(&exported));
    let _ = std::fs::remove_dir_all(dir);
}

/// Picks `entry` (`menu.<command id>`) of the main menu `bar` by the keyboard alone: F10 onto the
/// menu bar, the arrows along it and into the menu, the row's access letter, F10 off.
///
/// Production's menus moved the highlight to the next row starting with a typed letter and Enter
/// picked it. The framework's menus give every row a letter of its own (its mnemonic, which the
/// access tree tells), and that letter picks the row at once (L-192).
fn by_keys(rig: &mut Rig, bar: &str, entry: &str) {
    rig.key("F10");
    for _ in 0..8 {
        if on(rig) == format!("menu.{bar}") {
            break;
        }
        rig.key("ArrowRight");
    }
    rig.key("ArrowDown");
    let tree = rig.tree();
    let letter = tree.find_key(entry).into_iter().find_map(|node| tree.access_key_of(node));
    let letter = letter.unwrap_or_else(|| panic!("{entry} has an access letter among {:?}", rig.keys(&format!("menu.{bar}."))));
    rig.key(&letter.to_ascii_uppercase().to_string());
    // A keyboard left on the menu bar comes off it with F10.
    if on(rig).starts_with("menu.") {
        rig.key("F10");
    }
}

#[test]
fn journey_15_recording_with_its_options() {
    use loopcraft_engine::recopts::LeadIn;
    let (mut rig, dir) = start("journey15", |_| {});
    let options = |rig: &Rig| rig.app().session.record;
    let beat = |rig: &Rig| 60.0 / f64::from(rig.app().session.project.tempo);

    // The count-in, from the Options menu by keys: Record armed (Shift+R), Space: a bar is counted while the song waits.
    by_keys(&mut rig, "options", "menu.options.precount");
    assert!(options(&rig).precount, "{}", rig.app().status);
    chord(&mut rig, "shift", "R");
    rig.key("Space");
    assert_eq!((advance(&mut rig, 3.0), rig.app().lead), (0, LeadIn::Count));
    assert_eq!((advance(&mut rig, 1.5), rig.app().lead), (48, LeadIn::None));
    hold(&mut rig, "X", 1.0);
    rig.key("Space");
    assert_eq!(taken(&rig), [(48, 62, 96)], "{}", rig.app().status);
    // Tools > Macros > Cancel recording, by mouse, after the next take: it is thrown away.
    rig.key("Space");
    advance(&mut rig, 4.5);
    hold(&mut rig, "C", 1.0);
    assert_eq!(taken(&rig).len(), 2, "{}", rig.app().status);
    for id in ["menu.tools", "menu.tools.sub.macros", "menu.transport.cancelRecording"] {
        rig.click(id);
    }
    assert!(!rig.app().transport.playing && taken(&rig) == [(48, 62, 96)], "the take is gone: {:?} {}", taken(&rig), rig.app().status);
    by_keys(&mut rig, "options", "menu.options.precount");
    assert!(!options(&rig).precount);

    // Start on input: Play arms the song, which waits for the first note; that note is the first of the take.
    by_keys(&mut rig, "options", "menu.options.startOnInput");
    assert!(options(&rig).start_on_input && rig.app().recording);
    rig.key("Space");
    assert_eq!(advance(&mut rig, 2.0), 0, "the song waits");
    hold(&mut rig, "B", 1.0);
    let at = advance(&mut rig, 0.5);
    assert!((140..=148).contains(&at), "the note started the song: {at} {}", rig.app().status);
    rig.key("Space");
    assert!(taken(&rig).contains(&(0, 67, 96)), "{:?} {}", taken(&rig), rig.app().status);
    by_keys(&mut rig, "options", "menu.options.startOnInput");
    assert!(!options(&rig).start_on_input);

    // Blend off, loop record on: each lap replaces what it passes over.
    by_keys(&mut rig, "options", "menu.options.blendNotes");
    assert!(!options(&rig).blend_notes && options(&rig).loop_record);
    rig.key("Space");
    advance(&mut rig, 2.0);
    hold(&mut rig, "Z", 1.0);
    // The second lap, whole: a single note on its second beat.
    assert_eq!(advance(&mut rig, 1.0 + 1.0), 96);
    hold(&mut rig, "N", 0.5);
    assert_eq!(advance(&mut rig, 2.5 + 0.5), 48);
    rig.key("Space");
    assert_eq!(taken(&rig), [(96, 69, 48)], "{}", rig.app().status);
    by_keys(&mut rig, "options", "menu.options.blendNotes");

    // Step edit, by keys too: with Record armed and the song standing, a key is a note at the cursor and Period a rest.
    by_keys(&mut rig, "options", "menu.options.stepEdit");
    assert!(options(&rig).step_edit);
    for key in ["Z", "Period", "X"] {
        rig.key(key);
    }
    let stepped = taken(&rig);
    assert!(stepped.len() == 3 && stepped.contains(&(0, 60, 24)) && stepped.contains(&(48, 62, 24)), "{stepped:?} {}", rig.app().status);
    by_keys(&mut rig, "options", "menu.options.stepEdit");

    // Record automation (Record is armed still): a knob turned while the song plays is written as a
    // clip, a point a sixteenth at most. (The song: four bars of the pattern, painted in the playlist, and L.)
    by_keys(&mut rig, "options", "menu.options.recordAutomation");
    assert!(options(&rig).record_automation, "{}", rig.app().status);
    rig.click("playlist.tool.paint");
    let (grid, y) = (rig.rect("playlist.grid"), rig.rect("playlist.track0.name").center().y);
    rig.drag(pos2(grid.left() + 3.0, y), pos2(grid.left() + 1500.0 * rig.app().playlist.px_per_tick(), y));
    rig.click("playlist.tool.draw");
    rig.key("L");
    rig.key("Space");
    let knob = rig.rect("rack.0.volume").center();
    // The pointer turns the knob down a little each frame while the song plays a twentieth of a second. The pass's
    // newest point holds the hand's level wherever it is, within a sixteenth of the point before (L-212): the hand
    // lets go, after forty moves, on the first frame whose point stays, so where the pass ends does not depend on
    // how the frames fall.
    let written = |rig: &Rig| rig.app().session.project.automation.first().map_or_else(Vec::new, |clip| clip.points.iter().map(|p| p.tick).collect::<Vec<_>>());
    // The clip's own last point ends the list; the pass's newest point and the one before it come just before it.
    let stays = |rig: &Rig| {
        let t = written(rig);
        t.len() > 3 && t[t.len() - 2] - t[t.len() - 3] >= 24
    };
    rig.send("ui.pointer_down", json!({"x": knob.x, "y": knob.y}));
    let mut moves = 0;
    while moves < 40 || !stays(&rig) {
        assert!(moves < 60, "the pass never ended on a point that stays: {:?}", written(&rig));
        drop(rig.post("harness.advance", json!({"seconds": 0.05})));
        rig.frames(1);
        moves += 1;
        rig.send("ui.move", json!({"x": knob.x, "y": knob.y + 1.5 * moves as f32}));
    }
    rig.send("ui.pointer_up", json!({"x": knob.x, "y": knob.y + 1.5 * moves as f32}));
    rig.key("Space");
    let automation = &rig.app().session.project.automation;
    assert_eq!(automation.len(), 1, "{}", rig.app().status);
    let points: Vec<_> = automation[0].points.iter().map(|p| (p.tick, p.value)).collect();
    let sixteenths = (f64::from(moves) * 0.05 / beat(&rig) * 4.0) as usize;
    assert!(points.len() >= 4 && points.len() <= sixteenths + 3, "{} points for {sixteenths} sixteenths", points.len());
    // (The clip's own last point stays where it was; the last point of the pass holds its level until there.)
    let pass = &points[..points.len() - 1];
    assert!(pass.windows(2).all(|pair| pair[0].0 < pair[1].0 && pair[0].1 >= pair[1].1), "a fall, in order: {points:?}");
    assert!(pass.windows(2).skip(2).all(|pair| pair[1].0 - pair[0].0 >= 24), "thinned to a sixteenth: {points:?}");
    let held = &automation[0].points[points.len() - 2];
    assert!(held.mode == loopcraft_project::CurveMode::Hold && pass[pass.len() - 1].1 < pass[0].1 - 0.2, "{points:?}");
    // The whole pass is one undo step.
    chord(&mut rig, "ctrl", "Z");
    assert!(rig.app().session.project.automation.is_empty(), "{}", rig.app().status);
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn journey_16_templates_patterns_markers_demos_and_recent_projects() {
    use loopcraft_engine::templates::TEMPLATES;
    let (mut rig, dir) = start("journey16", |session| session.view.welcome = true);
    let welcome = |rig: &mut Rig| {
        if !rig.app().session.view.welcome {
            menu(rig, "help", "help.welcome");
        }
        assert!(rig.has("welcome.start.0"), "{}", rig.app().status);
    };

    // Each starter template from the welcome window's first column: the project it is, and the window gone.
    let mut made: Vec<Project> = Vec::new();
    for (n, template) in TEMPLATES.iter().enumerate() {
        welcome(&mut rig);
        rig.click(&format!("welcome.start.{}", n + 1));
        assert!(!rig.app().session.view.welcome, "{}: {}", template.title, rig.app().status);
        let now = project(&rig);
        assert!(now == (template.build)() && !rig.app().session.dirty, "{} is what it promises", template.title);
        assert!(made.iter().all(|other| *other != now));
        made.push(now);
    }

    // A new empty project, a beat in its pattern, and the pattern selector's list: a line's menu
    // renames it, colours it, clones it, splits it by channel, merges and deletes; a line dragged moves it.
    welcome(&mut rig);
    rig.click("welcome.start.0");
    for (row, step) in [(0, 0), (0, 8), (1, 4), (1, 12)] {
        rig.click(&format!("rack.{row}.step{step}"));
    }
    let patterns = |rig: &Rig| rig.app().session.project.patterns.iter().map(|p| p.name.clone()).collect::<Vec<_>>();
    let line_menu = |rig: &mut Rig, line: usize, item: &str| {
        // (The colours are a submenu of their own.)
        let opened = if item.starts_with("color") { vec!["color", item] } else { vec![item] };
        rig.click("pattern.picker");
        let at = rig.rect(&format!("pattern.picker.{line}")).center();
        rig.click_at(at, json!({"button": "secondary"}));
        for item in opened {
            rig.click(&format!("pattern.picker.menu.{item}"));
        }
    };
    line_menu(&mut rig, 0, "rename");
    rig.text("Verse");
    rig.key("Enter");
    line_menu(&mut rig, 0, "color5");
    let colour = rig.app().session.project.patterns[0].color;
    assert!(patterns(&rig) == ["Verse"] && colour != Project::default().patterns[0].color, "{}", rig.app().status);
    line_menu(&mut rig, 0, "clone");
    line_menu(&mut rig, 0, "splitByChannel");
    let split = project(&rig);
    assert_eq!(split.patterns.len(), 4, "the verse, its clone, and a pattern for each of its two channels: {:?}", patterns(&rig));
    assert!(split.patterns[2..].iter().all(|p| p.notes.values().filter(|notes| !notes.is_empty()).count() == 1));
    // The two parts merged again are the verse's notes.
    line_menu(&mut rig, 2, "mergeWithNext");
    assert_eq!(project(&rig).patterns.len(), 3);
    assert!(project(&rig).patterns[2].notes.values().flatten().count() == split.patterns[0].notes.values().flatten().count());
    line_menu(&mut rig, 1, "delete");
    assert_eq!(project(&rig).patterns.len(), 2, "{:?}", patterns(&rig));
    // The last line dragged above the first.
    rig.click("pattern.picker");
    let (last, first) = (rig.rect("pattern.picker.1").center(), rig.rect("pattern.picker.0"));
    rig.drag(last, pos2(first.center().x, first.top() + 2.0));
    rig.key("Escape");
    let names = patterns(&rig);
    assert!(names.len() == 2 && names[1] == "Verse", "{names:?} {}", rig.app().status);

    // The verse four times in the playlist. A right-click on the ruler drops a marker; its menu makes
    // it end the song there: the export is that long.
    rig.click("pattern.picker");
    rig.click("pattern.picker.1");
    rig.click("playlist.tool.paint");
    let (grid, y, ppt) = (rig.rect("playlist.grid"), rig.rect("playlist.track0.name").center().y, rig.app().playlist.px_per_tick());
    rig.drag(pos2(grid.left() + 3.0, y), pos2(grid.left() + 1500.0 * ppt, y));
    rig.click("playlist.tool.draw");
    assert_eq!(project(&rig).song_len(), 1536);
    let ruler = rig.rect("playlist.ruler");
    rig.click_at(pos2(grid.left() + 768.0 * ppt + 1.0, ruler.center().y), json!({"button": "secondary"}));
    assert_eq!(project(&rig).markers.iter().map(|m| m.tick).collect::<Vec<_>>(), [768], "{}", rig.app().status);
    // The one marker, by its key (`playlist.marker.<id>`; its menu's entries are `playlist.marker.menu.*`).
    let marker = |rig: &Rig| {
        let found = rig.keys("playlist.marker.").into_iter().find(|key| !key.contains(".menu"));
        rig.rect(&found.unwrap_or_else(|| panic!("no marker on the ruler: {:?}", rig.keys("playlist.marker")))).center()
    };
    rig.pick(marker(&rig), "playlist.marker.menu", "end");
    assert_eq!(project(&rig).song_len(), 768);
    answer(&rig, &dir.join("picked 1"));
    chord(&mut rig, "ctrl", "R");
    rig.click("export.go");
    finish_jobs(&mut rig);
    let wav = std::fs::read_dir(&dir).unwrap().filter_map(|entry| Some(entry.ok()?.path())).find(|path| path.extension().is_some_and(|ext| ext == "wav"));
    let (_, _, secs) = read_wav(&wav.unwrap_or_else(|| panic!("no export: {}", rig.app().status)));
    let two_bars = loopcraft_audio::song_secs(&project(&rig), 768.0);
    assert!(secs >= two_bars - 0.01 && secs <= two_bars + 4.1, "{secs} s for two bars of {two_bars} s");
    // Made a loop marker instead, playback goes back to the start from it.
    rig.pick(marker(&rig), "playlist.marker.menu", "loop");
    assert_eq!(project(&rig).song_len(), 1536);
    rig.key("L");
    rig.click("transport.play");
    let at = advance(&mut rig, 10.0);
    rig.click("transport.stop");
    assert_eq!(at, 10 * 96 - 768, "ten beats on is two beats into the second time round");

    // Saved, it is the first of the recent projects, in the welcome window and in File > Recent.
    answer(&rig, &dir.join("picked 2"));
    chord(&mut rig, "ctrl", "S");
    let saved = (project(&rig), rig.app().session.path.clone());
    assert!(saved.1.is_some() && !rig.app().session.dirty, "{}", rig.app().status);

    // Each demo song from the Learn column opens and plays.
    for demo in 0..4 {
        welcome(&mut rig);
        rig.click(&format!("welcome.learn.{demo}"));
        assert!(!rig.app().session.view.welcome && rig.app().session.project.clips.len() > 4, "demo {demo}: {}", rig.app().status);
        rig.key("Space");
        let heard = listen(&mut rig, 2.0);
        rig.key("Space");
        assert!(rms(&heard, 0.0, 2.0) > 0.01, "demo {demo} plays: {}", rms(&heard, 0.0, 2.0));
    }

    // The recent list brings the saved project back as it was.
    welcome(&mut rig);
    rig.click("welcome.recent.0");
    assert!(project(&rig) == saved.0 && rig.app().session.path == saved.1, "{}", rig.app().status);
    welcome(&mut rig);
    rig.click("welcome.learn.1");
    for id in ["menu.file", "menu.file.sub.recent", "menu.file.recent.0"] {
        rig.click(id);
    }
    assert!(project(&rig) == saved.0, "{}", rig.app().status);
    let _ = std::fs::remove_dir_all(dir);
}

/// Presses `key` (with `held`) until the keyboard is on a control whose id starts with `prefix`; panics with where it went.
/// Presses `held`+`key` until focus is on the control `prefix`, or, for a prefix ending in a dot, on one under it.
fn walk(rig: &mut Rig, held: &str, key: &str, prefix: &str) {
    let mut went = vec![on(rig)];
    let reached = |id: &String| id == prefix || (prefix.ends_with('.') && id.starts_with(prefix));
    while !went.last().is_some_and(reached) {
        assert!(went.len() < 60, "{held}+{key} never reaches {prefix}: {went:?}");
        chord(rig, held, key);
        went.push(on(rig));
    }
}

#[test]
fn journey_17_the_keyboard_alone_from_a_beat_to_an_exported_song() {
    let (mut rig, dir) = start("journey17", |session| session.view.welcome = true);
    // The welcome window: Enter on its first line is a new empty project.
    rig.key("Enter");
    assert!(!rig.app().session.view.welcome && rig.app().session.project.channels.len() == 4);
    // F10: Options > Metronome.
    by_keys(&mut rig, "options", "menu.options.metronome");
    assert!(rig.app().session.metronome);

    // A beat in the rack: Ctrl+F6 to its panel (onto its title, L-233), Tab to the steps, Enter on each beat.
    walk(&mut rig, "ctrl", "F6", "panel.channelRack.tab");
    walk(&mut rig, "", "Tab", "rack.0.step0");
    for _ in 0..4 {
        rig.key("Enter");
        chord(&mut rig, "ctrl", "ArrowRight");
    }
    assert_eq!(steps(&rig, 0, 0), [0, 4, 8, 12]);
    rig.key("Escape");

    // A Pluck from the plugin picker: F8, its name typed, Enter. Its window closes by Escape.
    rig.key("F8");
    rig.text("pluck");
    rig.key("Enter");
    let pluck = rig.app().session.project.channels.len() - 1;
    assert!(rig.app().session.project.channels[pluck].plugin.kind == PluginKind::Pluck && rig.app().session.channel == pluck, "{}", rig.app().status);
    assert!(!rig.has(&format!("plugin.Channel({pluck}).presets.menu.save")), "picker: {}", on(&rig));
    rig.key("Escape");
    assert!(rig.app().plugin_windows.is_empty());

    // A melody on it with the piano roll's cursor: F7, Ctrl+F6 to the panel, Tab to the grid, Enter writes, the arrows move.
    rig.key("F7");
    // (The piano roll shares its place with the playlist: Ctrl+F6 lands on the title of the tab in front, L-211, L-233.)
    walk(&mut rig, "ctrl", "F6", "panel.pianoRoll.tab");
    walk(&mut rig, "", "Tab", "piano");
    for rise in [2, 2, 3, 0] {
        rig.key("Enter");
        for _ in 0..4 {
            rig.key("ArrowRight");
        }
        for _ in 0..rise {
            rig.key("ArrowUp");
        }
    }
    let melody: Vec<(u32, u8)> = taken(&rig).iter().map(|note| (note.0, note.1)).collect();
    assert_eq!(melody, [(0, 60), (96, 62), (192, 64), (288, 67)], "{}", rig.app().status);
    rig.key("Escape");

    // Arranged with the playlist's cursor: Ctrl+F6 on to the playlist, covered by the piano roll, brings it
    // forward onto its title (L-214, L-233); Tab to its tracks (the stop of the cell cursor), the pattern at the
    // start of three bars.
    walk(&mut rig, "ctrl", "F6", "panel.playlist.tab");
    walk(&mut rig, "", "Tab", "playlist.tracks");
    for _ in 0..3 {
        rig.key("Enter");
        chord(&mut rig, "ctrl", "ArrowRight");
    }
    assert_eq!(clips(&rig).iter().map(|clip| (clip.0, clip.1)).collect::<Vec<_>>(), [(0, 0), (0, 384), (0, 768)], "{}", rig.app().status);
    rig.key("Escape");

    // The mixer: a fader down by its arrows, and a reverb from an empty slot's list, its first knob turned.
    walk(&mut rig, "ctrl", "F6", "panel.mixer.tab");
    // (Tab goes from strip to strip; Down walks a strip to its fader, and Right is the same control of the next strip:
    // L-231, L-234.)
    walk(&mut rig, "", "Tab", "mixer.");
    walk(&mut rig, "", "ArrowDown", "mixer.0.volume");
    let before = project(&rig).mixer.clone();
    walk(&mut rig, "", "ArrowRight", "mixer.1.volume");
    for _ in 0..10 {
        rig.key("ArrowDown");
    }
    assert!(project(&rig).mixer[1].volume < before[1].volume, "{} {}", project(&rig).mixer[1].volume, rig.app().status);
    walk(&mut rig, "", "Tab", "mixer.slot0");
    rig.key("Enter");
    rig.text("reverb");
    rig.key("Enter");
    let insert = rig.app().session.insert;
    let effects = &project(&rig).mixer[insert].effects;
    assert!(effects.len() == 1 && rig.app().plugin_windows.len() == 1, "{} on {insert}: {}", effects.len(), rig.app().status);
    // The window opens with the keyboard on its presets, their menu shut; Tab goes on to the knobs.
    assert!(on(&rig).ends_with(".presets") && !rig.has(&format!("plugin.Effect({insert}, 0).presets.menu.save")), "{}", on(&rig));
    walk(&mut rig, "", "Tab", &format!("plugin.Effect({insert}, 0).size"));
    let knob = on(&rig);
    let turned = |rig: &Rig| rig.app().session.project.mixer[insert].effects[0].plugin.params.clone();
    let was = turned(&rig);
    for _ in 0..10 {
        rig.key("ArrowUp");
    }
    assert!(turned(&rig) != was, "{knob} turns by its arrows");
    rig.key("Escape");
    assert!(rig.app().plugin_windows.is_empty());
    // (The keyboard is back on the slot that opened the window: Escape lets it go, and Space is the transport's again.)
    rig.key("Escape");

    // L for the song, Space: the beat and the melody play. Ctrl+R, Enter: the export.
    rig.key("L");
    rig.key("Space");
    let heard = listen(&mut rig, 2.0);
    rig.key("Space");
    assert!(rms(&heard, 0.0, 2.0) > 0.01 && onset(&heard, 0.0), "{}", rms(&heard, 0.0, 2.0));
    answer(&rig, &dir.join("picked 1"));
    chord(&mut rig, "ctrl", "R");
    rig.key("Enter");
    finish_jobs(&mut rig);
    let (exported, _, secs) = read_wav(&dir.join("picked 1.wav"));
    assert!(secs > 3.0 && peak(&exported) > 0.1, "{secs} s, peak {}", peak(&exported));
    let _ = std::fs::remove_dir_all(dir);
}

/// Keys at random, a few dozen: Tab and Shift+Tab, the arrows, Enter, Escape, Delete, and F10
/// (onto the menu bar, along it, off again). Enter is held back where it would leave the project
/// (on an entry of the main menu or the welcome window's lines, and while that window is up).
fn chaos(rig: &mut Rig, dice: &mut Dice, presses: usize) {
    const KEYS: [(&str, &str); 10] = [
        ("", "Tab"),
        ("shift", "Tab"),
        ("", "ArrowLeft"),
        ("", "ArrowRight"),
        ("", "ArrowUp"),
        ("", "ArrowDown"),
        ("", "Enter"),
        ("", "Escape"),
        ("", "Delete"),
        ("", "F10"),
    ];
    for _ in 0..presses {
        let (held, key) = KEYS[dice.roll(KEYS.len())];
        let at = on(rig);
        // (A question that is up asks about leaving the project: Enter would answer it.)
        let asking = !rig.keys("confirm.").is_empty() || !rig.keys("prompt.").is_empty();
        let leaves = at.starts_with("menu.") || at.starts_with("welcome.") || rig.app().session.view.welcome || asking;
        match key {
            "Enter" if leaves => continue,
            "F10" => {
                for key in ["F10", ["ArrowLeft", "ArrowRight"][dice.roll(2)], "F10"] {
                    jab(rig, "ui.key", json!({"key": key}), 3);
                }
            }
            _ => {
                let mut params = json!({"key": key});
                if !held.is_empty() {
                    params[held] = json!(true);
                }
                jab(rig, "ui.key", params, 3);
            }
        }
    }
}

#[test]
fn journey_18_a_hostile_user_in_the_new_windows_with_the_keyboard_too() {
    let (mut rig, dir) = start("journey18", |_| {});
    let original = project(&rig);
    let mut dice = Dice(0x5EED_2468_ACE0_0002);
    // What the rounds need on disk: a sound and a MIDI file of a beat.
    let (wav, mid) = (dir.join("sounds").join("tone.wav"), dir.join("beat.mid"));
    write_tone(&wav, 1.0);
    {
        let mut session = loopcraft_engine::Session::default();
        session.execute("channel.step", &json!({"channel": 0, "step": 0})).unwrap();
        session.execute("file.exportMidi", &json!({"path": mid.to_str().unwrap(), "what": "pattern"})).unwrap();
    }
    // What the hostile user is kept from: leaving the project for another (from the menus, the
    // welcome window or a MIDI file imported as a new project), the shortcut editor, and the
    // render strip's Show in file manager (a window on the real desktop).
    let spared = ["menu.", "welcome.start", "welcome.recent", "welcome.learn", "midiImport.mode.new", "settings.tab.keyboard", "jobs.done"];
    let sampler = |rig: &mut Rig, wav: &std::path::Path| {
        rig.key("F8");
        rig.click("picker.plugin.sampler");
        answer(rig, wav);
        let tag = format!("plugin.Channel({})", rig.app().session.project.channels.len() - 1);
        rig.click(&format!("{tag}.sample"));
        tag
    };
    type Open = Box<dyn Fn(&mut Rig)>;
    // Named as the host's dialog names a file it has asked about replacing: a later pass exports over it unasked.
    let rendered = dir.join("rendered.wav");
    let rounds: Vec<(&str, Open, &[&str])> = vec![
        (
            "drum pads",
            Box::new(|rig| {
                rig.key("F8");
                rig.click("picker.plugin.drum-pads");
            }),
            &["plugin."],
        ),
        (
            "sampler pages",
            Box::new({
                let wav = wav.clone();
                move |rig| {
                    let tag = sampler(rig, &wav);
                    rig.click(&format!("{tag}.page.filter"));
                }
            }),
            &["plugin."],
        ),
        (
            "audio editor",
            Box::new({
                let wav = wav.clone();
                move |rig| {
                    let tag = sampler(rig, &wav);
                    rig.click(&format!("{tag}.edit"));
                }
            }),
            &["audioedit."],
        ),
        (
            "MIDI import dialog",
            Box::new(move |rig| {
                answer(rig, &mid);
                // Into the project as more channels: a new project from the file would leave this one.
                for id in ["menu.file", "menu.file.sub.import", "menu.file.importMidi", "midiImport.mode.append"] {
                    rig.click(id);
                }
            }),
            &["midiImport."],
        ),
        ("tempo lane", Box::new(|rig| rig.click("playlist.tempoLane")), &["playlist.tempo", "playlist.ruler"]),
        (
            "automation editor",
            Box::new(|rig| {
                if !rig.has("playlist.tempo") {
                    rig.click("playlist.tempoLane");
                }
                let lane = rig.rect("playlist.tempo").center();
                rig.pick(lane, "playlist.tempo.menu", "edit");
            }),
            &["autoedit."],
        ),
        (
            "export with a job running",
            Box::new(move |rig| {
                chord(rig, "ctrl", "R");
                answer(rig, &rendered);
                rig.click("export.go");
                chord(rig, "ctrl", "R");
            }),
            &["export.", "jobs."],
        ),
        ("welcome window", Box::new(|rig| menu(rig, "help", "help.welcome")), &["welcome."]),
        ("general settings", Box::new(|rig| menu(rig, "options", "options.general")), &["settings."]),
        (
            "theme settings",
            Box::new(|rig| {
                menu(rig, "options", "options.general");
                rig.click("settings.tab.theme");
            }),
            &["settings."],
        ),
    ];
    let (mut hit, mut edits) = (0, 0);
    // Twice round: as the app starts, then in high contrast at twice the interface scale (in a 1920×1080 window, which leaves 960×540 points).
    for pass in ["plain", "high contrast at 200%"] {
        if pass != "plain" {
            resize(&mut rig, 1920.0, 1080.0);
            menu(&mut rig, "options", "options.general");
            let plain = rig.rect("settings.general.scale");
            // The interface is drawn at 2 pixels per point: the screen holds half the points, so a control of the same size in
            // points takes twice its share of the screen's width.
            let share_before = plain.width() / rig.h.ctx.content_rect().width();
            rig.click("settings.general.highContrast");
            rig.click("settings.general.scale");
            rig.click("settings.general.scale.7");
            // The preferences the clicks wrote are what the root env is built from each frame, and
            // the interface is drawn at their scale.
            // PLAN: the sheet reads `prefs::with`, which is crate-private to the engine; `prefs::stored` reads the same store.
            let prefs = loopcraft_engine::prefs::stored();
            let scaled = rig.rect("settings.general.scale");
            assert!(prefs.high_contrast == Some(true) && prefs.ui_scale == Some(2.0), "{}", rig.app().status);
            let share_after = scaled.width() / rig.h.ctx.content_rect().width();
            assert!(
                share_after > share_before * 1.5,
                "the scale reaches the screen: {plain:?} then {scaled:?}, {share_before} then {share_after} of the screen's width"
            );
            rig.key("Escape");
        }
        for (name, open, prefixes) in &rounds {
            chord(&mut rig, "ctrl+shift", "H");
            open(&mut rig);
            let found = hammer(&mut rig, &mut dice, prefixes, &spared);
            assert!(found > 0, "{pass}, {name}: nothing to click");
            hit += found;
            chaos(&mut rig, &mut dice, 30);

            // Whatever is up is closed; the app still draws, says what state it is in, and sounds sane.
            for _ in 0..4 {
                jab(&mut rig, "ui.key", json!({"key": "Escape"}), 2);
            }
            finish_jobs(&mut rig);
            assert!(rig.has("transport.play"), "{pass}, {name}: the app keeps drawing");
            let state = inspect(&mut rig);
            assert!(state["project"]["channels"].is_array() && !state.to_string().is_empty(), "{pass}, {name}: inspect serialises");
            listen(&mut rig, 0.1);

            // Undo, all the way: the project is the one the session began with.
            let steps = rig.app().session.history().0.len();
            assert!(steps < 200, "{pass}, {name}: {steps} undo steps");
            edits += steps;
            for _ in 0..steps {
                chord(&mut rig, "ctrl", "Z");
            }
            let left = rig.app().session.history().0;
            assert!(left.is_empty(), "{pass}, {name}: Ctrl+Z does not get past {:?} ({})", left.last(), rig.app().status);
            assert!(project(&rig) == original, "{pass}, {name}: undoing {steps} steps is not the project it began with");
        }
    }
    assert!(hit > 200 && edits > 50, "{hit} controls were found and {edits} edits made: too few to mean anything");
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn journey_19_the_windows_layout_and_a_pattern_clip_opened_in_the_piano_roll() {
    use crate::Panel;
    let dir = crate::rig::sandbox("journey19");
    let mut session = loopcraft_engine::Session::default();
    session.execute("file.openDemo", &json!({})).unwrap();
    // The windows layout, chosen in the View menu, as Dock all windows lays it out.
    session.execute("view.layout", &json!({"tiled": false})).unwrap();
    session.execute("view.arrange", &json!({})).unwrap();
    let mut rig = Rig::windows(session, PACE, |app| app.with_custom_chrome());
    let view = |rig: &Rig| rig.app().session.view.clone();
    let front = |rig: &Rig| rig.app().desk.front();
    // As it starts: the playlist fills the workspace, the channel rack floats in front of it, the mixer is closed.
    let v = view(&rig);
    assert!(v.layout == loopcraft_engine::views::Layout::Windows && !v.floating.playlist && v.floating.channel_rack && !v.mixer && v.playlist);
    assert_eq!(front(&rig), Some(Panel::Rack));

    // In this layout the active roll is docked and fills the workspace.
    let roll_in_front = |rig: &Rig| {
        rig.app().session.view.piano_roll && !rig.app().desk.is_floating(Panel::PianoRoll) && rig.app().desk.front_window().is_none() && rig.has("piano")
    };

    // A window key brings a covered window forward, hides the one in front, and shows a hidden one in front.
    // (The playlist stays docked and maximised: forward is no floating window covering it, L-189a.)
    rig.click("view.playlist");
    assert!(view(&rig).playlist && front(&rig).is_none(), "{:?}", front(&rig));
    rig.click("view.playlist");
    assert!(!view(&rig).playlist);
    rig.click("view.playlist");
    assert!(view(&rig).playlist && front(&rig).is_none(), "{:?}", front(&rig));
    rig.click("view.channelRack");
    assert_eq!(front(&rig), Some(Panel::Rack));

    // Minimised from its menu it folds to its title bar; again, it is back.
    panel_row(&mut rig, "channelRack", "minimize");
    assert!(view(&rig).frames.channel_rack.minimised && !rig.has("rack.0.step0"));
    panel_row(&mut rig, "channelRack", "minimize");
    assert!(!view(&rig).frames.channel_rack.minimised && rig.has("rack.0.step0"));
    // Docked from its menu, then floated again: it floats where it was.
    let was = rig.rect("panel.channelRack.titlebar");
    panel_row(&mut rig, "channelRack", "dock");
    assert!(!view(&rig).floating.channel_rack);
    panel_row(&mut rig, "channelRack", "undock");
    let back = rig.rect("panel.channelRack.titlebar");
    assert!(view(&rig).floating.channel_rack && (back.left() - was.left()).abs() < 1.0 && (back.top() - was.top()).abs() < 1.0, "{was:?} then {back:?}");

    // A double-click on a pattern clip opens that pattern in the piano roll, on the channel that plays it, in front.
    panel_row(&mut rig, "channelRack", "close");
    let project = rig.app().session.project.clone();
    let lead = project.patterns.iter().position(|p| p.name == "Lead").unwrap();
    let clip = project.clips.iter().position(|c| c.source == ClipSource::Pattern { index: lead }).unwrap();
    assert!(!view(&rig).piano_roll);
    rig.send("ui.click", json!({"id": format!("playlist.clip.{clip}"), "double": true}));
    // The first channel with notes in a pattern; with `melodic`, the first with notes the channel rack cannot edit as steps.
    let first = |pat: usize, melodic: bool| {
        project.channels.iter().position(|ch| {
            project.patterns[pat].notes.get(&ch.id).is_some_and(|n| !n.is_empty() && (!melodic || !crate::rack::fits(crate::rack::steps_of(&project, pat), n)))
        })
    };
    let app = rig.app();
    assert!(roll_in_front(&rig), "{}", app.status);
    assert_eq!((app.session.pattern, Some(app.session.channel)), (lead, first(lead, true)));
    assert!(rig.has("piano"));

    // So does a double-click on a pattern's row in the picker beside the playlist, for a pattern
    // with melodic notes. One that is only steps opens in the channel rack instead.
    panel_row(&mut rig, "pianoRoll", "close");
    assert!(!view(&rig).piano_roll);
    let tune = (0..project.patterns.len()).find(|&i| i != lead && first(i, true).is_some()).unwrap();
    let beat = (0..project.patterns.len()).find(|&i| first(i, false).is_some() && first(i, true).is_none()).unwrap();
    let open = |rig: &mut Rig, pat: usize| {
        assert!(rig.has(&format!("playlist.pattern{pat}")));
        rig.send("ui.click", json!({"id": format!("playlist.pattern{pat}"), "double": true}));
    };
    open(&mut rig, tune);
    let app = rig.app();
    assert!(roll_in_front(&rig), "{}", app.status);
    assert_eq!((app.session.pattern, Some(app.session.channel)), (tune, first(tune, true)));
    panel_row(&mut rig, "pianoRoll", "close");
    open(&mut rig, beat);
    let app = rig.app();
    assert!(app.session.view.channel_rack && !app.session.view.piano_roll && front(&rig) == Some(Panel::Rack), "{}", app.status);
    assert_eq!((app.session.pattern, Some(app.session.channel)), (beat, first(beat, false)));
    panel_row(&mut rig, "channelRack", "close");

    // With the piano roll always wanted (Settings ▸ General), steps open there too.
    rig.run("options.set", json!({"always_piano_roll": true}));
    open(&mut rig, beat);
    let app = rig.app();
    assert!(roll_in_front(&rig) && !app.session.view.channel_rack, "{}", app.status);
    assert_eq!((app.session.pattern, Some(app.session.channel)), (beat, first(beat, false)));
    rig.run("options.set", json!({"always_piano_roll": false}));
    panel_row(&mut rig, "pianoRoll", "close");

    // The hints of a row and of its open key lead with the gesture that opens the pattern and name
    // the editor it opens in, as the preference has it.
    let hint = |rig: &mut Rig, id: String| {
        rig.send("ui.move", json!({"id": id}));
        rig.frames(2);
        rig.rendered_hint()
    };
    for piano in [false, true] {
        rig.run("options.set", json!({"always_piano_roll": piano}));
        let (row, key) = (hint(&mut rig, format!("playlist.pattern{beat}")), hint(&mut rig, format!("playlist.pattern{beat}.open")));
        assert!(row.starts_with("Pattern: double-click (or Enter) to open"), "{row}");
        assert_eq!(row.contains("piano roll"), piano, "{row}");
        assert_eq!(key.contains("channel rack"), !piano, "{key}");
        assert!(key.contains("piano roll"), "{key}");
    }
    rig.run("options.set", json!({"always_piano_roll": false}));

    // An empty pattern has a row's worth of steps and opens in the channel rack, on the channel
    // that was selected.
    let empty = rig.run("pattern.add", json!({}))["pattern"].as_u64().unwrap() as usize;
    let selected = rig.app().session.channel;
    open(&mut rig, empty);
    let app = rig.app();
    assert!(app.session.view.channel_rack && !app.session.view.piano_roll && front(&rig) == Some(Panel::Rack), "{}", app.status);
    assert_eq!((app.session.pattern, app.session.channel), (empty, selected));
    panel_row(&mut rig, "channelRack", "close");

    // A rack whose group filter hides every channel with notes in the pattern shows them all; one
    // that shows such a channel is left as it is.
    let quiet = (0..project.channels.len()).find(|&c| project.patterns[beat].notes.get(&project.channels[c].id).is_none_or(|n| n.is_empty())).unwrap();
    rig.run("channel.group", json!({"channel": quiet, "group": "Elsewhere"}));
    rig.run("channel.filter", json!({"group": "Elsewhere"}));
    open(&mut rig, beat);
    assert_eq!(view(&rig).rack.filter, None);
    panel_row(&mut rig, "channelRack", "close");
    let group = rig.app().session.project.channels[first(beat, false).unwrap()].group.clone();
    rig.run("channel.filter", json!({"group": group.clone()}));
    open(&mut rig, beat);
    assert_eq!(view(&rig).rack.filter, Some(group));
    panel_row(&mut rig, "channelRack", "close");
    rig.run("channel.filter", json!({}));

    // Steps past the last button a rack row has cannot be edited there: such a pattern opens in the
    // piano roll, from the list and from its clip.
    let long = rig.run("pattern.add", json!({}))["pattern"].as_u64().unwrap() as usize;
    let channel = first(beat, false).unwrap();
    for step in [0, 64] {
        rig.run("note.add", json!({"channel": channel, "pattern": long, "start": step * STEP, "key": 60, "len": STEP}));
    }
    open(&mut rig, long);
    let app = rig.app();
    assert!(roll_in_front(&rig) && !app.session.view.channel_rack, "{}", app.status);
    assert_eq!((app.session.pattern, app.session.channel), (long, channel));
    panel_row(&mut rig, "pianoRoll", "close");
    rig.run("playlist.addClip", json!({"track": 5, "start": 0, "pattern": long}));
    let clip = rig.app().session.project.clips.iter().position(|c| c.source == ClipSource::Pattern { index: long }).unwrap();
    rig.send("ui.click", json!({"id": format!("playlist.clip.{clip}"), "double": true}));
    let app = rig.app();
    assert!(roll_in_front(&rig) && !app.session.view.channel_rack, "{}", app.status);
    assert_eq!((app.session.pattern, app.session.channel), (long, channel));
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn journey_20_a_clip_placed_moved_and_trimmed_with_the_keyboard_alone() {
    let (mut rig, dir) = start("journey20", |_| {});
    let clip = |rig: &Rig| rig.app().session.project.clips.iter().map(|c| (c.track, c.start, c.len, c.offset)).collect::<Vec<_>>();
    let cursor = |rig: &Rig| (crate::grid::app_tick(rig.app().playlist.cursor.0).round() as u32, rig.app().playlist.cursor.1.0);
    // Ctrl+F6 to the playlist (its title, L-233), Tab to its tracks (the stop of the cell cursor): the
    // cursor stands on the first track at the song's start.
    walk(&mut rig, "ctrl", "F6", "panel.playlist.tab");
    walk(&mut rig, "", "Tab", "playlist.tracks");
    // Two beats on, Enter places the selected pattern there; Enter on it selects it.
    rig.key("ArrowRight");
    rig.key("ArrowRight");
    rig.key("Enter");
    assert_eq!(clip(&rig), [(0, 192, 384, 0)], "{}", rig.app().status);
    // Nothing is selected: Alt+− shortens the start of the clip under the cursor, which follows it
    // there, so the next Alt+− (and Alt++) finds the same clip.
    chord(&mut rig, "alt", "Minus");
    chord(&mut rig, "alt", "Minus");
    assert_eq!((clip(&rig), cursor(&rig)), (vec![(0, 384, 192, 192)], (384, 0)));
    chord(&mut rig, "alt", "Plus");
    chord(&mut rig, "alt", "Plus");
    assert_eq!(clip(&rig), [(0, 192, 384, 0)]);
    rig.key("Enter");
    assert_eq!(rig.app().playlist.selected, [0]);

    // Alt and the arrows move it a beat and a track, with Ctrl a bar; the cursor goes along.
    chord(&mut rig, "alt", "ArrowRight");
    chord(&mut rig, "alt", "ArrowDown");
    chord(&mut rig, "ctrl+alt", "ArrowRight");
    assert_eq!((clip(&rig), cursor(&rig)), (vec![(1, 672, 384, 0)], (864, 1)));
    // − and + move its end, Alt with − and + its start (what it plays stays where it is).
    rig.key("Minus");
    chord(&mut rig, "alt", "Minus");
    assert_eq!(clip(&rig), [(1, 768, 192, 96)]);
    chord(&mut rig, "alt", "Plus");
    rig.key("Plus");
    assert_eq!(clip(&rig), [(1, 672, 384, 0)]);
    // Nothing of it was a shortcut of somewhere else: no marker, no channel moved.
    assert!(project(&rig).markers.is_empty() && rig.app().session.channel == 0);

    // Options > Keyboard shortcuts, the command found and its cell given Q; the window closes.
    rig.key("Escape");
    rig.run("options.keyboard", json!({}));
    rig.click("settings.keyboard.search");
    rig.text("shorten clips at the start");
    rig.click("settings.keyboard.cell.playlist.cursorStartLater");
    rig.key("Q");
    assert_eq!(loopcraft_engine::prefs::shortcut_of("playlist.cursorStartLater"), "Q");
    rig.click("settings.close");
    assert!(rig.app().session.view.settings.is_none(), "{}", on(&rig));

    // Back on the grid, where the cursor was: Q now shortens the start, Alt+− does nothing, and
    // Q plays no note there.
    walk(&mut rig, "ctrl", "F6", "panel.playlist.tab");
    walk(&mut rig, "", "Tab", "playlist.tracks");
    rig.key("Q");
    chord(&mut rig, "alt", "Minus");
    assert_eq!(clip(&rig), [(1, 768, 288, 96)]);
    assert!(rig.app().held.is_empty());
    // Each key was one step to undo; Delete takes the clip away.
    chord(&mut rig, "ctrl", "Z");
    assert_eq!(clip(&rig), [(1, 672, 384, 0)]);
    rig.key("Delete");
    assert!(clip(&rig).is_empty());
    assert_eq!(undo_all(&mut rig), 13);
    assert!(clip(&rig).is_empty());
    rig.run("options.resetShortcuts", json!({}));
    let _ = std::fs::remove_dir_all(dir);
}
