//! MIDI files in and out: hand-built files imported, projects exported, and a song taken round.

use std::path::PathBuf;

use loopcraft_dsp::Preset;
use loopcraft_midi::{Change, DRUMS, Smf, Tempo, TimeSignature, Track};
use loopcraft_project::ChannelSettings;

use super::*;

fn run(s: &mut Session, id: &str, p: Value) -> Value {
    s.execute(id, &p).unwrap_or_else(|e| panic!("{id} {p}: {e}"))
}

/// A folder of this test's own, and the path of a file in it.
fn folder(test: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("loopcraft-midiio-{test}-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn saved(dir: &std::path::Path, name: &str, smf: &Smf) -> String {
    let path = dir.join(name);
    std::fs::write(&path, midi::write(smf)).unwrap();
    path.to_str().unwrap().to_string()
}

fn note(start: u32, len: u32, key: u8, vel: u8, channel: u8) -> midi::Note {
    midi::Note { start, len, key, vel, channel }
}

fn set(tick: u32, channel: u8, what: What, value: i16) -> Change {
    Change { tick, channel, what, value }
}

fn marker(tick: u32, name: &str) -> midi::Marker {
    midi::Marker { tick, name: name.into() }
}

/// A bass, a pad and drums in 3/4 at 480 ticks a beat, with two tempo changes, a change of
/// signature and two markers.
fn song() -> Smf {
    Smf {
        ppq: 480,
        tempos: vec![Tempo { tick: 0, bpm: 120.0 }, Tempo { tick: 3840, bpm: 100.0 }, Tempo { tick: 7680, bpm: 150.0 }],
        time_signatures: vec![TimeSignature { tick: 0, beats: 3, unit: 4 }, TimeSignature { tick: 5760, beats: 4, unit: 4 }],
        markers: vec![marker(0, "Intro"), marker(2880, "Verse")],
        tracks: vec![
            Track {
                name: "Bass".into(),
                notes: vec![note(0, 480, 36, 100, 0), note(480, 240, 38, 64, 0), note(2880, 960, 36, 127, 0)],
                changes: vec![set(0, 0, What::Program, 33), set(0, 0, What::Control(cc::VOLUME), 100), set(0, 0, What::Control(cc::PAN), 0)],
                ..Track::default()
            },
            Track {
                name: "Pad".into(),
                notes: [60, 64, 67].map(|key| note(0, 1440, key, 80, 1)).to_vec(),
                changes: vec![
                    set(0, 1, What::Program, 89),
                    set(10, 1, What::Control(cc::MODULATION), 40),
                    set(20, 1, What::Control(cc::MODULATION), 0),
                    set(30, 1, What::Bend, 2000),
                    set(40, 1, What::Control(cc::VOLUME), 127),
                    set(50, 1, What::Control(cc::VOLUME), 60),
                ],
                ..Track::default()
            },
            // A kick, a closed hat, a snare, and a shaker the Drum Machine has nothing for.
            Track {
                notes: vec![note(0, 120, 36, 110, DRUMS), note(240, 120, 42, 90, DRUMS), note(480, 120, 38, 100, DRUMS), note(720, 120, 82, 100, DRUMS)],
                ..Track::default()
            },
        ],
        ..Smf::default()
    }
}

/// (start, length, key, velocity as a file has it) of a channel's notes in a pattern, in order.
fn notes_of(s: &Session, pattern: usize, channel: usize) -> Vec<(u32, u32, u8, u8)> {
    let id = s.project.channels[channel].id;
    let mut notes: Vec<_> =
        s.project.patterns[pattern].notes.get(&id).into_iter().flatten().map(|n| (n.start, n.len, n.key, (n.vel * 127.0).round() as u8)).collect();
    notes.sort_unstable();
    notes
}

fn sound(s: &Session) {
    assert_eq!((*s.project).clone().sanitise(), Vec::<String>::new(), "the project needs no repair");
}

#[test]
fn reversed_hold_exports_the_tempo_inside_the_stretch() {
    let mut s = Session::default();
    run(&mut s, "automation.add", json!({"target": {"type": "tempo"}, "points": [[0, 50.0 / 512.0], [12, 170.0 / 512.0]]}));
    run(&mut s, "automation.shape", json!({"automation": 0, "index": 0, "mode": "hold"}));
    run(&mut s, "playlist.addClip", json!({"automation": 0, "track": 0, "start": 0, "len": 12}));
    run(&mut s, "automation.flip", json!({"automation": 0, "axis": "horizontal"}));
    run(&mut s, "note.add", json!({"channel": 0, "start": 0, "key": 60}));
    run(&mut s, "channel.settings", json!({"channel": 0, "offset": 50}));
    run(&mut s, "playlist.addClip", json!({"pattern": 0, "track": 1, "start": 0, "len": 24}));
    let dir = folder("reversed-hold");
    let path = dir.join("hold.mid");
    run(&mut s, "file.exportMidi", json!({"path": path, "what": "song", "expand": true}));
    let smf = midi::read(&std::fs::read(path).unwrap()).unwrap();
    assert_eq!((smf.tempos[0].tick, smf.tempos[0].bpm), (0, 60.0));
    assert_eq!(smf.tempos[1].tick, 12);
    assert_eq!(smf.tracks.iter().flat_map(|t| t.notes.iter().map(|n| n.start)).collect::<Vec<_>>(), [5]);
    assert!((loopcraft_audio::song_secs(&s.project, 12.0) - 0.125).abs() < 1e-9);
}

#[test]
fn the_song_ends_at_its_end_marker_in_a_midi_file_as_it_does_in_audio() {
    let mut s = Session::default();
    for (start, len) in [(0, 96), (384, 768), (1536, 96)] {
        run(&mut s, "note.add", json!({"channel": 0, "start": start, "key": 60, "len": len}));
    }
    run(&mut s, "playlist.addClip", json!({"pattern": 0, "track": 0, "start": 0, "len": 1920}));
    // A second placement that starts past the end is never heard.
    run(&mut s, "playlist.addClip", json!({"pattern": 0, "track": 1, "start": 2304, "len": 384}));
    run(&mut s, "marker.add", json!({"tick": 768, "kind": "end"}));
    assert_eq!(s.project.song_len(), 768);
    let dir = folder("end-marker");
    for expand in [false, true] {
        let path = dir.join(format!("end-{expand}.mid"));
        run(&mut s, "file.exportMidi", json!({"path": path, "what": "song", "expand": expand}));
        let smf = midi::read(&std::fs::read(path).unwrap()).unwrap();
        let notes: Vec<_> = smf.tracks.iter().flat_map(|t| t.notes.iter().map(|n| (n.start, n.len))).collect();
        assert_eq!(notes, [(0, 96), (384, 384)], "as heard: {expand}");
    }
    // A pattern has no end marker: it keeps every note.
    let path = dir.join("pattern.mid");
    run(&mut s, "file.exportMidi", json!({"path": path, "what": "pattern"}));
    let smf = midi::read(&std::fs::read(path).unwrap()).unwrap();
    assert_eq!(smf.tracks.iter().map(|t| t.notes.len()).sum::<usize>(), 3);
}

#[test]
fn reversed_pulse_exports_each_tempo_change() {
    let mut s = Session::default();
    run(&mut s, "automation.add", json!({"target": {"type": "tempo"}, "points": [[0, 50.0 / 512.0], [24, 170.0 / 512.0]]}));
    run(&mut s, "automation.shape", json!({"automation": 0, "index": 0, "mode": "pulse", "steps": 2}));
    run(&mut s, "playlist.addClip", json!({"automation": 0, "track": 0, "start": 0, "len": 24}));
    run(&mut s, "automation.flip", json!({"automation": 0, "axis": "horizontal"}));
    let path = folder("reversed-pulse").join("pulse.mid");
    run(&mut s, "file.exportMidi", json!({"path": path, "what": "song"}));
    let smf = midi::read(&std::fs::read(path).unwrap()).unwrap();
    let tempos: Vec<_> = smf.tempos.iter().filter(|t| t.tick < 24).collect();
    assert_eq!(tempos.iter().map(|t| t.tick).collect::<Vec<_>>(), [0, 6, 12, 18]);
    for (tempo, bpm) in tempos.iter().zip([180.0, 60.0, 180.0, 60.0]) {
        assert!((tempo.bpm - bpm).abs() < 0.001);
    }
}

#[test]
fn oversized_tempo_export_preserves_the_destination() {
    let mut s = Session::default();
    run(&mut s, "automation.add", json!({"target": {"type": "tempo"}, "points": [[0, 0], [128, 1]]}));
    run(&mut s, "automation.shape", json!({"automation": 0, "index": 0, "mode": "pulse", "steps": 64}));
    run(&mut s, "playlist.addClip", json!({"automation": 0, "track": 0, "start": 0, "len": 128}));
    let p = Arc::make_mut(&mut s.project);
    let placed = p.clips.last().unwrap().clone();
    for i in 1..=midi::MAX_META / 64 {
        p.clips.push(Clip { start: i as u32 * 128, ..placed.clone() });
    }
    let path = folder("tempo-limit").join("existing.mid");
    std::fs::write(&path, b"existing").unwrap();
    let err = s.execute("file.exportMidi", &json!({"path": path, "what": "song"})).unwrap_err();
    assert!(err.to_string().contains("tempo changes"), "{err}");
    assert_eq!(std::fs::read(path).unwrap(), b"existing");
}

#[test]
fn exported_pulse_follows_playback_at_every_midi_tick() {
    let mut s = Session::default();
    run(&mut s, "automation.add", json!({"target": {"type": "tempo"}, "points": [[0, 50.0 / 512.0], [25, 170.0 / 512.0]]}));
    run(&mut s, "automation.shape", json!({"automation": 0, "index": 0, "mode": "pulse", "steps": 4, "tension": 0.4}));
    run(&mut s, "playlist.addClip", json!({"automation": 0, "track": 0, "start": 0, "len": 25}));
    run(&mut s, "automation.flip", json!({"automation": 0, "axis": "horizontal"}));
    let path = folder("pulse-tension").join("pulse.mid");
    run(&mut s, "file.exportMidi", json!({"path": path, "what": "song"}));
    let smf = midi::read(&std::fs::read(path).unwrap()).unwrap();
    for tick in 0..=25 {
        let bpm = smf.tempos.iter().rev().find(|t| t.tick <= tick).unwrap().bpm;
        assert!((bpm - f64::from(loopcraft_audio::tempo_after(&s.project, f64::from(tick)))).abs() < 0.001, "tick {tick}");
    }
}

#[test]
fn a_file_of_two_tracks_and_drums_becomes_three_channels_that_play_as_it_does() {
    let dir = folder("song");
    let path = saved(&dir, "My Song.mid", &song());
    let mut s = Session::default();
    let out = run(&mut s, "file.importMidi", json!({"path": path, "mode": "newProject"}));
    let p = &*s.project;
    sound(&s);

    // A channel a track, named after it, on the instrument of its program's family.
    assert_eq!(out["channels"], json!([0, 1, 2]));
    let channels: Vec<_> = p.channels.iter().map(|c| (c.name.as_str(), c.plugin.kind)).collect();
    assert_eq!(channels, [("Bass", PluginKind::BassLine), ("Pad", PluginKind::SuperSaw), ("Drums", PluginKind::DrumMachine)]);
    // The volume and pan set with the notes are the channel's: 100 of 127, hard left. The pad sets
    // none before its notes, so it starts at the default.
    assert!((p.channels[0].volume - 100.0 / 127.0).abs() < 1e-6 && p.channels[0].pan == -1.0 && p.channels[1].volume == Channel::default().volume);
    assert_eq!((p.channels[2].volume, p.channels[2].pan), (Channel::default().volume, 0.0));

    // The notes, at the project's 96 ticks a beat, with their lengths and velocities.
    assert_eq!(notes_of(&s, 0, 0), [(0, 96, 36, 100), (96, 48, 38, 64), (576, 192, 36, 127)]);
    assert_eq!(notes_of(&s, 0, 1), [(0, 288, 60, 80), (0, 288, 64, 80), (0, 288, 67, 80)]);
    // The drums on the Drum Machine's keys: kick, closed hat, snare.
    assert_eq!(notes_of(&s, 0, 2), [(0, 24, 60, 110), (48, 24, 62, 90), (96, 24, 61, 100)]);
    assert_eq!(
        (&out["notes"], &out["patterns"], &out["pattern"], p.patterns.len(), p.patterns[0].name.as_str()),
        (&json!(9), &json!([0]), &json!(0), 1, "My Song")
    );

    // The signature is the project's; its change is a signature marker beside the file's own markers.
    assert_eq!((p.beats_per_bar, p.beat_unit, &out["signature"]), (3, 4, &json!("3/4")));
    let markers: Vec<_> = p.markers.iter().map(|m| (m.tick, m.name.as_str(), m.kind)).collect();
    assert_eq!(markers, [(0, "Intro", MarkerKind::Plain), (576, "Verse", MarkerKind::Plain), (1152, "4/4", MarkerKind::Signature)]);
    assert_eq!(p.bars().sections().map(|s| (s.tick, s.bar, s.len)).collect::<Vec<_>>(), [(0, 0, 288), (1152, 4, 384)]);
    assert!(!out["warnings"].to_string().contains("signature"), "{out}");

    // The tempo map: the first tempo is the project's, and the changes are steps of a tempo clip.
    assert_eq!((p.tempo, &out["bpm"], &out["tempo_changes"], p.automation.len()), (120.0, &json!(120.0), &json!(2), 3));
    let curve = &p.automation[0];
    assert_eq!(
        (&curve.target, curve.points.iter().map(|pt| (pt.tick, pt.mode)).collect::<Vec<_>>()),
        (&Target::Tempo, [0, 768, 1536].map(|t| (t, CurveMode::Hold)).to_vec())
    );
    for (tick, bpm) in [(0.0, 120.0), (767.0, 120.0), (768.0, 100.0), (1535.0, 100.0), (1536.0, 150.0), (1900.0, 150.0)] {
        assert!((tempo_at(p, tick) - bpm).abs() < 1e-3, "{tick}: {}", tempo_at(p, tick));
    }
    // Eight beats at 120 and eight at 100 before the third tempo: 4 s and 4.8 s.
    assert!((loopcraft_audio::song_secs(p, 1536.0) - 8.8).abs() < 1e-3);

    // The pad's volume, which it first changes after its notes start, is a curve of steps from
    // the channel's default, each change at its own tick.
    let pad = &p.automation[1];
    let steps = vec![(0, Channel::default().volume, CurveMode::Hold), (8, 1.0, CurveMode::Hold), (10, 60.0 / 127.0, CurveMode::Hold)];
    assert_eq!(
        (pad.name.as_str(), &pad.target, pad.points.iter().map(|pt| (pt.tick, pt.value, pt.mode)).collect::<Vec<_>>()),
        ("Pad volume", &Target::ChannelVolume { channel: p.channels[1].id }, steps)
    );

    // One clip plays the pattern from the start, for the three bars its notes take; the tempo clip
    // covers the map, the volume clip the notes.
    let clips: Vec<_> = p.clips.iter().map(|c| (c.track, c.start, c.len, c.source.clone())).collect();
    assert_eq!(
        clips,
        [
            (0, 0, 864, ClipSource::Pattern { index: 0 }),
            (1, 0, 1920, ClipSource::Automation { index: 0 }),
            (2, 0, 864, ClipSource::Automation { index: 1 }),
            (3, 0, 864, ClipSource::Automation { index: 2 })
        ]
    );
    // The pad's pitch wheel, 2000 of 8191 up in the default bend range of two semitones, bends its pitch.
    assert_eq!(bend_of(p, 1), Some(vec![(0, 0.0), (6, 0.488)]));
    assert!(s.song_mode && s.path.is_none() && p.title == "My Song");

    // What a project has no place for is counted, not passed over: the SuperSaw has nothing the modulation wheel moves.
    assert_eq!(out["dropped"], json!({"modulation (CC 1)": 2, "drum notes of a sound the Drum Machine has no piece for": 1}));
    std::fs::remove_dir_all(&dir).unwrap();
}

/// (tick, semitones) of the channel pitch curve of channel `channel`, if it has one.
fn bend_of(p: &Project, channel: usize) -> Option<Vec<(u32, f32)>> {
    let target = Target::ChannelPitch { channel: p.channels.get(channel)?.id };
    let scale = p.automation_scale(&target)?;
    let clip = p.automation.iter().find(|a| a.target == target)?;
    Some(clip.points.iter().map(|pt| (pt.tick, (scale.units(pt.value) * 1000.0).round() / 1000.0)).collect())
}

#[test]
fn reset_all_controllers_brings_the_imported_pitch_back_to_centre() {
    let dir = folder("bend-reset");
    let file = Smf {
        ppq: 96,
        tracks: vec![Track {
            notes: vec![note(0, 96, 60, 100, 0), note(96, 96, 62, 100, 0), note(288, 96, 64, 100, 0)],
            changes: vec![set(96, 0, What::Bend, 8191), set(192, 0, What::Control(121), 0)],
            ..Track::default()
        }],
        ..Smf::default()
    };
    let path = saved(&dir, "reset.mid", &file);
    let mut s = Session::default();
    let out = run(&mut s, "file.importMidi", json!({"path": path}));
    let lead = out["channels"][0].as_u64().unwrap() as usize;
    // Full up in the default range of two semitones, then back to 0 at the reset.
    assert_eq!(bend_of(&s.project, lead), Some(vec![(0, 0.0), (96, 2.0), (192, 0.0)]));
    // What else it resets (modulation, expression, pressure) is still counted.
    assert_eq!(out["dropped"]["other controllers"], json!(1), "{out}");
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn the_pitch_wheel_becomes_a_curve_on_the_channel_pitch_in_the_bend_range_the_file_sets() {
    let dir = folder("bend");
    let wheel = |tick, channel, value| set(tick, channel, What::Bend, value);
    let control = |tick, channel, n, value| set(tick, channel, What::Control(n), value);
    let file = Smf {
        ppq: 192,
        tracks: vec![
            Track {
                name: "Lead".into(),
                notes: vec![note(0, 768, 60, 100, 0)],
                changes: vec![
                    // A bass, on an instrument whose held notes follow the channel's pitch.
                    set(0, 0, What::Program, 32),
                    // Registered parameter 0 (the bend range) set to 12 semitones, then deselected.
                    control(0, 0, 101, 0),
                    control(0, 0, 100, 0),
                    control(0, 0, 6, 12),
                    control(0, 0, 101, 127),
                    control(0, 0, 100, 127),
                    // Data entry for no chosen parameter moves nothing a project keeps.
                    control(0, 0, 6, 64),
                    wheel(192, 0, 8191),
                    wheel(384, 0, -4096),
                    // Two moves at one tick: the last stands.
                    wheel(576, 0, 100),
                    wheel(576, 0, 0),
                ],
                ..Track::default()
            },
            // A channel no notes are brought in for: its wheel is counted.
            Track { changes: vec![wheel(10, 5, 300), wheel(20, 5, 0)], ..Track::default() },
        ],
        ..Smf::default()
    };
    let path = saved(&dir, "bend.mid", &file);
    let mut s = Session::default();
    let before = s.project.clone();
    let out = run(&mut s, "file.importMidi", json!({"path": path}));
    let lead = out["channels"][0].as_u64().unwrap() as usize;
    sound(&s);

    // At 96 ticks a beat: full up is the 12 semitones the file set, half down is 6 down, then back.
    let bend = vec![(0, 0.0), (96, 12.0), (192, -6.0), (288, 0.0)];
    assert_eq!(bend_of(&s.project, lead), Some(bend.clone()));
    let curve = s.project.automation.iter().find(|a| matches!(a.target, Target::ChannelPitch { .. })).unwrap();
    assert!(curve.points.iter().all(|pt| pt.mode == CurveMode::Hold), "a file's bends are steps");
    assert!(s.project.clips.iter().any(|c| matches!(c.source, ClipSource::Automation { .. })));
    assert!(!out["dropped"].to_string().contains("\"pitch bend\""), "{out}");
    assert_eq!(out["dropped"]["pitch bend of a MIDI channel no notes are brought in for"], json!(2), "{out}");
    assert_eq!(out["dropped"]["other controllers"], json!(1), "{out}");

    // It is heard: the song sounds otherwise than with the curve taken out, and stays in range.
    let heard = |p: Project| loopcraft_audio::render_offline(Arc::new(p), s.bank(), 8000, loopcraft_audio::PlayMode::Song, 0.0);
    let bent = heard((*s.project).clone());
    let mut flat = (*s.project).clone();
    flat.clips.retain(|c| !matches!(c.source, ClipSource::Automation { .. }));
    let flat = heard(flat);
    assert!(bent.peak() <= 1.0 && bent.channels.iter().flatten().all(|v| v.is_finite()));
    assert_ne!(bent.channels[0], flat.channels[0], "the bend changes what is heard");

    // One undo takes it all back; it is still there after a save and a reopen.
    run(&mut s, "edit.undo", json!({}));
    assert!(*s.project == *before, "one undo takes the whole import back");
    run(&mut s, "edit.redo", json!({}));
    let path_saved = dir.join("bend.loopproj").to_str().unwrap().to_string();
    run(&mut s, "file.save", json!({"path": path_saved}));
    let mut reopened = Session::default();
    run(&mut reopened, "file.open", json!({"path": path_saved}));
    assert_eq!(bend_of(&reopened.project, lead), Some(bend));

    // Without a range set, the wheel bends two semitones either way.
    let plain = Smf {
        ppq: 96,
        tracks: vec![Track { notes: vec![note(0, 384, 60, 100, 2)], changes: vec![wheel(96, 2, -8192), wheel(192, 2, 4096)], ..Track::default() }],
        ..Smf::default()
    };
    let path = saved(&dir, "plain.mid", &plain);
    let mut s = Session::default();
    run(&mut s, "file.importMidi", json!({"path": path, "mode": "newProject"}));
    assert_eq!(bend_of(&s.project, 0), Some(vec![(0, 0.0), (96, -2.0), (192, 1.0)]));

    // A pattern has no place for it: counted, and no curve.
    let mut s = Session::default();
    let out = run(&mut s, "file.importMidi", json!({"path": path, "mode": "intoPattern", "channel": 0}));
    assert_eq!(out["dropped"]["pitch bend a pattern has no place for"], json!(2), "{out}");
    assert!(s.project.automation.iter().all(|a| !matches!(a.target, Target::ChannelPitch { .. })));

    // A damaged range (data entry with no parameter number, a range past what a channel bends)
    // never makes a pitch past the channel's limit.
    let wild = Smf {
        ppq: 96,
        tracks: vec![Track {
            notes: vec![note(0, 384, 60, 100, 0)],
            changes: vec![
                control(0, 0, 6, 127),
                control(0, 0, 101, 0),
                control(0, 0, 100, 0),
                control(0, 0, 6, 127),
                control(0, 0, 38, 127),
                wheel(96, 0, 8191),
            ],
            ..Track::default()
        }],
        ..Smf::default()
    };
    let path = saved(&dir, "wild.mid", &wild);
    let mut s = Session::default();
    run(&mut s, "file.importMidi", json!({"path": path, "mode": "newProject"}));
    assert_eq!(bend_of(&s.project, 0), Some(vec![(0, 0.0), (96, loopcraft_project::PITCH_RANGE)]));
    sound(&s);
    std::fs::remove_dir_all(&dir).unwrap();
}

/// The bytes of a format 1 file at `ppq` of `tracks`, each (the file's tick, a message) in order
/// of time. (By hand, since the writer has no polyphonic aftertouch.)
fn raw_midi(ppq: u16, tracks: &[Vec<(u32, &[u8])>]) -> Vec<u8> {
    let mut out = [b"MThd".as_slice(), &[0, 0, 0, 6, 0, 1], &(tracks.len() as u16).to_be_bytes(), &ppq.to_be_bytes()].concat();
    for events in tracks {
        let (mut body, mut last) = (Vec::new(), 0);
        for (tick, message) in events {
            let mut delta = tick - last;
            let mut groups = vec![(delta & 0x7F) as u8];
            while delta > 0x7F {
                delta >>= 7;
                groups.push((delta & 0x7F) as u8 | 0x80);
            }
            body.extend(groups.iter().rev());
            body.extend_from_slice(message);
            last = *tick;
        }
        body.extend_from_slice(&[0x00, 0xFF, 0x2F, 0x00]);
        out.extend_from_slice(b"MTrk");
        out.extend_from_slice(&(body.len() as u32).to_be_bytes());
        out.extend(body);
    }
    out
}

#[test]
fn a_later_bend_in_the_file_stands_over_an_earlier_one_on_another_track_whatever_else_the_tracks_hold() {
    let dir = folder("bend-order-mix");
    let (up, down, touch, bank): (&[u8], &[u8], &[u8], &[u8]) = (&[0xE0, 0x7F, 0x7F], &[0xE0, 0, 0], &[0xA0, 60, 5], &[0xB0, 0, 0]);
    let (on, off): (&[u8], &[u8]) = (&[0x90, 64, 100], &[0x80, 64, 0]);
    // What a bend's track holds besides its bend: polyphonic aftertouch (which only one of the
    // two readers keeps, as a stand-in that looks like a Bank Select 0) and real Bank Select 0s,
    // at the start, at the bend's tick and after it.
    let spices: [&[(u32, &[u8])]; 6] = [
        &[],
        &[(0, bank)],
        &[(0, touch)],
        &[(0, bank), (4000, touch)],
        &[(0, touch), (0, bank), (3000, touch), (3000, bank)],
        &[(3839, bank), (3839, touch), (5000, bank)],
    ];
    // Tracks of their own, all on the bends' MIDI channel.
    let fillers: [&[(u32, &[u8])]; 5] =
        [&[(0, touch)], &[(0, touch), (0, touch)], &[(0, bank), (0, on), (96, off)], &[(0, bank), (0, bank), (0, on), (96, off)], &[(0, touch), (10, bank)]];
    let mut sets: Vec<Vec<usize>> = vec![vec![]];
    sets.extend((0..fillers.len()).map(|f| vec![f]));
    sets.extend([vec![0, 0], vec![1, 0, 3], vec![1, 0, 2], vec![4, 1, 3]]);
    // A bend's track: its spice, then its bend (first at one tick), and the notes the bends bend.
    fn with<'a>(spice: &[(u32, &'a [u8])], bend: (u32, &'a [u8]), notes: bool) -> Vec<(u32, &'a [u8])> {
        let mut events = spice.to_vec();
        events.push(bend);
        if notes {
            events.extend([(0, &[0x90, 60, 100][..]), (15360, &[0x80, 60, 0][..])]);
        }
        events.sort_by_key(|e| e.0);
        events
    }
    let mut tried = 0;
    for ppq in [96u16, 960, 3840] {
        // The up move, at the file's tick 3840, on the project's.
        let at = 3840 * 96 / u32::from(ppq);
        for up_first in [true, false] {
            for (u, up_spice) in spices.iter().enumerate().filter(|(u, _)| [0, 1, 4].contains(u)) {
                for (d, down_spice) in spices.iter().enumerate() {
                    for set in &sets {
                        for gap in 0..if set.is_empty() { 1 } else { 3 } {
                            let up_track = with(up_spice, (3840, up), true);
                            let down_track = with(down_spice, (3839, down), false);
                            let mut tracks = if up_first { vec![up_track, down_track] } else { vec![down_track, up_track] };
                            // Before both bends' tracks, between them or after them.
                            tracks.splice(gap..gap, set.iter().map(|f| fillers[*f].to_vec()));
                            let path = dir.join("mix.mid");
                            std::fs::write(&path, raw_midi(ppq, &tracks)).unwrap();
                            let mut s = Session::default();
                            let out = run(&mut s, "file.importMidi", json!({"path": path.to_str().unwrap(), "mode": "newProject"}));
                            let bend = (0..s.project.channels.len()).find_map(|c| bend_of(&s.project, c));
                            let case = format!("{ppq} PPQ, up first {up_first}, spices {u}/{d}, fillers {set:?} in gap {gap}: {out}");
                            assert_eq!(bend.and_then(|b| b.last().copied()), Some((at, 2.0)), "{case}");
                            tried += 1;
                        }
                    }
                }
            }
        }
    }
    assert!(tried > 1000);
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn a_channel_s_bend_range_and_wheel_are_read_in_the_file_s_order_across_its_tracks() {
    let dir = folder("bend-order");
    let wheel = |tick, channel, value| set(tick, channel, What::Bend, value);
    let control = |tick, channel, n, value| set(tick, channel, What::Control(n), value);
    let import = |smf: &Smf, name: &str| {
        let path = saved(&dir, name, smf);
        let mut s = Session::default();
        let out = run(&mut s, "file.importMidi", json!({"path": path, "mode": "newProject"}));
        (s, out)
    };

    // One track chooses the bend range, another track of the channel sets it to 12 semitones. At
    // 960 ticks a beat, the file's ticks 960 and 961 meet at the project's 96: the later move in
    // the file (full up, on the first track) stands over the earlier (full down, on the second).
    let split = Smf {
        format: 1,
        ppq: 960,
        tracks: vec![
            Track {
                notes: vec![note(0, 3840, 60, 100, 0)],
                changes: vec![control(0, 0, 101, 0), control(0, 0, 100, 0), wheel(961, 0, 8191)],
                ..Track::default()
            },
            Track { changes: vec![control(0, 0, 6, 12), wheel(960, 0, -8192)], ..Track::default() },
        ],
        ..Smf::default()
    };
    let (s, out) = import(&split, "split.mid");
    assert_eq!(bend_of(&s.project, 0), Some(vec![(0, 0.0), (96, 12.0)]), "{out}");
    assert!(out["dropped"].get("other controllers").is_none(), "{out}");

    // Into a pattern, one part of two: the other part's channel's wheel is counted too.
    let two = Smf {
        format: 1,
        ppq: 96,
        tracks: vec![
            Track { notes: vec![note(0, 96, 60, 100, 0)], ..Track::default() },
            Track { notes: vec![note(0, 96, 48, 100, 1)], changes: vec![wheel(10, 1, 300), wheel(20, 1, 0)], ..Track::default() },
        ],
        ..Smf::default()
    };
    let path = saved(&dir, "two.mid", &two);
    let mut s = Session::default();
    let out = run(&mut s, "file.importMidi", json!({"path": path, "mode": "intoPattern", "channel": 0, "part": 0}));
    assert_eq!(out["notes"], json!(1), "{out}");
    assert_eq!(out["dropped"]["pitch bend a pattern has no place for"], json!(2), "{out}");
    // With the second MIDI channel left out of the import, its wheel is still counted.
    let out = run(&mut s, "file.importMidi", json!({"path": path, "mode": "intoPattern", "channel": 0, "part": 0, "channels": [1]}));
    assert_eq!(out["dropped"]["pitch bend a pattern has no place for"], json!(2), "{out}");

    // Cents alone keep the default two semitones: 2.5 semitones.
    let cents = Smf {
        format: 1,
        ppq: 96,
        tracks: vec![Track {
            notes: vec![note(0, 384, 60, 100, 0)],
            changes: vec![control(0, 0, 101, 0), control(0, 0, 100, 0), control(0, 0, 38, 50), wheel(96, 0, 8191)],
            ..Track::default()
        }],
        ..Smf::default()
    };
    assert_eq!(bend_of(&import(&cents, "cents.mid").0.project, 0), Some(vec![(0, 0.0), (96, 2.5)]));

    // A bend held from the start is a clip over the notes, not the channel's own pitch: muted, the
    // channel plays as it does with no bend.
    let notes = vec![note(96, 384, 60, 100, 0), note(480, 96, 64, 100, 0)];
    let held = Smf { format: 1, ppq: 96, tracks: vec![Track { notes: notes.clone(), changes: vec![wheel(0, 0, 8191)], ..Track::default() }], ..Smf::default() };
    let (mut s, _) = import(&held, "held.mid");
    assert_eq!(bend_of(&s.project, 0), Some(vec![(0, 2.0)]));
    let p = s.edit();
    assert_eq!(p.channels[0].pitch, 0.0, "the channel itself is not bent");
    let index = p.automation.iter().position(|a| matches!(a.target, Target::ChannelPitch { .. })).unwrap();
    let clip = p.clips.iter_mut().find(|c| c.source == ClipSource::Automation { index }).unwrap();
    assert!(clip.start <= 96 && clip.start + clip.len >= 576, "the clip spans the notes");
    clip.muted = true;
    let unbent = Smf { format: 1, ppq: 96, tracks: vec![Track { notes, ..Track::default() }], ..Smf::default() };
    let (plain, _) = import(&unbent, "unbent.mid");
    let heard = |p: &Project| loopcraft_audio::render_offline(Arc::new(p.clone()), s.bank(), 8000, loopcraft_audio::PlayMode::Song, 0.0).channels;
    assert_eq!(heard(&s.project), heard(&plain.project), "muted, the bend is gone");

    // A part of two MIDI channels follows the one that plays more notes, which has no controllers;
    // the other's wheel, held at rest, bends just as it does: nothing is lost.
    let merged = Smf {
        format: 1,
        ppq: 96,
        tracks: vec![Track {
            notes: vec![note(0, 96, 60, 100, 0), note(96, 96, 62, 100, 0), note(0, 96, 48, 100, 1)],
            changes: vec![wheel(0, 1, 0)],
            ..Track::default()
        }],
        ..Smf::default()
    };
    let (s, out) = import(&merged, "merged.mid");
    assert_eq!(s.project.channels.len(), 1, "{out}");
    assert!(!out["dropped"].to_string().contains("pitch bend"), "{out}");
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn the_sustain_pedal_lengthens_the_notes_held_under_it() {
    let dir = folder("pedal");
    let pedal = |tick, value| set(tick, 0, What::Control(cc::SUSTAIN), value);
    let file = Smf {
        tracks: vec![
            Track {
                name: "Piano".into(),
                // Released under the pedal (down 50 to 500): they ring until it comes up, but the
                // key struck again at 300 ends the note ringing on it. Released between pedals: as
                // written. Under the second pedal, which never comes up: to the end of the track.
                notes: vec![
                    note(0, 100, 60, 90, 0),
                    note(200, 100, 62, 90, 0),
                    note(300, 50, 60, 90, 0),
                    note(510, 40, 65, 90, 0),
                    note(600, 50, 60, 90, 0),
                    note(1000, 50, 64, 90, 0),
                ],
                changes: vec![pedal(50, 127), pedal(60, 100), pedal(500, 0), pedal(505, 20), pedal(620, 64)],
                ..Track::default()
            },
            Track {
                name: "Kit".into(),
                notes: vec![note(0, 10, 36, 90, DRUMS)],
                changes: vec![set(0, DRUMS, What::Control(cc::SUSTAIN), 127)],
                ..Track::default()
            },
        ],
        ..Smf::default()
    };
    let mut s = Session::default();
    let out = run(&mut s, "file.importMidi", json!({"path": saved(&dir, "pedal.mid", &file), "mode": "newProject"}));
    assert_eq!(notes_of(&s, 0, 0), [(0, 300, 60, 90), (200, 300, 62, 90), (300, 200, 60, 90), (510, 40, 65, 90), (600, 450, 60, 90), (1000, 50, 64, 90)]);
    assert_eq!((notes_of(&s, 0, 1), &out["sustained"], &out["dropped"]), (vec![(0, 10, 60, 90)], &json!(4), &json!({})), "a drum is not held by a pedal");
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn volume_expression_pan_and_modulation_become_automation_clips() {
    let dir = folder("curves");
    let control = |tick, channel, cc: u8, value| set(tick, channel, What::Control(cc), value);
    let file = Smf {
        tracks: vec![
            Track {
                name: "Lead".into(),
                notes: vec![note(0, 384, 60, 100, 0)],
                // Expression halves the volume at 96, the volume halves at 192; the pan goes hard
                // right at 96 (the last of the changes there) and stays.
                changes: vec![
                    control(0, 0, cc::VOLUME, 100),
                    control(0, 0, cc::EXPRESSION, 127),
                    control(0, 0, cc::PAN, 64),
                    control(96, 0, cc::EXPRESSION, 64),
                    control(96, 0, cc::PAN, 0),
                    control(96, 0, cc::PAN, 127),
                    control(192, 0, cc::VOLUME, 50),
                    control(200, 0, cc::PAN, 127),
                ],
                ..Track::default()
            },
            Track {
                name: "Sweep".into(),
                notes: vec![note(0, 384, 64, 100, 1)],
                changes: vec![
                    set(0, 1, What::Program, 96),
                    control(0, 1, cc::MODULATION, 0),
                    control(48, 1, cc::MODULATION, 127),
                    control(96, 1, cc::MODULATION, 64),
                ],
                ..Track::default()
            },
            Track {
                name: "Pad".into(),
                notes: vec![note(0, 384, 67, 100, 2)],
                changes: vec![set(0, 2, What::Program, 89), control(0, 2, cc::MODULATION, 10), control(10, 2, cc::MODULATION, 20), control(0, 2, 74, 30)],
                ..Track::default()
            },
        ],
        ..Smf::default()
    };
    let mut s = Session::default();
    let out = run(&mut s, "file.importMidi", json!({"path": saved(&dir, "curves.mid", &file), "mode": "newProject"}));
    let p = &*s.project;
    sound(&s);
    let kinds: Vec<_> = p.channels.iter().map(|c| c.plugin.kind).collect();
    assert_eq!(kinds, [PluginKind::Pluck, PluginKind::Wavetable, PluginKind::SuperSaw]);
    let (lead, sweep) = (p.channels[0].id, p.channels[1].id);

    // The first values are the channels' settings.
    assert!((p.channels[0].volume - 100.0 / 127.0).abs() < 1e-6 && p.channels[0].pan == 0.0);
    assert_eq!(p.channels[1].plugin.get(wavetable::LFO_DEPTH), 0.0);

    // The changes after them are curves of steps, levels on the targets' scales.
    let curves: Vec<_> =
        p.automation.iter().map(|a| (a.name.as_str(), a.target.clone(), a.points.iter().map(|pt| (pt.tick, pt.value)).collect::<Vec<_>>())).collect();
    let volume = |v: f32, e: f32| v / 127.0 * (e / 127.0);
    assert_eq!(
        curves,
        [
            ("Lead volume", Target::ChannelVolume { channel: lead }, vec![(0, volume(100.0, 127.0)), (96, volume(100.0, 64.0)), (192, volume(50.0, 64.0))]),
            ("Lead pan", Target::ChannelPan { channel: lead }, vec![(0, 0.5), (96, 1.0)]),
            ("Sweep LFO depth", Target::ChannelParam { channel: sweep, param: wavetable::LFO_DEPTH }, vec![(0, 0.0), (48, 1.0), (96, 64.0 / 127.0)]),
        ]
    );
    assert!(p.automation.iter().all(|a| a.points.iter().all(|pt| pt.mode == CurveMode::Hold)));
    // A clip each, on tracks of their own after the pattern's, over the notes: the changes inside
    // the bar the notes take do not make the song any longer.
    let clips: Vec<_> = p.clips.iter().map(|c| (c.track, c.start, c.len, c.source.clone())).collect();
    assert_eq!(&clips[1..], (0..3).map(|i| (i + 1, 0, 384, ClipSource::Automation { index: i })).collect::<Vec<_>>());
    assert_eq!(clips[0].2, 384);
    // Played, the curves move their targets.
    let mut moved = p.clone();
    for (auto, tick) in [(0, 200.0), (1, 200.0), (2, 60.0)] {
        let level = p.automation[auto].value_at(tick, p.tempo).unwrap();
        moved.apply_automation(&p.automation[auto].target, level);
    }
    assert!((moved.channels[0].volume - volume(50.0, 64.0)).abs() < 1e-6 && moved.channels[0].pan == 1.0);
    assert_eq!(moved.channels[1].plugin.get(wavetable::LFO_DEPTH), 1.0);

    // Only what has no target is dropped: the SuperSaw's modulation and the other controller.
    assert_eq!(out["dropped"], json!({"modulation (CC 1)": 2, "other controllers": 1}));

    // Into a pattern, the controllers of the part taken have no place: all eight, the first settings too, are counted.
    let mut s = Session::default();
    let out = run(&mut s, "file.importMidi", json!({"path": saved(&dir, "curves.mid", &file), "mode": "intoPattern", "part": 0}));
    assert_eq!(out["dropped"], json!({"controller changes a pattern has no place for": 8, "other controllers": 1}));

    // A curve never goes on a locked or a muted track (where it would not play): with every track
    // one or the other, the curves get tracks added after them.
    let curve_tracks = |s: &Session| s.project.clips.iter().filter(|c| matches!(c.source, ClipSource::Automation { .. })).map(|c| c.track).collect::<Vec<_>>();
    for (locked, muted) in [(true, false), (false, true)] {
        let mut s = Session::default();
        let count = s.project.tracks.len();
        s.edit().tracks.iter_mut().for_each(|t| (t.locked, t.muted) = (locked, muted));
        run(&mut s, "file.importMidi", json!({"path": saved(&dir, "curves.mid", &file), "mode": "appendChannels"}));
        assert_eq!((curve_tracks(&s), s.project.tracks.len()), (vec![count, count + 1, count + 2], count + 3));
    }
    // With the playlist full of locked tracks, a curve has nowhere to go: it is counted.
    let mut s = Session::default();
    s.edit().tracks.resize(loopcraft_project::MAX_TRACKS, loopcraft_project::Track::default());
    s.edit().tracks.iter_mut().for_each(|t| t.locked = true);
    let out = run(&mut s, "file.importMidi", json!({"path": saved(&dir, "curves.mid", &file), "mode": "appendChannels"}));
    assert!(s.project.automation.is_empty() && s.project.tracks.len() == loopcraft_project::MAX_TRACKS, "{out}");
    assert_eq!(out["dropped"]["controller changes with no playlist track to play them on"], json!(5));

    // With the notes sent to track 2 and track 0 muted, the curves take tracks 1, 3 and 4.
    let mut s = Session::default();
    s.edit().tracks[0].muted = true;
    run(&mut s, "file.importMidi", json!({"path": saved(&dir, "curves.mid", &file), "mode": "appendChannels", "track": 2}));
    assert_eq!(curve_tracks(&s), [1, 3, 4]);

    // Cut at a marker off the bar line, the patterns end at 100 + 384 (the notes from 100 to 390
    // take a bar from there): the curve, which changes inside that, ends there too.
    let marked = Smf {
        tracks: vec![Track {
            name: "Lead".into(),
            notes: vec![note(100, 290, 60, 100, 0)],
            changes: vec![control(0, 0, cc::VOLUME, 100), control(192, 0, cc::VOLUME, 50)],
            ..Track::default()
        }],
        markers: vec![marker(100, "Verse")],
        ..Smf::default()
    };
    let mut s = Session::default();
    run(&mut s, "file.importMidi", json!({"path": saved(&dir, "marked.mid", &marked), "mode": "newProject", "patterns": "byMarkers"}));
    let spans: Vec<_> = s.project.clips.iter().map(|c| (c.start, c.len, matches!(c.source, ClipSource::Automation { .. }))).collect();
    assert_eq!(spans, [(100, 384, false), (0, 484, true)]);

    // A change past the notes stretches its clip only as far as it needs: to the bar it is in.
    let mut late = file.clone();
    late.tracks[0].changes.push(control(500, 0, cc::PAN, 0));
    let mut s = Session::default();
    run(&mut s, "file.importMidi", json!({"path": saved(&dir, "late.mid", &late), "mode": "newProject"}));
    let lens: Vec<_> = s.project.clips.iter().map(|c| c.len).collect();
    assert_eq!(lens, [384, 384, 768, 384]);
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn expression_and_modulation_start_at_rest_and_move_where_the_file_moves_them() {
    let dir = folder("rest");
    let control = |tick, channel, cc: u8, value| set(tick, channel, What::Control(cc), value);
    // Held notes; the file sets the expression and the modulation only a beat in.
    let file = Smf {
        tracks: vec![
            Track { name: "Lead".into(), notes: vec![note(0, 384, 60, 100, 0)], changes: vec![control(96, 0, cc::EXPRESSION, 0)], ..Track::default() },
            Track {
                name: "Strings".into(),
                notes: vec![note(0, 384, 64, 100, 1)],
                changes: vec![set(0, 1, What::Program, 48), control(96, 1, cc::MODULATION, 127)],
                ..Track::default()
            },
        ],
        ..Smf::default()
    };
    let mut s = Session::default();
    let out = run(&mut s, "file.importMidi", json!({"path": saved(&dir, "rest.mid", &file), "mode": "newProject"}));
    let p = &*s.project;
    assert_eq!(p.channels[1].plugin.kind, PluginKind::Strings);
    let (lead, strings) = (p.channels[0].id, p.channels[1].id);
    // The lead sounds at the channel's own level until the expression closes it; the vibrato is
    // still until the wheel opens it, and the depth all the way up is the most the instrument has.
    assert_eq!((p.channels[0].volume, p.channels[1].plugin.get(strings::VIBRATO)), (Channel::default().volume, 0.0));
    let curves: Vec<_> = p.automation.iter().map(|a| (a.target.clone(), a.points.iter().map(|pt| (pt.tick, pt.value)).collect::<Vec<_>>())).collect();
    assert_eq!(
        curves,
        [
            (Target::ChannelVolume { channel: lead }, vec![(0, Channel::default().volume), (96, 0.0)]),
            (Target::ChannelParam { channel: strings, param: strings::VIBRATO }, vec![(0, 0.0), (96, 1.0)]),
        ]
    );
    assert!(out["dropped"].as_object().is_none_or(|d| d.is_empty()), "{out}");

    // Into a pattern, the one expression change is counted: nothing of it was brought in.
    let mut s = Session::default();
    let out = run(&mut s, "file.importMidi", json!({"path": saved(&dir, "rest.mid", &file), "mode": "intoPattern", "part": 0}));
    assert_eq!(out["dropped"], json!({"controller changes a pattern has no place for": 1}));
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn controllers_follow_their_midi_channel_across_tracks_and_merged_channels_keep_one() {
    let dir = folder("streams");
    let control = |tick, channel, cc: u8, value| set(tick, channel, What::Control(cc), value);
    // A format 1 file: the notes of channel 1 on one track, its volume on a mixing track that
    // also sets channel 6, which plays nothing.
    let file = Smf {
        format: 1,
        tracks: vec![
            Track { name: "Keys".into(), notes: vec![note(0, 384, 60, 100, 0)], ..Track::default() },
            Track {
                name: "Mix".into(),
                changes: vec![control(0, 0, cc::VOLUME, 127), control(192, 0, cc::VOLUME, 0), control(0, 5, cc::VOLUME, 90)],
                ..Track::default()
            },
        ],
        ..Smf::default()
    };
    for split in ["byChannel", "byTrack"] {
        let mut s = Session::default();
        let out = run(&mut s, "file.importMidi", json!({"path": saved(&dir, "mix.mid", &file), "mode": "newProject", "split": split}));
        let p = &*s.project;
        assert_eq!(p.channels.len(), 1, "{split}");
        let curve: Vec<_> = p.automation.iter().map(|a| (a.target.clone(), a.points.iter().map(|pt| (pt.tick, pt.value)).collect::<Vec<_>>())).collect();
        assert_eq!(curve, [(Target::ChannelVolume { channel: p.channels[0].id }, vec![(0, 1.0), (192, 0.0)])], "{split}");
        assert_eq!(out["dropped"], json!({"controller changes of a MIDI channel no notes are brought in for": 1}), "{split}");
    }

    // Two tracks that play the same channel, by track: the mixing track's volume is for both.
    let mut shared = file.clone();
    shared.tracks.insert(1, Track { name: "Bass".into(), notes: vec![note(0, 384, 36, 100, 0)], ..Track::default() });
    let mut s = Session::default();
    let out = run(&mut s, "file.importMidi", json!({"path": saved(&dir, "shared.mid", &shared), "mode": "newProject", "split": "byTrack"}));
    let p = &*s.project;
    let curves: Vec<_> = p.automation.iter().map(|a| (a.target.clone(), a.points.iter().map(|pt| (pt.tick, pt.value)).collect::<Vec<_>>())).collect();
    let both: Vec<_> = p.channels.iter().map(|c| (Target::ChannelVolume { channel: c.id }, vec![(0, 1.0), (192, 0.0)])).collect();
    assert_eq!((p.channels.len(), curves), (2, both));
    assert_eq!(out["dropped"], json!({"controller changes of a MIDI channel no notes are brought in for": 1}));
    // With only the later note selected, the mixing track sets the starting volume before that note.
    let mut later = shared.clone();
    later.tracks[1].notes[0].start = 240;
    let mut s = Session::default();
    run(&mut s, "file.importMidi", json!({"path": saved(&dir, "later.mid", &later), "mode": "newProject", "split": "byTrack", "parts": [1]}));
    assert_eq!((s.project.channels[0].name.as_str(), s.project.channels[0].volume), ("Bass", 0.0));
    assert!(s.project.automation.is_empty());
    // The same with the volume on one of the two tracks that play the channel: it sets the
    // channel, so the other track, which sets nothing of its own, follows it too.
    let mut on_keys = shared.clone();
    on_keys.tracks.remove(2);
    on_keys.tracks[0].changes = vec![control(0, 0, cc::VOLUME, 127), control(192, 0, cc::VOLUME, 0)];
    let mut s = Session::default();
    let out = run(&mut s, "file.importMidi", json!({"path": saved(&dir, "on_keys.mid", &on_keys), "mode": "newProject", "split": "byTrack"}));
    let p = &*s.project;
    let curves: Vec<_> = p.automation.iter().map(|a| (a.target.clone(), a.points.iter().map(|pt| (pt.tick, pt.value)).collect::<Vec<_>>())).collect();
    let both: Vec<_> = p.channels.iter().map(|c| (Target::ChannelVolume { channel: c.id }, vec![(0, 1.0), (192, 0.0)])).collect();
    assert_eq!((p.channels.len(), curves), (2, both));
    assert!(out["dropped"].as_object().is_none_or(|d| d.is_empty()), "{out}");
    // A track that sets the channel's volume itself (before its notes) starts at its own, and the
    // channel's later change, on the other track, moves both.
    let mut own = on_keys.clone();
    own.tracks[1].changes = vec![control(0, 0, cc::VOLUME, 64)];
    let mut s = Session::default();
    let out = run(&mut s, "file.importMidi", json!({"path": saved(&dir, "own.mid", &own), "mode": "newProject", "split": "byTrack"}));
    let p = &*s.project;
    let curves: Vec<_> = p.automation.iter().map(|a| a.points.iter().map(|pt| (pt.tick, pt.value)).collect::<Vec<_>>()).collect();
    assert_eq!((curves, p.channels[1].volume), (vec![vec![(0, 1.0), (192, 0.0)], vec![(0, 64.0 / 127.0), (192, 0.0)]], 64.0 / 127.0));
    assert!(out["dropped"].as_object().is_none_or(|d| d.is_empty()), "{out}");
    // Both tracks set the expression; only the first changes it later: both follow the change.
    let mut both_set = on_keys.clone();
    both_set.tracks[0].changes = vec![control(0, 0, cc::EXPRESSION, 127), control(192, 0, cc::EXPRESSION, 0)];
    both_set.tracks[1].changes = vec![control(0, 0, cc::EXPRESSION, 100)];
    let mut s = Session::default();
    let out = run(&mut s, "file.importMidi", json!({"path": saved(&dir, "both_set.mid", &both_set), "mode": "newProject", "split": "byTrack"}));
    let p = &*s.project;
    let volume = Channel::default().volume;
    let curves: Vec<_> = p.automation.iter().map(|a| a.points.iter().map(|pt| (pt.tick, pt.value)).collect::<Vec<_>>()).collect();
    assert_eq!(curves, [vec![(0, volume), (192, 0.0)], vec![(0, volume * (100.0 / 127.0)), (192, 0.0)]]);
    assert!(out["dropped"].as_object().is_none_or(|d| d.is_empty()), "{out}");
    // Into one pattern, the one change both parts take is counted once, with the two settings.
    let mut s = Session::default();
    let out = run(&mut s, "file.importMidi", json!({"path": saved(&dir, "both_set.mid", &both_set), "mode": "intoPattern"}));
    assert_eq!(out["dropped"], json!({"controller changes a pattern has no place for": 3}));

    // Staggered first notes: the channel plays from the first track's note, so the second track's
    // expression change before its own first note moves the channel (both parts), not sets it up.
    let staggered = Smf {
        format: 1,
        tracks: vec![
            Track { name: "Pad".into(), notes: vec![note(0, 384, 60, 100, 0)], ..Track::default() },
            Track { name: "Lead".into(), notes: vec![note(192, 96, 72, 100, 0)], changes: vec![control(96, 0, cc::EXPRESSION, 0)], ..Track::default() },
        ],
        ..Smf::default()
    };
    let mut s = Session::default();
    let out = run(&mut s, "file.importMidi", json!({"path": saved(&dir, "staggered.mid", &staggered), "mode": "newProject", "split": "byTrack"}));
    let p = &*s.project;
    let curves: Vec<_> = p.automation.iter().map(|a| (a.target.clone(), a.points.iter().map(|pt| (pt.tick, pt.value)).collect::<Vec<_>>())).collect();
    let both: Vec<_> = p.channels.iter().map(|c| (Target::ChannelVolume { channel: c.id }, vec![(0, volume), (96, 0.0)])).collect();
    assert_eq!((p.channels.len(), curves), (2, both));
    assert!(p.channels.iter().all(|c| c.volume == volume), "{out}");
    assert!(out["dropped"].as_object().is_none_or(|d| d.is_empty()), "{out}");
    // The same with the channel's first volume and pan: they too move it where they come, from
    // the defaults, not from the start.
    let mut staggered = staggered.clone();
    staggered.tracks[1].changes = vec![control(96, 0, cc::VOLUME, 64), control(96, 0, cc::PAN, 127), control(144, 0, cc::EXPRESSION, 0)];
    let mut s = Session::default();
    let out = run(&mut s, "file.importMidi", json!({"path": saved(&dir, "staggered2.mid", &staggered), "mode": "newProject", "split": "byTrack"}));
    let p = &*s.project;
    let curves: Vec<_> = p.automation.iter().map(|a| (a.target.clone(), a.points.iter().map(|pt| (pt.tick, pt.value)).collect::<Vec<_>>())).collect();
    let both: Vec<_> = p
        .channels
        .iter()
        .flat_map(|c| {
            [
                (Target::ChannelVolume { channel: c.id }, vec![(0, volume), (96, 64.0 / 127.0), (144, 0.0)]),
                // (In levels: the centre is half way.)
                (Target::ChannelPan { channel: c.id }, vec![(0, 0.5), (96, 1.0)]),
            ]
        })
        .collect();
    assert_eq!((p.channels.len(), curves), (2, both));
    assert!(p.channels.iter().all(|c| c.volume == volume && c.pan == 0.0), "{out}");
    assert!(out["dropped"].as_object().is_none_or(|d| d.is_empty()), "{out}");

    // A dense playing that mostly says the same thing again: repeats move nothing, so they are not
    // what is thinned, and a short dip among them is kept with no warning.
    let repeats = MAX_POINTS as u32 * 3;
    let dip = Smf {
        tracks: vec![Track {
            notes: vec![note(0, 384, 60, 100, 0)],
            changes: (1..=repeats).map(|t| control(t, 0, cc::EXPRESSION, if t == 1000 { 10 } else { 127 })).collect(),
            ..Track::default()
        }],
        ..Smf::default()
    };
    let mut s = Session::default();
    let out = run(&mut s, "file.importMidi", json!({"path": saved(&dir, "dip.mid", &dip), "mode": "newProject"}));
    let p = &*s.project;
    let curves: Vec<_> = p.automation.iter().map(|a| a.points.iter().map(|pt| (pt.tick, pt.value)).collect::<Vec<_>>()).collect();
    assert_eq!(curves, [vec![(0, volume), (1000, volume * 10.0 / 127.0), (1001, volume)]], "{out}");
    assert!(out["warnings"].as_array().is_none_or(|w| w.is_empty()), "{out}");
    // The same where what moves is not heard: a short rise of the volume, then the expression
    // moving on and on while the volume is down. The rise is kept, and the expression makes no
    // point (with or without an expression of the playing before the rise).
    for early in [false, true] {
        let mut changes = vec![control(0, 0, cc::VOLUME, 0), control(96, 0, cc::VOLUME, 100), control(192, 0, cc::VOLUME, 0)];
        changes.extend(early.then(|| control(50, 0, cc::EXPRESSION, 127)));
        changes.extend((0..repeats).map(|t| control(193 + t, 0, cc::EXPRESSION, (t % 100) as i16 + 20)));
        changes.sort_by_key(|c| c.tick);
        let muted = Smf { tracks: vec![Track { notes: vec![note(0, 384, 60, 100, 0)], changes, ..Track::default() }], ..Smf::default() };
        let mut s = Session::default();
        let out = run(&mut s, "file.importMidi", json!({"path": saved(&dir, "muted.mid", &muted), "mode": "newProject"}));
        let p = &*s.project;
        let curves: Vec<_> = p.automation.iter().map(|a| a.points.iter().map(|pt| (pt.tick, pt.value)).collect::<Vec<_>>()).collect();
        assert_eq!(curves, [vec![(0, 0.0), (96, 100.0 / 127.0), (192, 0.0)]], "early {early}: {out}");
        assert!(out["warnings"].as_array().is_none_or(|w| w.is_empty()), "{out}");
    }

    // Into one pattern, a track of two channels and a track that plays its second: the second
    // channel's change is counted once, not once for each part that brings in its notes.
    let multi = Smf {
        format: 1,
        tracks: vec![
            Track {
                name: "Both".into(),
                notes: vec![note(0, 384, 60, 100, 0), note(0, 384, 64, 100, 1)],
                changes: vec![control(96, 1, cc::VOLUME, 30)],
                ..Track::default()
            },
            Track { name: "Second".into(), notes: vec![note(0, 384, 67, 100, 1)], ..Track::default() },
        ],
        ..Smf::default()
    };
    let mut s = Session::default();
    let out = run(&mut s, "file.importMidi", json!({"path": saved(&dir, "multi.mid", &multi), "mode": "intoPattern", "split": "byTrack"}));
    assert_eq!(out["dropped"], json!({"controller changes a pattern has no place for": 1}));

    // A dense playing shared by many tracks that each start at their own volume: the playing is
    // made into lanes once, each part's curve starts at its own setting, is held to the points a
    // clip holds, and ends where the file leaves it (silent). The modulation, which the instrument
    // has nothing for, is counted for each part.
    let changes = MAX_POINTS as u32 * 2 + 3;
    let dense = Smf {
        tracks: std::iter::once(Track {
            name: "Mix".into(),
            changes: (0..changes)
                .flat_map(|i| {
                    let expression = if i == changes - 1 { 0 } else { (i % 100) as i16 + 20 };
                    [control(i + 1, 0, cc::EXPRESSION, expression), control(i + 1, 0, cc::MODULATION, (i % 50) as i16)]
                })
                .collect(),
            ..Track::default()
        })
        .chain((0..40u8).map(|i| Track {
            notes: vec![note(0, 384, 60 + i, 100, 0)],
            changes: vec![control(0, 0, cc::VOLUME, i16::from(i) + 20)],
            ..Track::default()
        }))
        .collect(),
        ..Smf::default()
    };
    let mut s = Session::default();
    let out = run(&mut s, "file.importMidi", json!({"path": saved(&dir, "dense.mid", &dense), "mode": "newProject", "split": "byTrack"}));
    let p = &*s.project;
    assert_eq!(p.automation.len(), 40, "{out}");
    let mut starts = Vec::new();
    for auto in &p.automation {
        let last = auto.points.last().map(|pt| (pt.tick, pt.value));
        assert!(auto.points.len() <= MAX_POINTS && last == Some((changes, 0.0)), "{} {last:?}", auto.points.len());
        starts.push(auto.points.first().map(|pt| pt.value));
    }
    let own: Vec<_> = (0..40u8).map(|i| Some(f32::from(i + 20) / 127.0)).collect();
    assert_eq!(starts, own);
    assert!(out["warnings"].to_string().contains("and the last"), "{out}");
    assert_eq!(out["dropped"], json!({"modulation (CC 1)": 40 * changes}));

    // More curves than the playlist has empty tracks: each still gets a track of its own, where it
    // covers no other clip, the playlist growing for them.
    let crowded = Smf {
        tracks: (0..40u8)
            .map(|i| Track {
                notes: vec![note(0, 384, 60, 100, i % 15)],
                changes: vec![control(0, i % 15, cc::VOLUME, 100), control(192, i % 15, cc::VOLUME, 50)],
                ..Track::default()
            })
            .collect(),
        ..Smf::default()
    };
    let mut s = Session::default();
    run(&mut s, "file.importMidi", json!({"path": saved(&dir, "crowded.mid", &crowded), "mode": "newProject"}));
    let p = &*s.project;
    assert_eq!(p.automation.len(), 40);
    let mut used: Vec<_> = p.clips.iter().map(|c| c.track).collect();
    used.sort_unstable();
    used.dedup();
    assert!(used.len() == p.clips.len() && p.tracks.len() >= 41, "{used:?}");

    // Two tracks on two MIDI channels merged into one channel: it follows the channel that plays
    // most of the notes, and the other's volume (set again as it comes in) is counted, not made a curve.
    let file = Smf {
        tracks: vec![
            Track {
                name: "A".into(),
                notes: vec![note(0, 96, 60, 100, 0), note(96, 96, 62, 100, 0)],
                changes: vec![control(0, 0, cc::VOLUME, 100)],
                ..Track::default()
            },
            Track {
                name: "B".into(),
                notes: vec![note(192, 96, 64, 100, 1)],
                changes: vec![control(0, 1, cc::VOLUME, 50), control(192, 1, cc::VOLUME, 50)],
                ..Track::default()
            },
        ],
        ..Smf::default()
    };
    let mut s = Session::default();
    let out = run(&mut s, "file.importMidi", json!({"path": saved(&dir, "merged.mid", &file), "mode": "newProject", "split": "single"}));
    let p = &*s.project;
    assert_eq!((p.channels.len(), p.automation.len()), (1, 0));
    assert!((p.channels[0].volume - 100.0 / 127.0).abs() < 1e-6);
    assert_eq!(out["dropped"], json!({"controller changes of MIDI channels merged into a channel that follows another's": 2}));

    // It follows that channel even when it has no controllers: the other's expression, which would
    // close the whole channel, is counted instead.
    let mut quiet = file.clone();
    quiet.tracks[0].changes.clear();
    quiet.tracks[1].changes = vec![control(96, 1, cc::EXPRESSION, 0)];
    let mut s = Session::default();
    let out = run(&mut s, "file.importMidi", json!({"path": saved(&dir, "quiet.mid", &quiet), "mode": "newProject", "split": "single"}));
    assert_eq!((s.project.automation.len(), s.project.channels[0].volume), (0, Channel::default().volume));
    assert_eq!(out["dropped"], json!({"controller changes of MIDI channels merged into a channel that follows another's": 1}));

    // Two channels that say the same thing make one curve, and into a pattern each one's change is counted.
    let mut same = file.clone();
    same.tracks[0].changes = vec![control(0, 0, cc::EXPRESSION, 100)];
    same.tracks[1].changes = vec![control(0, 1, cc::EXPRESSION, 100)];
    let mut s = Session::default();
    let out = run(&mut s, "file.importMidi", json!({"path": saved(&dir, "same.mid", &same), "mode": "newProject", "split": "single"}));
    assert!(out["dropped"].as_object().is_none_or(|d| d.is_empty()), "{out}");
    let mut s = Session::default();
    let out = run(&mut s, "file.importMidi", json!({"path": saved(&dir, "same.mid", &same), "mode": "intoPattern", "split": "single"}));
    assert_eq!(out["dropped"], json!({"controller changes a pattern has no place for": 2}));

    // Merged onto an instrument the wheel moves nothing on, both channels' modulation is counted,
    // the same as each other or not.
    let mut wheels = file.clone();
    wheels.tracks[0].changes = vec![control(0, 0, cc::MODULATION, 64)];
    wheels.tracks[1].changes = vec![control(0, 1, cc::MODULATION, 64)];
    let mut s = Session::default();
    let out = run(&mut s, "file.importMidi", json!({"path": saved(&dir, "wheels.mid", &wheels), "mode": "newProject", "split": "single"}));
    assert_eq!(s.project.channels[0].plugin.kind, PluginKind::Pluck);
    assert_eq!(out["dropped"], json!({"modulation (CC 1)": 2}));

    // The tracks of a format 2 file are sequences of their own: the expression of channel 1 in one
    // is not the channel 1 that plays in another, as it would be in a format 1 file.
    let mut sequences = Smf {
        format: 2,
        tracks: vec![
            Track { name: "One".into(), notes: vec![note(0, 384, 60, 100, 0)], ..Track::default() },
            Track { name: "Two".into(), changes: vec![control(96, 0, cc::EXPRESSION, 0)], ..Track::default() },
        ],
        ..Smf::default()
    };
    for (format, automated) in [(2u8, 0), (1, 1)] {
        sequences.format = u16::from(format);
        // (The writer writes a file of tracks as format 1: the header says which it is.)
        let mut bytes = midi::write(&sequences);
        bytes[9] = format;
        let path = dir.join("sequences.mid");
        std::fs::write(&path, bytes).unwrap();
        let mut s = Session::default();
        let out = run(&mut s, "file.importMidi", json!({"path": path.to_str().unwrap(), "mode": "newProject", "split": "byTrack"}));
        assert_eq!(s.project.automation.len(), automated, "format {format}: {out}");
        assert_eq!(out["dropped"].get("controller changes of a MIDI channel no notes are brought in for").is_some(), automated == 0, "{out}");
    }
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn a_format_0_file_is_split_by_channel_and_any_file_as_asked() {
    let dir = folder("format0");
    let file = Smf {
        format: 0,
        tracks: vec![Track {
            name: "Everything".into(),
            notes: vec![note(0, 96, 48, 100, 0), note(0, 96, 72, 100, 3), note(96, 96, 74, 100, 3), note(0, 24, 38, 100, DRUMS)],
            changes: vec![set(0, 3, What::Program, 40), set(0, 0, What::Program, 4)],
            ..Track::default()
        }],
        ..Smf::default()
    };
    let path = saved(&dir, "zero.mid", &file);
    let import = |split: Value| {
        let mut s = Session::default();
        run(&mut s, "file.importMidi", json!({"path": path, "mode": "newProject", "split": split}));
        let channels: Vec<_> = s.project.channels.iter().map(|c| (c.name.clone(), c.plugin.kind)).collect();
        (channels, (0..s.project.channels.len()).map(|ch| notes_of(&s, 0, ch).len()).collect::<Vec<_>>())
    };
    let named = |names: &[(&str, PluginKind)]| names.iter().map(|(name, kind)| (name.to_string(), *kind)).collect::<Vec<_>>();
    // One track of three channels: a channel each, the drums on the Drum Machine.
    let by_channel = (named(&[("Channel 1", PluginKind::Fm), ("Channel 4", PluginKind::Strings), ("Drums", PluginKind::DrumMachine)]), vec![1, 2, 1]);
    assert_eq!(import(Value::Null), by_channel);
    assert_eq!(import(json!("byChannel")), by_channel);
    // By track it is one channel under the track's name; merged, one under the file's.
    assert_eq!(import(json!("byTrack")), (named(&[("Everything", PluginKind::Fm)]), vec![4]));
    assert_eq!(import(json!("single")), (named(&[("zero", PluginKind::Fm)]), vec![4]));

    // A format 1 file by channel: tracks that share a channel share a channel of the project, named after neither.
    let mut two = song();
    two.tracks[1].notes.iter_mut().for_each(|n| n.channel = 0);
    let mut s = Session::default();
    run(&mut s, "file.importMidi", json!({"path": saved(&dir, "one.mid", &two), "mode": "newProject", "split": "byChannel"}));
    assert_eq!(s.project.channels.iter().map(|c| c.name.as_str()).collect::<Vec<_>>(), ["Channel 1", "Drums"]);
    assert_eq!(notes_of(&s, 0, 0).len(), 6);
    assert!(s.execute("file.importMidi", &json!({"path": path, "split": "sideways"})).is_err());
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn notes_are_cut_into_patterns_by_bars_or_markers_and_placed_where_asked() {
    let dir = folder("patterns");
    // Bars 1, 3 and 5 hold the same riff, bar 2 another, bar 4 nothing.
    let riff = |bar: u32, key: u8| [note(bar * 384 + 10, 96, key, 100, 0), note(bar * 384 + 205, 48, key + 7, 100, 0)];
    let file = Smf {
        markers: vec![marker(0, "A"), marker(384, "B"), marker(1536, "")],
        tracks: vec![Track { name: "Riff".into(), notes: [riff(0, 60), riff(1, 62), riff(2, 60), riff(4, 60)].concat(), ..Track::default() }],
        ..Smf::default()
    };
    let path = saved(&dir, "riffs.mid", &file);
    let mut s = Session::default();
    let before = (s.project.channels.len(), s.project.patterns.len(), s.project.tempo);
    let out = run(&mut s, "file.importMidi", json!({"path": path, "patterns": "perBars(1)", "tempo": false, "quantize": 12}));
    // Appended: the project keeps what it had, its tempo too.
    assert_eq!((out["channels"].clone(), out["patterns"].clone(), s.project.tempo), (json!([before.0]), json!([before.1, before.1 + 1]), before.2));
    let clips: Vec<_> = s.project.clips.iter().map(|c| (c.track, c.start, c.len, c.source.clone())).collect();
    let (first, second) = (ClipSource::Pattern { index: 1 }, ClipSource::Pattern { index: 2 });
    assert_eq!(clips, [(0, 0, 384, first.clone()), (0, 384, 384, second), (0, 768, 384, first.clone()), (0, 1536, 384, first)]);
    assert_eq!(s.project.patterns.iter().map(|p| p.name.as_str()).collect::<Vec<_>>(), ["Pattern 1", "riffs 1", "riffs 2"]);
    // Starts are on the grid asked for (10 → 12, 205 → 204), inside their bar.
    assert_eq!(
        (notes_of(&s, 1, before.0), notes_of(&s, 2, before.0)),
        (vec![(12, 96, 60, 100), (204, 48, 67, 100)], vec![(12, 96, 62, 100), (204, 48, 69, 100)])
    );
    assert_eq!(s.pattern, 1);
    run(&mut s, "edit.undo", json!({}));
    assert_eq!((s.project.channels.len(), s.project.patterns.len(), s.project.clips.len()), (before.0, before.1, 0), "one step undoes the import");

    // By markers, at bar 3 of playlist track 5: a pattern from each marker to the next, named after
    // it. (The stretch after the third marker holds the first one's notes, and plays its pattern.)
    s.edit().tempo = 150.0;
    let out = run(&mut s, "file.importMidi", json!({"path": path, "patterns": "byMarkers", "tick": 768, "track": 5}));
    let clips: Vec<_> = s.project.clips.iter().map(|c| (c.track, c.start, c.len, c.source.clone())).collect();
    let (a, b) = (ClipSource::Pattern { index: 1 }, ClipSource::Pattern { index: 2 });
    assert_eq!((clips, &out["clips"]), (vec![(5, 768, 384, a.clone()), (5, 1152, 1152, b), (5, 2304, 384, a)], &json!(3)));
    assert_eq!(s.project.patterns.iter().skip(1).map(|p| p.name.as_str()).collect::<Vec<_>>(), ["A", "B"]);
    assert_eq!(s.project.markers.iter().map(|m| (m.tick, m.name.as_str())).collect::<Vec<_>>(), [(768, "A"), (1152, "B"), (2304, "Marker")]);
    // The file has no tempo: added to a project, it leaves the project at its own. A new project
    // for it plays at 120, as the file does on its own.
    assert_eq!((s.project.tempo, &out["bpm"], &out["tempo_changes"]), (150.0, &json!(150.0), &json!(0)), "a file with no tempo keeps the project's");
    let mut new = Session::default();
    new.edit().tempo = 150.0;
    let out = run(&mut new, "file.importMidi", json!({"path": path, "mode": "newProject"}));
    assert_eq!((new.project.tempo, &out["bpm"]), (120.0, &json!(120.0)), "a new project for a file with no tempo is at 120");
    // A file with a tempo brings it to a project it is added to, unless told not to.
    let timed = saved(&dir, "timed.mid", &Smf { tempos: vec![Tempo { tick: 0, bpm: 90.0 }], ..file.clone() });
    run(&mut s, "file.importMidi", json!({"path": timed, "tempo": false}));
    assert_eq!(s.project.tempo, 150.0, "told not to, the project keeps its tempo");
    run(&mut s, "file.importMidi", json!({"path": timed}));
    assert_eq!(s.project.tempo, 90.0, "an appended file brings its tempo");
    // Of two tempos at the same tick the file plays the later: that is its one tempo, with no clip.
    let twice = Smf { tempos: vec![Tempo { tick: 0, bpm: 100.0 }, Tempo { tick: 0, bpm: 140.0 }], markers: Vec::new(), ..file.clone() };
    let mut new = Session::default();
    let out = run(&mut new, "file.importMidi", json!({"path": saved(&dir, "twice.mid", &twice), "mode": "newProject"}));
    let p = &new.project;
    assert_eq!((p.tempo, tempo_at(p, 0.0), &out["tempo_changes"], p.automation.len()), (140.0, 140.0, &json!(0), 0), "{out}");
    s.edit().tempo = 150.0;

    // A file without markers, and one that would be cut into more patterns than are made: one pattern.
    let plain = saved(&dir, "plain.mid", &Smf { markers: Vec::new(), ..file.clone() });
    let out = run(&mut s, "file.importMidi", json!({"path": plain, "patterns": "byMarkers"}));
    assert!(out["patterns"].as_array().unwrap().len() == 1 && out["warnings"][0].as_str().unwrap().contains("no markers"), "{out}");
    let long = Smf {
        tracks: vec![Track { notes: (0..2000).map(|bar| note(bar * 384, 96, 60 + (bar % 12) as u8, 100, 0)).collect(), ..Track::default() }],
        ..Smf::default()
    };
    let out = run(&mut s, "file.importMidi", json!({"path": saved(&dir, "long.mid", &long), "patterns": "perBars", "bars": 1}));
    assert!(out["patterns"].as_array().unwrap().len() == 1 && out["warnings"][0].as_str().unwrap().contains("one pattern"), "{out}");
    for bad in [json!({"patterns": "perBars(x)"}), json!({"patterns": "each"}), json!({"mode": "over"}), json!({"track": -1})] {
        let mut p = bad.clone();
        p["path"] = json!(path);
        assert!(s.execute("file.importMidi", &p).is_err(), "{bad}");
    }
    sound(&s);
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn patterns_of_so_many_bars_follow_the_file_s_signature_changes() {
    let dir = folder("bars-by-signature");
    // Two bars of 4/4, then eight of 3/4 that play the same riff each bar.
    let riff = |at: u32| [note(at, 48, 60, 100, 0), note(at + 96, 48, 64, 100, 0), note(at + 192, 48, 67, 100, 0)];
    let file = Smf {
        time_signatures: vec![TimeSignature { tick: 0, beats: 4, unit: 4 }, TimeSignature { tick: 768, beats: 3, unit: 4 }],
        tracks: vec![Track {
            name: "Waltz".into(),
            notes: [vec![note(0, 384, 48, 100, 0), note(384, 384, 50, 100, 0)], (0..8).flat_map(|bar| riff(768 + bar * 288)).collect()].concat(),
            ..Track::default()
        }],
        ..Smf::default()
    };
    let path = saved(&dir, "waltz.mid", &file);
    let mut s = Session::default();
    run(&mut s, "file.importMidi", json!({"path": path, "mode": "newProject", "patterns": "perBars(2)"}));
    let bars = s.project.bars();
    let clips: Vec<_> = s.project.clips.iter().map(|c| (bars.locate(c.start), bars.locate(c.start + c.len), c.source.clone())).collect();
    // Each clip starts and ends on a bar line, two bars apart; the 3/4 stretches are alike and play one pattern.
    let (first, waltz) = (ClipSource::Pattern { index: 0 }, ClipSource::Pattern { index: 1 });
    let expected: Vec<_> = [(0, first)].into_iter().chain((1..5).map(|i| (i * 2, waltz.clone()))).map(|(bar, p)| ((bar, 0, 0), (bar + 2, 0, 0), p)).collect();
    assert_eq!(clips, expected);
    assert_eq!(s.project.patterns.len(), 2);

    // Added at bar 2 of a 4/4 project, the bars are counted from there in the same way.
    let mut s = Session::default();
    run(&mut s, "file.importMidi", json!({"path": path, "patterns": "perBars(4)", "tick": 384, "tempo": false}));
    let bars = s.project.bars();
    let clips: Vec<_> = s.project.clips.iter().map(|c| (bars.locate(c.start), bars.locate(c.start + c.len))).collect();
    assert_eq!(clips, [((1, 0, 0), (5, 0, 0)), ((5, 0, 0), (9, 0, 0)), ((9, 0, 0), (11, 0, 0))]);
    run(&mut s, "edit.undo", json!({}));
    assert!(s.project.clips.is_empty() && s.project.markers.is_empty(), "one step undoes the import");
    sound(&s);
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn an_import_counts_bars_in_the_signature_in_force_where_it_lands_and_ends() {
    let dir = folder("bars-in-force");
    // The tempo clip runs a bar of the signature in force past its last change: 3/4 from 768.
    let file = Smf {
        time_signatures: vec![TimeSignature { tick: 0, beats: 4, unit: 4 }, TimeSignature { tick: 768, beats: 3, unit: 4 }],
        tempos: vec![Tempo { tick: 0, bpm: 120.0 }, Tempo { tick: 768, bpm: 100.0 }],
        tracks: vec![Track { name: "Lead".into(), notes: vec![note(0, 800, 60, 100, 0)], ..Track::default() }],
        ..Smf::default()
    };
    let path = saved(&dir, "tail.mid", &file);
    let mut s = Session::default();
    run(&mut s, "file.importMidi", json!({"path": path, "mode": "newProject", "patterns": "one"}));
    let lens: Vec<_> = s.project.clips.iter().map(|c| (c.start, c.len, c.source.clone())).collect();
    assert_eq!(lens, [(0, 1056, ClipSource::Pattern { index: 0 }), (0, 1056, ClipSource::Automation { index: 0 })]);

    // Landing at the last tick a clip starts on, the clip keeps its bar.
    let file = Smf {
        tracks: vec![Track { name: "Far".into(), notes: vec![note(0, 48, 60, 100, 0), note(96, 48, 62, 100, 0)], ..Track::default() }],
        ..Smf::default()
    };
    let path = saved(&dir, "far.mid", &file);
    let mut s = Session::default();
    run(&mut s, "file.importMidi", json!({"path": path, "patterns": "one", "tick": MAX_TICK}));
    let lens: Vec<_> = s.project.clips.iter().map(|c| (c.start, c.len)).collect();
    assert_eq!(lens, [(MAX_TICK, 384)]);

    // A 4/4 project whose song opens in 3/4 keeps a file's change back to 4/4.
    let file = Smf {
        time_signatures: vec![TimeSignature { tick: 0, beats: 3, unit: 4 }, TimeSignature { tick: 576, beats: 4, unit: 4 }],
        tracks: vec![Track {
            name: "Turn".into(),
            notes: [
                (0..2).map(|bar| note(bar * 288, 96, 60 + bar as u8, 100, 0)).collect::<Vec<_>>(),
                (0..4).map(|bar| note(576 + bar * 384, 96, 70 + bar as u8, 100, 0)).collect(),
            ]
            .concat(),
            ..Track::default()
        }],
        ..Smf::default()
    };
    let path = saved(&dir, "turn.mid", &file);
    let mut s = Session::default();
    Arc::make_mut(&mut s.project).markers.push(Marker::signature(0, 3, 4));
    run(&mut s, "file.importMidi", json!({"path": path, "patterns": "perBars(2)", "tempo": false}));
    let signatures: Vec<_> = s.project.markers.iter().filter(|m| m.kind == MarkerKind::Signature).map(|m| m.tick).collect();
    assert_eq!(signatures, [0, 576]);
    let starts: Vec<_> = s.project.clips.iter().map(|c| c.start).collect();
    assert_eq!(starts, [0, 576, 1344]);
    sound(&s);

    // A file's change to the meter the song lands in is kept when the song's markers change it between.
    let file = Smf {
        time_signatures: vec![TimeSignature { tick: 0, beats: 4, unit: 4 }, TimeSignature { tick: 1536, beats: 3, unit: 4 }],
        tracks: vec![Track {
            name: "Between".into(),
            notes: [0, 288, 576, 864, 1152, 1536, 1824, 2112].iter().map(|&tick| note(tick, 96, 60, 100, 0)).collect(),
            ..Track::default()
        }],
        ..Smf::default()
    };
    let path = saved(&dir, "between.mid", &file);
    let mut s = Session::default();
    let markers = &mut Arc::make_mut(&mut s.project).markers;
    markers.extend([Marker::signature(0, 3, 4), Marker::signature(1152, 4, 4)]);
    run(&mut s, "file.importMidi", json!({"path": path, "patterns": "perBars(1)", "tempo": false}));
    let signatures: Vec<_> = s.project.markers.iter().filter(|m| m.kind == MarkerKind::Signature).map(|m| m.tick).collect();
    assert_eq!(signatures, [0, 1152, 1536]);
    let starts: Vec<_> = s.project.clips.iter().map(|c| c.start).collect();
    assert_eq!(starts, [0, 288, 576, 864, 1152, 1536, 1824, 2112]);
    sound(&s);

    // A note held past the last cut: the last clip runs to the bar line after it ends.
    let file = Smf {
        time_signatures: vec![TimeSignature { tick: 0, beats: 4, unit: 4 }, TimeSignature { tick: 384, beats: 3, unit: 4 }],
        tracks: vec![Track { name: "Held".into(), notes: vec![note(384, 320, 60, 100, 0)], ..Track::default() }],
        ..Smf::default()
    };
    let path = saved(&dir, "held.mid", &file);
    let mut s = Session::default();
    run(&mut s, "file.importMidi", json!({"path": path, "mode": "newProject", "patterns": "perBars(2)"}));
    let clips: Vec<_> = s.project.clips.iter().map(|c| (c.start, c.len)).collect();
    assert_eq!(clips, [(0, 960)]);
    sound(&s);
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn a_file_goes_into_the_pattern_of_one_channel_whole_or_one_part_of_it() {
    let dir = folder("into");
    let path = saved(&dir, "song.mid", &song());
    let mut s = Session::default();
    run(&mut s, "channel.add", json!({"kind": "triple-osc"}));
    run(&mut s, "channel.add", json!({"kind": "drum-machine"}));
    let before = (s.project.channels.len(), s.project.patterns.len(), s.project.tempo, s.project.beats_per_bar);
    // The bass alone, into the synth, a bar in.
    let out = run(&mut s, "file.importMidi", json!({"path": path, "mode": "intoPattern", "channel": 4, "part": 0, "tick": 384}));
    assert_eq!((notes_of(&s, 0, 4), &out["indexes"]), (vec![(384, 96, 36, 100), (480, 48, 38, 64), (960, 192, 36, 127)], &json!([0, 1, 2])));
    // The drums into a Drum Machine land on its pieces; everything, merged, into the selected channel with its own keys.
    run(&mut s, "file.importMidi", json!({"path": path, "mode": "intoPattern", "channel": 5, "part": 2}));
    assert_eq!(notes_of(&s, 0, 5), [(0, 24, 60, 110), (48, 24, 62, 90), (96, 24, 61, 100)]);
    run(&mut s, "channel.select", json!({"channel": 4}));
    assert_eq!(run(&mut s, "file.importMidi", json!({"path": path, "mode": "intoPattern"}))["notes"], 10);
    assert_eq!(notes_of(&s, 0, 4).len(), 13);
    // Nothing else of the project moved: no channel, pattern, clip, marker, tempo or signature.
    let p = &s.project;
    assert_eq!((p.channels.len(), p.patterns.len(), p.tempo, p.beats_per_bar, p.clips.len(), p.markers.len()), (before.0, before.1, before.2, before.3, 0, 0));
    for bad in [json!({"part": 3}), json!({"channel": 99}), json!({"pattern": 99})] {
        let mut p = bad.clone();
        (p["path"], p["mode"]) = (json!(path), json!("intoPattern"));
        assert!(s.execute("file.importMidi", &p).is_err(), "{bad}");
    }
    std::fs::remove_dir_all(&dir).unwrap();
}

/// Exports the pattern of a new `kind` channel holding `keys` and imports the file back into a
/// new pattern of that channel: the keys it comes back on.
fn round_trip(test: &str, kind: &str, keys: &[u8]) -> Vec<u8> {
    let dir = folder(test);
    let path = dir.join("beat.mid").to_str().unwrap().to_string();
    let mut s = Session::default();
    run(&mut s, "channel.add", json!({"kind": kind}));
    let ch = s.channel;
    for (i, key) in keys.iter().enumerate() {
        run(&mut s, "note.add", json!({"channel": ch, "start": i * 96, "key": key}));
    }
    run(&mut s, "file.exportMidi", json!({"path": path, "what": "pattern"}));
    let into = run(&mut s, "pattern.add", json!({}))["pattern"].as_u64().unwrap() as usize;
    run(&mut s, "file.importMidi", json!({"path": path, "mode": "intoPattern", "channel": ch, "pattern": into}));
    std::fs::remove_dir_all(&dir).unwrap();
    notes_of(&s, into, ch).into_iter().map(|(_, _, key, _)| key).collect()
}

#[test]
fn drum_pads_notes_survive_a_midi_round_trip_into_their_own_channel() {
    // Pad n plays only on ROOT_KEY + n: the file's percussion keys must come back on the pads.
    assert_eq!(round_trip("pads-trip", "drum-pads", &[60, 61, 75]), [60, 61, 75]);
}

#[test]
fn drum_synth_notes_survive_a_midi_round_trip_into_their_own_channel() {
    // The Drum Synth tunes its hit by the key; the file carries its sound's percussion key.
    assert_eq!(round_trip("synth-trip", "drum-synth", &[60]), [60]);
}

#[test]
fn a_general_midi_drum_part_lands_on_the_pads_and_what_has_no_pad_is_counted() {
    let dir = folder("gm-pads");
    let path = saved(&dir, "song.mid", &song());
    let mut s = Session::default();
    run(&mut s, "channel.add", json!({"kind": "drum-pads"}));
    let ch = s.channel;
    // Kick, closed hat and snare on the pads from the first up; the shaker (82) is past the last pad.
    let out = run(&mut s, "file.importMidi", json!({"path": path, "mode": "intoPattern", "channel": ch, "part": 2}));
    let keys: Vec<u8> = notes_of(&s, 0, ch).into_iter().map(|(_, _, key, _)| key).collect();
    assert_eq!(keys, [60, 66, 62]);
    assert!(keys.iter().all(|key| loopcraft_project::drum_pads::pad_of(*key).is_some()), "every note plays a pad: {keys:?}");
    assert_eq!(out["dropped"]["drum notes of a sound the Drum Pads have no pad for"], 1, "{out}");
    // A melodic part into the same channel keeps its own keys.
    let other = run(&mut s, "pattern.add", json!({}))["pattern"].as_u64().unwrap() as usize;
    run(&mut s, "file.importMidi", json!({"path": path, "mode": "intoPattern", "channel": ch, "part": 0, "pattern": other}));
    assert_eq!(notes_of(&s, other, ch).into_iter().map(|(_, _, key, _)| key).collect::<Vec<_>>(), [36, 38, 36]);
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn a_part_of_drums_and_melody_maps_only_the_percussion_channel_into_a_drum_channel() {
    let dir = folder("mixed-drums");
    // One track: kicks on the percussion channel, a melodic note on the first channel.
    for kicks in [1, 2] {
        let mut notes: Vec<midi::Note> = (0..kicks).map(|i| note(i * 480, 120, 36, 110, DRUMS)).collect();
        notes.push(note(960, 120, 64, 100, 0));
        let path = saved(&dir, &format!("mixed{kicks}.mid"), &Smf { ppq: 480, tracks: vec![Track { notes, ..Track::default() }], ..Smf::default() });
        // The kick plays the first pad and the Drum Synth untuned, both on C5; the melody keeps its key.
        for kind in ["drum-pads", "drum-synth"] {
            let mut s = Session::default();
            run(&mut s, "channel.add", json!({"kind": kind}));
            let ch = s.channel;
            run(&mut s, "file.importMidi", json!({"path": path, "mode": "intoPattern", "channel": ch}));
            let keys: Vec<u8> = notes_of(&s, 0, ch).into_iter().map(|(_, _, key, _)| key).collect();
            let mut want = vec![ROOT_KEY; kicks as usize];
            want.push(64);
            assert_eq!(keys, want, "{kind} with {kicks} kicks");
        }
    }
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn a_drum_machine_maps_a_part_of_drums_and_melody_whole_only_when_it_is_mostly_drums() {
    let dir = folder("mixed-kit");
    // One track: snares on the percussion channel, a melodic note on the first channel.
    for (snares, want) in [(1, vec![38, 64]), (2, vec![61, 61, 65])] {
        let mut notes: Vec<midi::Note> = (0..snares).map(|i| note(i * 480, 120, 38, 110, DRUMS)).collect();
        notes.push(note(960, 120, 64, 100, 0));
        let path = saved(&dir, &format!("kit{snares}.mid"), &Smf { ppq: 480, tracks: vec![Track { notes, ..Track::default() }], ..Smf::default() });
        let mut s = Session::default();
        run(&mut s, "channel.add", json!({"kind": "drum-machine"}));
        let ch = s.channel;
        run(&mut s, "file.importMidi", json!({"path": path, "mode": "intoPattern", "channel": ch}));
        let keys: Vec<u8> = notes_of(&s, 0, ch).into_iter().map(|(_, _, key, _)| key).collect();
        assert_eq!(keys, want, "{snares} snares");
    }
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn only_the_parts_chosen_come_into_a_project() {
    let dir = folder("parts");
    // Three named tracks; the middle one moves its volume after its first note (a curve).
    let track = |name: &str, key: u8, channel: u8, changes: Vec<Change>| Track {
        name: name.into(),
        notes: vec![note(0, 96, key, 100, channel), note(96, 96, key + 2, 100, channel)],
        changes,
        ..Track::default()
    };
    let smf = Smf {
        format: 1,
        ppq: 96,
        tracks: vec![
            track("Bass", 36, 0, Vec::new()),
            track("Pad", 60, 0, vec![set(0, 0, What::Control(cc::VOLUME), 100), set(48, 0, What::Control(cc::VOLUME), 40), set(72, 0, What::Bend, 4096)]),
            track("Lead", 72, 2, Vec::new()),
        ],
        ..Smf::default()
    };
    let path = saved(&dir, "three.mid", &smf);
    let names = |s: &Session, from: usize| s.project.channels.iter().skip(from).map(|c| c.name.clone()).collect::<Vec<_>>();

    // Tracks 0 and 2 added to the project: two channels with their notes, nothing of the Pad.
    let mut s = Session::default();
    let (before, curves) = (s.project.channels.len(), s.project.automation.len());
    let out = run(&mut s, "file.importMidi", json!({"path": path, "mode": "appendChannels", "parts": [2, 0]}));
    assert_eq!(names(&s, before), ["Bass", "Lead"]);
    let pattern = out["pattern"].as_u64().unwrap() as usize;
    assert_eq!(notes_of(&s, pattern, before), [(0, 96, 36, 100), (96, 96, 38, 100)]);
    assert_eq!(notes_of(&s, pattern, before + 1), [(0, 96, 72, 100), (96, 96, 74, 100)]);
    let keys: Vec<u8> = s.project.patterns.iter().flat_map(|p| p.notes.values().flatten()).map(|n| n.key).collect();
    assert!(!keys.contains(&60) && !keys.contains(&62), "{keys:?}");
    assert_eq!((out["notes"].clone(), out["dropped"]["notes of parts left out"].clone()), (json!(4), json!(2)));
    assert_eq!(out["dropped"]["controller changes of parts left out"], json!(2));
    assert_eq!(out["dropped"]["pitch bend of parts left out"], json!(1));
    assert_eq!(s.project.automation.len(), curves, "the Pad's volume and pitch bend must not reach the Bass on the same MIDI channel");
    sound(&s);

    // So does a new project of the file.
    let mut s = Session::default();
    run(&mut s, "file.importMidi", json!({"path": path, "mode": "newProject", "parts": [1]}));
    assert_eq!(names(&s, 0), ["Pad"]);

    // Without the option (or with null), every track comes in as before.
    for parts in [None, Some(Value::Null)] {
        let mut s = Session::default();
        let mut p = json!({"path": path, "mode": "appendChannels"});
        if let Some(parts) = parts {
            p["parts"] = parts;
        }
        let out = run(&mut s, "file.importMidi", p);
        assert_eq!(
            (names(&s, before), out["notes"].clone(), out["dropped"].get("notes of parts left out")),
            (vec!["Bass".into(), "Pad".into(), "Lead".into()], json!(6), None)
        );
        for channel in &s.project.channels[before..before + 2] {
            for target in [Target::ChannelVolume { channel: channel.id }, Target::ChannelPitch { channel: channel.id }] {
                assert!(s.project.automation.iter().any(|a| a.target == target), "{} shares {target:?}", channel.name);
            }
        }
    }

    // A place past the list, a list that leaves out every part and a list of no places are refused,
    // and change nothing.
    let mut s = Session::default();
    for bad in [json!([0, 3]), json!([]), json!("0"), json!([-1])] {
        let err = s.execute("file.importMidi", &json!({"path": path, "parts": bad}));
        assert!(matches!(err, Err(Error::BadParam(_))), "{bad}: {err:?}");
        assert!(matches!(s.execute("view.midiImport", &json!({"path": path, "parts": bad})), Err(Error::BadParam(_))) || bad == json!([]), "{bad}");
    }
    assert_eq!(s.project.channels.len(), before);
    // Into a pattern, the choice of parts is not read.
    run(&mut s, "channel.select", json!({"channel": 0}));
    assert_eq!(run(&mut s, "file.importMidi", json!({"path": path, "mode": "intoPattern", "parts": [0]}))["notes"], 6);

    // The dialog keeps the choice, and splitting the file another way ticks every part again.
    run(&mut s, "view.midiImport", json!({"path": path, "parts": [1]}));
    assert_eq!(s.view.midi_import.as_ref().unwrap().options.parts, Some(vec![1]));
    run(&mut s, "view.midiImport", json!({"split": "single"}));
    assert_eq!(s.view.midi_import.as_ref().unwrap().options.parts, None);

    run(&mut s, "view.midiImport", json!({"path": path, "split": "byTrack"}));
    run(&mut s, "view.midiImport", json!({"parts": [0, 2]}));
    run(&mut s, "view.midiImport", json!({"tempo": false}));
    assert_eq!(s.view.midi_import.as_ref().unwrap().options.parts, Some(vec![0, 2]));
    run(&mut s, "view.midiImport", json!({"path": path, "mode": "newProject"}));
    let shown = s.view.midi_import.as_ref().unwrap();
    assert_eq!(shown.options.parts, None);
    let mut params = json!(shown.options);
    params["path"] = json!(shown.path);
    run(&mut s, "file.importMidi", params);
    assert_eq!(names(&s, 0), ["Bass", "Pad", "Lead"]);
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn chosen_midi_channels_of_one_track_go_into_a_pattern_and_no_others() {
    let dir = folder("chosen");
    // The first track plays on MIDI channels 1, 4 and 10, the second on 1 too.
    let file = Smf {
        tracks: vec![
            Track { name: "Lead".into(), notes: vec![note(0, 96, 60, 100, 0), note(96, 96, 64, 100, 3), note(192, 96, 36, 100, DRUMS)], ..Track::default() },
            Track { name: "Bass".into(), notes: vec![note(0, 96, 40, 100, 0)], ..Track::default() },
        ],
        ..Smf::default()
    };
    let path = saved(&dir, "chosen.mid", &file);
    let mut s = Session::default();
    run(&mut s, "note.add", json!({"channel": 0, "start": 0, "key": 72}));
    let before = s.project.clone();
    // Nothing chosen, or only channels the part has no notes on: nothing changes, and there is nothing to undo.
    for channels in [json!([]), json!([2, 16])] {
        let p = json!({"path": path, "mode": "intoPattern", "channel": 0, "part": 0, "channels": channels});
        assert!(s.execute("file.importMidi", &p).is_err(), "{channels}");
    }
    assert!(*s.project == *before);
    for bad in [json!([0]), json!([17]), json!("1"), json!([1.5])] {
        assert!(s.execute("file.importMidi", &json!({"path": path, "mode": "intoPattern", "channels": bad})).is_err(), "{bad}");
    }

    // Channels 1 and 4 of the first track, a bar in: at their offsets, after the note that was there.
    let out = run(&mut s, "file.importMidi", json!({"path": path, "mode": "intoPattern", "channel": 0, "part": 0, "channels": [4, 1], "tick": 384}));
    let imported = vec![(0, 24, 72, 99), (384, 96, 60, 100), (480, 96, 64, 100)];
    assert_eq!((notes_of(&s, 0, 0), &out["notes"]), (imported.clone(), &json!(2)));
    run(&mut s, "edit.undo", json!({}));
    assert!(*s.project == *before, "one undo takes the whole import back");
    run(&mut s, "edit.redo", json!({}));
    assert_eq!(notes_of(&s, 0, 0), imported);
    let saved = dir.join("chosen.loopproj").to_str().unwrap().to_string();
    run(&mut s, "file.save", json!({"path": saved}));
    let mut reopened = Session::default();
    run(&mut reopened, "file.open", json!({"path": saved}));
    assert_eq!(notes_of(&reopened, 0, 0), imported);

    // The dialog keeps the parts in their places whatever is chosen, and the choice in its options.
    run(&mut s, "view.midiImport", json!({"path": path, "mode": "intoPattern", "channels": [10]}));
    let dialog = s.view.midi_import.clone().unwrap();
    assert_eq!((dialog.parts, dialog.options.channels), (vec!["Lead".to_string(), "Bass".to_string()], vec![10]));
    // Every part merged: only channel 1 of each track, whatever else they play.
    run(&mut s, "view.midiImport", json!({"open": false}));
    let out = run(&mut s, "file.importMidi", json!({"path": path, "mode": "intoPattern", "channel": 1, "channels": [1]}));
    assert_eq!((notes_of(&s, 0, 1).iter().map(|n| n.2).collect::<Vec<_>>(), &out["notes"]), (vec![40, 60], &json!(2)));
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn a_part_of_several_midi_channels_dropped_on_a_pattern_asks_which_channels() {
    let dir = folder("dropped");
    // A conductor track and one track of notes on MIDI channels 1, 4 and 10: one part.
    let file = Smf {
        format: 1,
        tempos: vec![Tempo { tick: 0, bpm: 120.0 }],
        tracks: vec![
            Track::default(),
            Track { name: "Lead".into(), notes: vec![note(0, 96, 60, 100, 0), note(96, 96, 64, 100, 3), note(192, 96, 36, 100, DRUMS)], ..Track::default() },
        ],
        ..Smf::default()
    };
    let path = saved(&dir, "dropped.mid", &file);
    let mut s = Session::default();
    let out = run(&mut s, "view.midiImport", json!({"path": path, "mode": "intoPattern", "channel": 0, "tick": 384, "choose": true}));
    assert_eq!((&out["parts"], s.can_undo()), (&json!(["Lead"]), false), "the dialog opens, with nothing imported");
    run(&mut s, "view.midiImport", json!({"channels": [1, 4]}));
    let dialog = s.view.midi_import.clone().unwrap();
    assert_eq!((dialog.options.mode, dialog.options.tick), (Mode::IntoPattern, 384));
    let mut p = json!(dialog.options);
    p["path"] = json!(path);
    run(&mut s, "file.importMidi", p);
    assert_eq!(notes_of(&s, 0, 0), [(384, 96, 60, 100), (480, 96, 64, 100)]);
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn the_part_asked_for_is_the_one_listed_whatever_channels_free_room_for() {
    let dir = folder("room");
    // By channel, the first track fills the most one import brings in on MIDI channels 14 to 16,
    // so the second track's channel 1 is no part of the list: Channel 14, 15, 16.
    let mut first: Vec<_> = (0..MAX_NOTES as u32 - 2).map(|i| note(i, 1, 60, 100, 13)).collect();
    first.extend([note(0, 96, 62, 100, 14), note(0, 96, 64, 100, 15)]);
    let file = Smf {
        format: 1,
        tracks: vec![Track { notes: first, ..Track::default() }, Track { notes: vec![note(0, 96, 40, 100, 0)], ..Track::default() }],
        ..Smf::default()
    };
    let path = saved(&dir, "room.mid", &file);
    let mut s = Session::default();
    let out = run(&mut s, "view.midiImport", json!({"path": path, "mode": "intoPattern", "split": "byChannel"}));
    assert_eq!(out["parts"], json!(["Channel 14", "Channel 15", "Channel 16"]));
    // Channel 16, the third listed, with channels 1 and 16 chosen: channel 1 now fits, and is not taken.
    let p = json!({"path": path, "mode": "intoPattern", "split": "byChannel", "channel": 0, "part": 2, "channels": [1, 16]});
    let out = run(&mut s, "file.importMidi", p);
    assert_eq!((notes_of(&s, 0, 0), &out["notes"]), (vec![(0, 96, 64, 100)], &json!(1)));
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn a_soundfont_plays_the_file_on_the_presets_of_its_programs() {
    let dir = folder("font");
    let path = saved(&dir, "song.mid", &song());
    let mut s = Session::default();
    let preset = |bank, program| Preset { name: format!("{bank}:{program}"), bank, program, regions: Vec::new() };
    s.add_soundfont("gm.sf2", SoundFont { name: "GM".into(), presets: vec![preset(0, 0), preset(0, 33), preset(128, 0)], ..SoundFont::default() });
    let out = run(&mut s, "file.importMidi", json!({"path": path, "mode": "newProject", "soundfont": "gm.sf2"}));
    let channels: Vec<_> = s.project.channels.iter().map(|c| (c.plugin.kind, c.plugin.sample.as_str(), c.plugin.get(soundfont::PRESET))).collect();
    // The bass on its program, the pad (which the font lacks) on the first of its bank, the drums on the percussion bank.
    let font = |preset: f32| (PluginKind::SoundFont, "gm.sf2", preset);
    assert_eq!((channels, &out["dropped"]["programs the SoundFont has no preset for"]), (vec![font(1.0), font(0.0), font(2.0)], &json!(1)));
    // The font plays percussion by its own keys: none is moved, none dropped.
    assert_eq!(notes_of(&s, 0, 2).iter().map(|n| n.2).collect::<Vec<_>>(), [36, 42, 38, 82]);
    assert!(s.soundfont("gm.sf2").is_some(), "a new project keeps the font it plays");
    let missing = s.execute("file.importMidi", &json!({"path": path, "soundfont": dir.join("none.sf2").to_str().unwrap()}));
    assert!(matches!(missing, Err(Error::Io(why)) if why.contains("none.sf2")));
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn hostile_and_huge_files_are_errors_or_bounded_imports() {
    let dir = folder("hostile");
    let at = |name: &str| dir.join(name).to_str().unwrap().to_string();
    let mut s = Session::default();
    let before = s.project.clone();
    // Not a file of this kind, one without a note, one that is not there, one too large to be music.
    std::fs::write(at("junk.mid"), b"MThd junk").unwrap();
    saved(&dir, "empty.mid", &Smf { tracks: vec![Track { changes: vec![set(0, 0, What::Program, 1)], ..Track::default() }], ..Smf::default() });
    std::fs::File::create(at("vast.mid")).unwrap().set_len(MAX_FILE + 1).unwrap();
    for (name, why) in [("junk.mid", "truncated"), ("empty.mid", "no notes"), ("nope.mid", ""), ("vast.mid", "MB")] {
        for id in ["file.importMidi", "file.midiInfo", "view.midiImport"] {
            let failed = s.execute(id, &json!({"path": at(name), "mode": "newProject"}));
            // (A file without notes still has a summary.)
            assert!(matches!(&failed, Err(Error::Io(text)) if text.contains(why)) || (name == "empty.mid" && id == "file.midiInfo"), "{id} {name}: {failed:?}");
        }
    }
    assert!(std::sync::Arc::ptr_eq(&before, &s.project) && s.view.midi_import.is_none() && !s.can_undo());

    // Deltas of the largest size: every tick is past the end of time, and stays inside it.
    let far = [0xFF, 0xFF, 0xFF, 0x7F];
    let body: Vec<u8> = (0..40u8)
        .flat_map(|i| {
            [&far[..], &[0x90, 40 + i, 100], &far[..], &[0x80, 40 + i, 0], &far[..], &[0xFF, 0x06, 0x01, b'm'], &far[..], &[0xFF, 0x51, 0x03, 0, 0, 1 + i]]
                .concat()
        })
        .collect();
    let mut file = b"MThd\0\0\0\x06\0\x01\0\x01\0\x01MTrk".to_vec();
    file.extend((body.len() as u32).to_be_bytes());
    file.extend(body);
    std::fs::write(at("far.mid"), &file).unwrap();
    for options in
        [json!({"mode": "newProject", "patterns": "perBars(1)"}), json!({"patterns": "byMarkers", "tick": 4_000_000_000u32}), json!({"mode": "intoPattern"})]
    {
        let mut p = options.clone();
        p["path"] = json!(at("far.mid"));
        let out = run(&mut s, "file.importMidi", p);
        sound(&s);
        assert!(s.project.patterns.len() < 50 && s.project.markers.len() <= 2 * MAX_MARKERS, "{options}: {out}");
    }

    // More tracks than become channels, and more notes than one import brings in.
    let many = Smf { tracks: (0..300).map(|i| Track { notes: vec![note(i, 10, 60, 100, 0)], ..Track::default() }).collect(), ..Smf::default() };
    let out = run(&mut s, "file.importMidi", json!({"path": saved(&dir, "many.mid", &many), "mode": "newProject"}));
    assert_eq!(
        (s.project.channels.len(), &out["notes"], &out["dropped"]),
        (MAX_PARTS, &json!(MAX_PARTS), &json!({"notes of tracks past the most that become channels": 44}))
    );
    let crowd = Smf {
        tracks: vec![Track { notes: (0..MAX_NOTES as u32 + 7).map(|i| note(i, 1, (i % 128) as u8, 100, 0)).collect(), ..Track::default() }],
        ..Smf::default()
    };
    let out = run(&mut s, "file.importMidi", json!({"path": saved(&dir, "crowd.mid", &crowd), "mode": "newProject"}));
    assert_eq!((&out["notes"], &out["dropped"]), (&json!(MAX_NOTES), &json!({"notes past the most one import brings in": 7})));
    // Merged, the channel whose notes are cut off leads by the notes brought in, not by those of
    // the file: the two tie, and the first, which has no controllers, is followed.
    let half = MAX_NOTES as u32 / 2;
    let crowd = Smf {
        tracks: vec![
            Track { notes: (0..half).map(|i| note(i, 1, 60, 100, 0)).collect(), ..Track::default() },
            Track {
                notes: (0..=half).map(|i| note(i, 1, 64, 100, 1)).collect(),
                changes: vec![set(0, 1, What::Control(cc::EXPRESSION), 0)],
                ..Track::default()
            },
        ],
        ..Smf::default()
    };
    let out = run(&mut s, "file.importMidi", json!({"path": saved(&dir, "crowd2.mid", &crowd), "mode": "newProject", "split": "single"}));
    assert_eq!((s.project.automation.len(), s.project.channels[0].volume), (0, Channel::default().volume), "{out}");
    assert_eq!(out["dropped"]["controller changes of MIDI channels merged into a channel that follows another's"], json!(1));
    // A channel none of whose notes are brought in is counted even when it says what the followed one says.
    let crowd = Smf {
        tracks: vec![
            Track {
                notes: (0..MAX_NOTES as u32).map(|i| note(i, 1, 60, 100, 0)).collect(),
                changes: vec![set(0, 0, What::Control(cc::EXPRESSION), 100)],
                ..Track::default()
            },
            Track { notes: vec![note(0, 1, 64, 100, 1)], changes: vec![set(0, 1, What::Control(cc::EXPRESSION), 100)], ..Track::default() },
        ],
        ..Smf::default()
    };
    let out = run(&mut s, "file.importMidi", json!({"path": saved(&dir, "crowd3.mid", &crowd), "mode": "newProject", "split": "single"}));
    assert_eq!(out["dropped"]["controller changes of a MIDI channel no notes are brought in for"], json!(1), "{out}");

    // By track, a track whose notes are all cut off, or one past the most that become channels,
    // takes its controllers with it: they are counted.
    let mut cut = crowd.clone();
    cut.tracks[1].changes = vec![set(0, 1, What::Control(cc::VOLUME), 30)];
    let out = run(&mut s, "file.importMidi", json!({"path": saved(&dir, "crowd4.mid", &cut), "mode": "newProject", "split": "byTrack"}));
    assert_eq!((s.project.channels.len(), &out["dropped"]["controller changes of a MIDI channel no notes are brought in for"]), (1, &json!(1)), "{out}");
    let many = Smf {
        tracks: (0..MAX_PARTS as u32 + 1)
            .map(|i| Track {
                notes: vec![note(i, 10, 60, 100, (i % 15) as u8 + u8::from(i % 15 >= 9))],
                changes: vec![set(0, (i % 15) as u8 + u8::from(i % 15 >= 9), What::Control(cc::PAN), 0)],
                ..Track::default()
            })
            .collect(),
        ..Smf::default()
    };
    let out = run(&mut s, "file.importMidi", json!({"path": saved(&dir, "many2.mid", &many), "mode": "newProject"}));
    assert_eq!(out["dropped"]["notes of tracks past the most that become channels"], json!(1), "{out}");
    // The last track's pan goes to the tracks that play its channel and set their own: it is counted.
    assert_eq!(out["dropped"]["controller changes on other tracks of a MIDI channel whose tracks set their own"], json!(1), "{out}");
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn the_dialog_opens_on_a_file_keeps_its_options_and_imports_at_once_when_there_is_nothing_to_choose() {
    let dir = folder("dialog");
    let path = saved(&dir, "song.mid", &song());
    let mut s = Session::default();
    let info = run(&mut s, "file.midiInfo", json!({"path": path}));
    assert_eq!(info["summary"], "song.mid · 3 tracks · 10 notes · 0:08 · 120 BPM, 2 changes · 3/4");
    assert_eq!((&info["tracks"][2], &info["signature"], &info["markers"]), (&json!({"name": "", "notes": 4, "channels": [10]}), &json!("3/4"), &json!(2)));
    assert!((info["seconds"].as_f64().unwrap() - 8.8).abs() < 1e-9, "{info}");

    let opened = run(&mut s, "view.midiImport", json!({"path": path, "mode": "newProject", "choose": true}));
    assert_eq!(opened["parts"], json!(["Bass", "Pad", "Drums"]));
    let shown = s.view.midi_import.clone().unwrap();
    assert_eq!((shown.path.as_str(), shown.options.mode, shown.summary.as_str()), (path.as_str(), Mode::NewProject, info["summary"].as_str().unwrap()));
    // Options given later are laid over the ones it is open on; a part the new split has not is let go.
    run(&mut s, "view.midiImport", json!({"part": 2, "patterns": "perBars(8)"}));
    let merged = run(&mut s, "view.midiImport", json!({"split": "single"}));
    let shown = s.view.midi_import.clone().unwrap();
    assert_eq!(
        (&merged["parts"], shown.options.mode, shown.options.patterns, shown.options.bars, shown.options.part),
        (&json!(["song"]), Mode::NewProject, Patterns::PerBars, 8, None)
    );
    // The options are the parameters of the import, as the dialog passes them on.
    assert_eq!(ImportOptions::default().with(&json!(shown.options)).unwrap(), shown.options);
    assert!(!s.can_undo() && s.project.channels.len() == 4, "opening the dialog imports nothing");
    for key in ["choose", "tempo"] {
        let result = s.execute("view.midiImport", &json!({"open": false, key: "yes"}));
        assert!(matches!(result, Err(Error::BadParam(_))), "{key}: {result:?}");
        assert_eq!(s.view.midi_import.as_ref(), Some(&shown));
    }
    assert_eq!(run(&mut s, "view.midiImport", json!({"open": false}))["open"], false);
    assert!(s.view.midi_import.is_none() && s.execute("view.midiImport", &json!({})).is_err());

    // A file of one part dropped on a pattern goes in at once.
    let one = saved(&dir, "one.mid", &Smf { tracks: vec![song().tracks.swap_remove(0)], ..song() });
    let out = run(&mut s, "view.midiImport", json!({"path": one, "mode": "intoPattern", "channel": 1, "choose": true}));
    assert_eq!((&out["notes"], notes_of(&s, 0, 1).len(), s.view.midi_import.is_none(), s.can_undo()), (&json!(3), 3, true, true));
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn programs_and_drum_keys_come_back_as_they_went() {
    // Every instrument a program stands for is read back from that program; every piece of the kit from its key.
    for kind in PluginKind::ALL {
        assert!(program_of(*kind).is_none_or(|program| instrument(program) == *kind), "{kind:?}");
    }
    assert!((0..=127).all(|program| instrument(program).is_generator()));
    for (piece, key) in KIT_KEYS.iter().enumerate() {
        assert_eq!(kit_piece(*key), Some(piece as u8), "{}", drum_machine::PIECES[piece]);
    }
    assert!(DRUM_KEYS.iter().all(|key| kit_piece(*key).is_some()) && kit_piece(82).is_none());
}

/// A project that says something about every rule of the export.
fn written() -> Session {
    let mut p = Project { tempo: 120.0, swing: 1.0, ..Project::default() };
    let synth =
        |name: &str, settings: ChannelSettings| Channel { name: name.into(), plugin: Plugin::new(PluginKind::TripleOsc), settings, ..Channel::default() };
    let layer = p.add_channel(Channel { volume: 1.0, pan: 1.0, ..synth("Layer", ChannelSettings::default()) }).unwrap();
    let layer_id = p.channels[layer].id;
    // Two echoes a step apart at half the level each, an octave up, and a layer under it.
    let echo = ChannelSettings { echoes: 2.0, echo_time: 4.0, echo_feedback: 0.5, echo_pitch: 12.0, layer: vec![layer_id], ..ChannelSettings::default() };
    let echoed = p.add_channel(synth("Echo", echo)).unwrap();
    let arp = p.add_channel(synth("Arp", ChannelSettings { arp: 1.0, arp_rate: 4.0, arp_gate: 0.5, ..ChannelSettings::default() })).unwrap();
    let silent = p.add_channel(Channel { muted: true, ..synth("Silent", ChannelSettings::default()) }).unwrap();
    let ids: Vec<u32> = p.channels.iter().map(|c| c.id).collect();
    let n = |start: u32, len: u32, key: u8| Note { start, len, key, vel: 1.0, ..Note::default() };
    let pattern = &mut p.patterns[0];
    // The kick on the first step and (swung) the second; a clap that is muted.
    pattern.notes.insert(ids[0], vec![n(0, 24, 60), n(24, 24, 60)]);
    pattern.notes.insert(ids[1], vec![Note { muted: true, ..n(0, 24, 60) }]);
    pattern.notes.insert(ids[echoed], vec![n(0, 24, 60), Note { slide: true, ..n(48, 24, 64) }, Note { pan: 0.5, fine: 10.0, ..n(96, 24, 62) }]);
    pattern.notes.insert(ids[arp], vec![n(192, 72, 60), n(192, 72, 64)]);
    pattern.notes.insert(ids[silent], vec![n(0, 96, 50)]);
    Session::new(p)
}

#[test]
fn the_signatures_of_a_song_go_out_and_come_back() {
    let dir = folder("signatures");
    let mut s = Session::default();
    run(&mut s, "channel.fillSteps", json!({"every": 4}));
    run(&mut s, "playlist.addClip", json!({"start": 0, "len": 3840}));
    run(&mut s, "marker.add", json!({"tick": 384, "name": "Verse"}));
    for (bar, name) in [(3, "3/4"), (5, "7/8"), (7, "4/4")] {
        run(&mut s, "marker.signature", json!({"bar": bar, "name": name}));
    }
    let sections = |s: &Session| s.project.bars().sections().map(|s| (s.tick, s.beats, s.unit)).collect::<Vec<_>>();
    let was = sections(&s);
    assert_eq!(was, [(0, 4, 4), (768, 3, 4), (1344, 7, 8), (2016, 4, 4)]);
    // Every signature is a Time Signature event at its bar line, and none is a marker of the file's.
    let path = dir.join("out.mid").to_str().unwrap().to_string();
    run(&mut s, "file.exportMidi", json!({"path": path, "what": "song"}));
    let smf = midi::read(&std::fs::read(&path).unwrap()).unwrap();
    assert_eq!(smf.time_signatures.iter().map(|t| (t.tick, u32::from(t.beats), t.unit)).collect::<Vec<_>>(), was);
    assert_eq!(smf.markers, [marker(384, "Verse")]);
    // A pattern is written in the project's own.
    run(&mut s, "file.exportMidi", json!({"path": path, "what": "pattern"}));
    assert_eq!(midi::read(&std::fs::read(&path).unwrap()).unwrap().time_signatures, [TimeSignature { tick: 0, beats: 4, unit: 4 }]);
    // Read back, the changes are signature markers again, with no warning about them.
    run(&mut s, "file.exportMidi", json!({"path": path, "what": "song"}));
    let out = run(&mut s, "file.importMidi", json!({"path": path, "mode": "newProject"}));
    assert_eq!(sections(&s), was);
    assert_eq!(s.project.markers.iter().filter(|m| m.kind == MarkerKind::Signature).map(|m| m.name.as_str()).collect::<Vec<_>>(), ["3/4", "7/8", "4/4"]);
    assert!(!out["warnings"].to_string().contains("signature"), "{out}");
    sound(&s);
    // A change the file makes inside a bar counts from the next bar line; one that is no signature a project keeps is dropped and said.
    let odd = Smf {
        ppq: 96,
        time_signatures: vec![
            TimeSignature { tick: 0, beats: 4, unit: 4 },
            TimeSignature { tick: 400, beats: 5, unit: 8 },
            TimeSignature { tick: 1000, beats: 3, unit: 64 },
        ],
        tracks: vec![Track { notes: vec![note(0, 96, 60, 100, 0)], ..Track::default() }],
        ..Smf::default()
    };
    let out = run(&mut s, "file.importMidi", json!({"path": saved(&dir, "odd.mid", &odd), "mode": "newProject"}));
    assert_eq!((sections(&s), &out["dropped"]["time signatures a project cannot keep"]), (vec![(0, 4, 4), (768, 5, 8)], &json!(1)));
    // A file with no signature at its start is in 4/4 there, and its first signature is a change.
    let late = Smf {
        ppq: 96,
        time_signatures: vec![TimeSignature { tick: 768, beats: 3, unit: 4 }],
        tracks: vec![Track { notes: vec![note(0, 96, 60, 100, 0), note(768, 96, 62, 100, 0)], ..Track::default() }],
        ..Smf::default()
    };
    let path = saved(&dir, "late.mid", &late);
    assert_eq!(run(&mut s, "file.midiInfo", json!({"path": path}))["signature"], "4/4");
    let out = run(&mut s, "file.importMidi", json!({"path": path, "mode": "newProject"}));
    assert_eq!(sections(&s), [(0, 4, 4), (768, 3, 4)]);
    assert_eq!(s.project.markers.iter().filter(|m| m.kind == MarkerKind::Signature).map(|m| m.name.as_str()).collect::<Vec<_>>(), ["3/4"]);
    assert!(!out["warnings"].to_string().contains("signature"), "{out}");
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn a_file_whose_first_signature_comes_later_starts_in_four_four() {
    let dir = folder("late-signature");
    // No signature at the start (so 4/4), and 3/4 from bar 3.
    let late = Smf {
        ppq: 96,
        time_signatures: vec![TimeSignature { tick: 768, beats: 3, unit: 4 }],
        tracks: vec![Track { notes: vec![note(0, 96, 60, 100, 0), note(768, 96, 62, 100, 0)], ..Track::default() }],
        ..Smf::default()
    };
    let path = saved(&dir, "late.mid", &late);
    let mut s = Session::default();
    assert_eq!(run(&mut s, "file.midiInfo", json!({"path": path}))["signature"], "4/4");
    let out = run(&mut s, "file.importMidi", json!({"path": path, "mode": "newProject"}));
    assert_eq!(s.project.bars().sections().map(|s| (s.tick, s.beats, s.unit)).collect::<Vec<_>>(), [(0, 4, 4), (768, 3, 4)]);
    assert_eq!((&out["signature"], &out["markers"]), (&json!("4/4"), &json!(1)));
    sound(&s);
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn a_first_signature_just_after_the_start_is_still_a_change() {
    let dir = folder("signature-after-start");
    // 3/4 one tick in at 480 PPQ: a tick that rounds to the start at the project's 96.
    let late = Smf {
        ppq: 480,
        time_signatures: vec![TimeSignature { tick: 1, beats: 3, unit: 4 }],
        tracks: vec![Track { notes: vec![note(0, 480, 60, 100, 0)], ..Track::default() }],
        ..Smf::default()
    };
    let path = saved(&dir, "near.mid", &late);
    let mut s = Session::default();
    assert_eq!(run(&mut s, "file.midiInfo", json!({"path": path}))["signature"], "4/4");
    let out = run(&mut s, "file.importMidi", json!({"path": path, "mode": "newProject"}));
    // An off-bar change takes effect at the next bar line.
    assert_eq!(s.project.bars().sections().map(|s| (s.tick, s.beats, s.unit)).collect::<Vec<_>>(), [(0, 4, 4), (384, 3, 4)]);
    assert_eq!((&out["signature"], &out["markers"]), (&json!("4/4"), &json!(1)));
    sound(&s);
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn a_signature_at_the_start_stays_the_opening_one_when_a_later_one_rounds_to_it_from_an_earlier_track() {
    let dir = folder("signature-tie");
    // Format 2 at 3840 PPQ: 3/4 one tick in on the first track, 6/8 at the start on the second.
    // Both round to the start, the 3/4 first (track order).
    let (three_four, six_eight): (&[u8], &[u8]) = (&[0xFF, 0x58, 4, 3, 2, 24, 8], &[0xFF, 0x58, 4, 6, 3, 24, 8]);
    let (on, off): (&[u8], &[u8]) = (&[0x90, 60, 100], &[0x80, 60, 0]);
    let mut bytes = raw_midi(3840, &[vec![(1, three_four), (1, on), (3840, off)], vec![(0, six_eight)]]);
    bytes[9] = 2;
    let path = dir.join("tie.mid");
    std::fs::write(&path, bytes).unwrap();
    let path = path.to_str().unwrap();
    let mut s = Session::default();
    assert_eq!(run(&mut s, "file.midiInfo", json!({"path": path}))["signature"], "6/8");
    let out = run(&mut s, "file.importMidi", json!({"path": path, "mode": "newProject"}));
    // The 3/4 takes effect at the next bar line of 6/8.
    assert_eq!(s.project.bars().sections().map(|s| (s.tick, s.beats, s.unit)).collect::<Vec<_>>(), [(0, 6, 8), (288, 3, 4)]);
    assert_eq!((&out["signature"], &out["markers"]), (&json!("6/8"), &json!(1)));
    sound(&s);
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn signatures_that_round_to_the_start_keep_the_file_order_when_a_later_one_repeats_the_opening_one() {
    let dir = folder("signature-repeat");
    // Format 2 at 7680 PPQ: 6/8 one tick in and 3/4 two ticks in on the first track, 6/8 at the
    // start on the second. All three round to the start.
    let (three_four, six_eight): (&[u8], &[u8]) = (&[0xFF, 0x58, 4, 3, 2, 24, 8], &[0xFF, 0x58, 4, 6, 3, 24, 8]);
    let (on, off): (&[u8], &[u8]) = (&[0x90, 60, 100], &[0x80, 60, 0]);
    let mut bytes = raw_midi(7680, &[vec![(1, six_eight), (2, three_four), (2, on), (7680, off)], vec![(0, six_eight)]]);
    bytes[9] = 2;
    let path = dir.join("repeat.mid");
    std::fs::write(&path, bytes).unwrap();
    let path = path.to_str().unwrap();
    let mut s = Session::default();
    assert_eq!(run(&mut s, "file.midiInfo", json!({"path": path}))["signature"], "6/8");
    let out = run(&mut s, "file.importMidi", json!({"path": path, "mode": "newProject"}));
    // The repeated 6/8 changes nothing; the 3/4 after it takes effect at the next bar line.
    assert_eq!(s.project.bars().sections().map(|s| (s.tick, s.beats, s.unit)).collect::<Vec<_>>(), [(0, 6, 8), (288, 3, 4)]);
    assert_eq!((&out["signature"], &out["markers"]), (&json!("6/8"), &json!(1)));
    sound(&s);
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn a_song_opening_in_its_own_signature_exports_that_one() {
    let dir = folder("opening");
    let path = dir.join("out.mid").to_str().unwrap().to_string();
    let mut s = Session::default();
    run(&mut s, "channel.fillSteps", json!({"every": 4}));
    run(&mut s, "playlist.addClip", json!({"start": 0, "len": 1536}));
    run(&mut s, "playlist.timeSignature", json!({"start": 0, "end": 864, "name": "3/4"}));
    let signatures = |path: &str| midi::read(&std::fs::read(path).unwrap()).unwrap().time_signatures;
    // One opening event in the arrangement's 3/4, then the 4/4 it gives back.
    run(&mut s, "file.exportMidi", json!({"path": path, "what": "song"}));
    assert_eq!(signatures(&path), [TimeSignature { tick: 0, beats: 3, unit: 4 }, TimeSignature { tick: 864, beats: 4, unit: 4 }]);
    // A pattern stays in the project's own.
    run(&mut s, "file.exportMidi", json!({"path": path, "what": "pattern"}));
    assert_eq!(signatures(&path), [TimeSignature { tick: 0, beats: 4, unit: 4 }]);
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn an_export_writes_what_is_written_or_what_is_heard() {
    let dir = folder("export");
    let path = dir.join("out.mid").to_str().unwrap().to_string();
    let mut s = written();
    let read = |s: &mut Session, options: Value| {
        let mut p = options;
        p["path"] = json!(path);
        let out = run(s, "file.exportMidi", p);
        (out, midi::read(&std::fs::read(&path).unwrap()).unwrap())
    };
    let notes = |track: &Track| track.notes.iter().map(|n| (n.start, n.len, n.key, n.vel)).collect::<Vec<_>>();
    let names = |smf: &Smf| smf.tracks.iter().map(|t| t.name.clone()).collect::<Vec<_>>();

    // As written: every channel with notes that a file can hold, each note where and as long as it is.
    let (out, smf) = read(&mut s, json!({"what": "pattern"}));
    assert_eq!(names(&smf), ["Kick", "Echo", "Arp", "Silent"]);
    assert_eq!(notes(&smf.tracks[0]), [(0, 24, 36, 127), (24, 24, 36, 127)]);
    assert_eq!(notes(&smf.tracks[1]), [(0, 24, 60, 127), (96, 24, 62, 127)]);
    assert_eq!(notes(&smf.tracks[2]), [(192, 72, 60, 127), (192, 72, 64, 127)]);
    assert_eq!(out["dropped"], json!({"muted notes": 1, "slide notes": 1, "note pans": 1, "note fine pitches": 1}));
    assert_eq!(
        (&out["tracks"], &out["notes"], smf.format, smf.tempo(), &smf.time_signatures[0]),
        (&json!(4), &json!(7), 1, 120.0, &TimeSignature { tick: 0, beats: 4, unit: 4 })
    );
    // Drums are on the tenth channel, the synths on the others in turn, each with its level, pan and a program of its family.
    assert_eq!(smf.tracks.iter().map(|t| t.notes[0].channel).collect::<Vec<_>>(), [DRUMS, 1, 2, 3]);
    let setup = |track: &Track| track.changes.iter().map(|c| (c.what, c.value)).collect::<Vec<_>>();
    assert_eq!(setup(&smf.tracks[1]), [(What::Program, 80), (What::Control(cc::VOLUME), 99), (What::Control(cc::PAN), 64)]);
    assert_eq!(setup(&smf.tracks[0]), [(What::Control(cc::VOLUME), 99), (What::Control(cc::PAN), 64)]);

    // As heard: the swung kick, the echoes, the layer's copy of them, the arpeggio played out, and no silent channel.
    let (out, smf) = read(&mut s, json!({"what": "pattern", "expand": true}));
    assert_eq!(names(&smf), ["Kick", "Layer", "Echo", "Arp"]);
    assert_eq!(notes(&smf.tracks[0]), [(0, 24, 36, 127), (32, 24, 36, 127)]);
    let echoes = [(0, 24, 60, 127), (24, 24, 72, 64), (48, 24, 84, 32), (96, 24, 62, 127), (120, 24, 74, 64), (144, 24, 86, 32)];
    assert_eq!(notes(&smf.tracks[2]), echoes);
    assert_eq!(notes(&smf.tracks[1]), [(0, 24, 60, 127), (96, 24, 62, 127)], "the layer plays the notes, not the echoes");
    assert_eq!(notes(&smf.tracks[3]), [(192, 12, 60, 127), (216, 12, 64, 127), (240, 12, 60, 127)]);
    assert_eq!(
        (setup(&smf.tracks[1]), &out["dropped"]["slide notes"]),
        (vec![(What::Program, 80), (What::Control(cc::VOLUME), 127), (What::Control(cc::PAN), 127)], &json!(1))
    );

    // One track for all: a format 0 file. The song: nothing, with no clips.
    let (out, smf) = read(&mut s, json!({"what": "pattern", "split": "single"}));
    assert_eq!((smf.format, smf.tracks.len(), smf.tracks[0].notes.len(), &out["tracks"]), (0, 1, 7, &json!(4)));
    assert_eq!(read(&mut s, json!({"what": "song"})).0["notes"], 0);
    // file.export, the export dialog's command, takes both as options of its own: the same file.
    for (expand, one_track) in [(false, false), (true, false), (false, true), (true, true)] {
        run(&mut s, "file.export", json!({"path": path, "format": "midi", "mode": "pattern", "expand": expand, "one_track": one_track}));
        let exported = std::fs::read(&path).unwrap();
        read(&mut s, json!({"what": "pattern", "expand": expand, "split": if one_track { "single" } else { "byChannel" }}));
        assert!(std::fs::read(&path).unwrap() == exported, "expand {expand}, one track {one_track}");
    }
    for bad in [json!({"what": "loop"}), json!({"split": "tracks"}), json!({})] {
        assert!(s.execute("file.exportMidi", &bad).is_err() || bad.get("path").is_some(), "{bad}");
    }

    // The song walks the playlist: a clip plays the notes that start inside it, where it lies; a
    // muted clip and a muted track play nothing. Markers and the tempo curve go along.
    let of = ClipSource::Pattern { index: 0 };
    let p = s.edit();
    p.clips = vec![
        clip(0, 384, 96, of.clone()),
        Clip { offset: 96, ..clip(1, 960, 384, of.clone()) },
        Clip { muted: true, ..clip(2, 0, 384, of.clone()) },
        clip(3, 0, 384, of),
    ];
    p.tracks[3].muted = true;
    run(&mut s, "marker.add", json!({"tick": 384, "name": "Drop"}));
    let level = |bpm: f32| (bpm - TEMPO_RANGE.0) / (TEMPO_RANGE.1 - TEMPO_RANGE.0);
    run(&mut s, "automation.add", json!({"target": {"type": "tempo"}, "points": [[0, level(120.0)], [384, level(120.0)], [768, level(168.0)]], "place": true}));
    let (out, smf) = read(&mut s, json!({}));
    // The first clip is cut to its first beat; the second starts a beat into the pattern.
    assert_eq!(notes(&smf.tracks[0]), [(384, 24, 36, 127), (408, 24, 36, 127)]);
    assert_eq!(notes(&smf.tracks[1]), [(384, 24, 60, 127), (960, 24, 62, 127)]);
    assert_eq!((notes(&smf.tracks[2]), notes(&smf.tracks[3])), (vec![(1056, 72, 60, 127), (1056, 72, 64, 127)], vec![(384, 96, 50, 127)]));
    assert_eq!(smf.markers, [marker(384, "Drop")]);
    // The ramp from 120 to 168 over a bar is read every 12 ticks: 1.5 BPM a step.
    assert!(out["tempo_changes"].as_u64().unwrap() >= 31 && smf.tempos[1].tick == 396, "{out}");
    assert!(smf.tempos.windows(2).take(31).all(|w| (w[1].bpm - w[0].bpm - 1.5).abs() < 1e-3), "{:?}", smf.tempos);
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn a_piano_roll_exports_its_own_score_alone() {
    let dir = folder("channel");
    let path = dir.join("melody.mid").to_str().unwrap().to_string();
    let mut p = Project::default();
    let synth = |name: &str| Channel { name: name.into(), plugin: Plugin::new(PluginKind::TripleOsc), ..Channel::default() };
    let bass = p.add_channel(synth("Bass")).unwrap();
    // Fifteen melodic MIDI channels later, the melody uses the same MIDI channel as the bass.
    for _ in 0..14 {
        p.add_channel(synth("Unused")).unwrap();
    }
    let melody = p.add_channel(synth("Melody")).unwrap();
    let n = |start: u32, len: u32, key: u8, vel: u8| Note { start, len, key, vel: f32::from(vel) / 127.0, ..Note::default() };
    p.patterns[0].notes.insert(p.channels[bass].id, vec![n(0, 96, 36, 120), n(96, 96, 43, 110)]);
    // The melody waits a beat and a step before it starts.
    p.patterns[0].notes.insert(p.channels[melody].id, vec![n(120, 48, 72, 90), n(168, 24, 74, 64), n(288, 96, 76, 127)]);
    p.patterns.push(Pattern::default());
    let mut s = Session::new(p);
    s.channel = melody;
    let source = s.project.patterns[0].clone();

    let out = run(&mut s, "file.exportMidi", json!({"path": path, "what": "channel"}));
    assert_eq!((&out["tracks"], &out["notes"]), (&json!(1), &json!(3)));
    assert_eq!(out["warnings"], json!([]));
    assert_eq!(s.project.patterns[0], source, "the source pattern is left as it was");
    // Back into an empty pattern: the melody, rest and all, and nothing of the bass.
    run(&mut s, "file.importMidi", json!({"path": path, "mode": "intoPattern", "pattern": 1, "channel": melody}));
    assert_eq!(notes_of(&s, 1, melody), notes_of(&s, 0, melody));
    assert_eq!(notes_of(&s, 1, melody)[0], (120, 48, 72, 90));
    assert!(notes_of(&s, 1, bass).is_empty());

    let both = run(&mut s, "file.exportMidi", json!({"path": path, "what": "pattern"}));
    assert!(both["warnings"].as_array().unwrap().iter().any(|w| w.as_str().unwrap().contains("share")));

    // Another channel by its index; one that is not there is an error.
    assert_eq!(run(&mut s, "file.exportMidi", json!({"path": path, "what": "channel", "channel": bass}))["notes"], 2);
    assert!(s.execute("file.exportMidi", &json!({"path": path, "what": "channel", "channel": 99})).is_err());
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn a_drum_score_returns_to_the_piano_roll_at_its_written_pitches() {
    let dir = folder("drum-score");
    let path = dir.join("score.mid");
    for kind in [PluginKind::DrumSynth, PluginKind::DrumMachine, PluginKind::DrumPads] {
        let mut s = Session::default();
        let ch = s.edit().add_channel(Channel { plugin: Plugin::new(kind), ..Channel::default() }).unwrap();
        s.channel = ch;
        for (start, key) in [(120, 60), (168, 64)] {
            run(&mut s, "note.add", json!({"start": start, "key": key, "len": 24}));
        }
        s.edit().patterns.push(Pattern::default());
        run(&mut s, "file.exportMidi", json!({"what": "channel", "path": path}));
        run(&mut s, "file.importMidi", json!({"mode": "intoPattern", "pattern": 1, "path": path}));
        assert_eq!(notes_of(&s, 1, ch), notes_of(&s, 0, ch), "{kind:?}");
    }
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn deeply_nested_score_notes_use_another_track_when_the_midi_channels_run_out() {
    let dir = folder("nested-score");
    let path = dir.join("score.mid");
    for kind in [PluginKind::TripleOsc, PluginKind::DrumSynth] {
        let mut s = Session::default();
        let ch = s.edit().add_channel(Channel { plugin: Plugin::new(kind), ..Channel::default() }).unwrap();
        let id = s.project.channels[ch].id;
        let score = (0..16).map(|i| Note { key: 36, start: 120 + i, len: 40 - 2 * i, vel: 1.0, ..Note::default() }).collect();
        s.edit().patterns[0].notes.insert(id, score);
        s.edit().patterns.push(Pattern::default());
        s.channel = ch;
        let out = run(&mut s, "file.exportMidi", json!({"what": "channel", "path": path}));
        assert_eq!(out["tracks"], 2);
        assert_eq!(out["warnings"], json!([]));
        // A single-track request cannot represent this score. The file already saved still imports.
        assert!(s.execute("file.exportMidi", &json!({"what": "channel", "path": path, "split": "single"})).is_err());
        run(&mut s, "file.importMidi", json!({"mode": "intoPattern", "pattern": 1, "path": path}));
        assert_eq!(notes_of(&s, 1, ch), notes_of(&s, 0, ch));
    }
    std::fs::remove_dir_all(dir).unwrap();
}

/// What a file holds of the song, for every channel: (start, length, key, velocity) in order.
fn song_notes(p: &Project) -> Vec<Vec<(u32, u32, u8, u8)>> {
    let lists = p.channels.iter().map(|ch| {
        let mut notes: Vec<_> = (p.clips.iter().filter(|c| plays(p, c)))
            .filter_map(|c| match c.source {
                ClipSource::Pattern { index } => Some((c, p.patterns[index].notes.get(&ch.id)?)),
                _ => None,
            })
            .flat_map(|(c, notes)| notes.iter().filter(move |n| !n.muted && !n.slide && n.start >= c.offset && n.start < c.offset + c.len).map(move |n| (c, n)))
            .map(|(c, n)| (n.start + c.start - c.offset, n.len, file_key(&ch.plugin, n.key), (n.vel * 127.0).round().clamp(1.0, 127.0) as u8))
            .collect();
        notes.sort_unstable();
        notes
    });
    lists.collect()
}

#[test]
fn the_demo_songs_come_back_from_a_file_note_for_note_with_their_tempo_map() {
    let dir = folder("round");
    for demo in crate::songs::DEMOS {
        let path = dir.join(format!("{}.mid", demo.id)).to_str().unwrap().to_string();
        let mut s = Session::default();
        run(&mut s, "file.openDemo", json!({"name": demo.id}));
        // A tempo curve over the first eight bars: a ramp up, one back down, then level.
        let (bar, level) = (s.project.bar_ticks(), |bpm: f32| (bpm - TEMPO_RANGE.0) / (TEMPO_RANGE.1 - TEMPO_RANGE.0));
        let (slow, fast) = (level(s.project.tempo), level(s.project.tempo + 30.0));
        run(
            &mut s,
            "automation.add",
            json!({"target": {"type": "tempo"}, "points": [[0, slow], [bar * 2, fast], [bar * 4, slow], [bar * 8, slow]], "place": true}),
        );
        run(&mut s, "marker.add", json!({"tick": bar * 4, "name": "Half way"}));
        let out = run(&mut s, "file.exportMidi", json!({"path": path, "expand": false}));

        let mut back = Session::default();
        let read = run(&mut back, "file.importMidi", json!({"path": path, "mode": "newProject"}));
        sound(&back);
        let (was, is) = (&*s.project, &*back.project);
        // Every channel with notes, by name, with the notes it had: start, key, length, velocity.
        let named = |p: &Project| p.channels.iter().map(|c| c.name.clone()).collect::<Vec<_>>();
        let went = song_notes(was);
        let sounding: Vec<String> = was.channels.iter().zip(&went).filter(|(_, notes)| !notes.is_empty()).map(|(c, _)| c.name.clone()).collect();
        let went: Vec<_> = went.into_iter().filter(|notes| !notes.is_empty()).collect();
        assert_eq!(named(is), sounding, "{}", demo.id);
        let came: Vec<_> = (0..is.channels.len())
            .map(|ch| {
                let mut notes: Vec<_> =
                    notes_of(&back, 0, ch).into_iter().map(|(start, len, key, vel)| (start, len, file_key(&is.channels[ch].plugin, key), vel)).collect();
                notes.sort_unstable();
                notes
            })
            .collect();
        assert_eq!(came, went, "{}", demo.id);
        assert_eq!((read["notes"].as_u64(), read["dropped"].clone()), (out["notes"].as_u64(), json!({})), "{}: {read}", demo.id);
        // The instruments a program stands for come back as they were; the drums on a Drum Machine.
        for (old, new) in was.channels.iter().filter(|c| sounding.contains(&c.name)).zip(&is.channels) {
            let expected =
                if is_drums(old.plugin.kind) { PluginKind::DrumMachine } else { program_of(old.plugin.kind).map_or(PluginKind::Pluck, |_| old.plugin.kind) };
            assert_eq!(new.plugin.kind, expected, "{}: {}", demo.id, old.name);
            assert!((new.volume - old.volume).abs() < 0.005 && (new.pan - old.pan).abs() < 0.01, "{}: {}", demo.id, old.name);
        }
        // The signature, the markers, and the tempo all along: within the thinning, and the step
        // the curve is read at where it bends (30 BPM over two bars).
        let marked = |p: &Project| p.markers.iter().map(|m| (m.tick, m.name.clone())).collect::<Vec<_>>();
        assert_eq!(((is.beats_per_bar, is.beat_unit), marked(is)), ((was.beats_per_bar, was.beat_unit), marked(was)), "{}", demo.id);
        let step = 30.0 / f64::from(bar * 2) * f64::from(TEMPO_GRID) * 3.0;
        for tick in (0..was.song_len()).step_by(7).map(f64::from) {
            let (a, b) = (tempo_at(was, tick), tempo_at(is, tick));
            assert!((a - b).abs() <= TEMPO_TOLERANCE + step, "{} at {tick}: {a} was read back as {b}", demo.id);
        }
        let (a, b) = (loopcraft_audio::song_secs(was, f64::from(was.song_len())), loopcraft_audio::song_secs(is, f64::from(was.song_len())));
        assert!((a - b).abs() < a * 0.002, "{}: {a} s came back as {b} s", demo.id);
    }
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn a_previewed_file_plays_its_notes_at_its_timing_and_changes_nothing() {
    let dir = folder("preview");
    // At 60 BPM a beat is a second: A4 for half a second, then A5 at one second.
    let two = Smf {
        ppq: 96,
        tempos: vec![Tempo { tick: 0, bpm: 60.0 }],
        tracks: vec![Track { notes: vec![note(0, 48, 69, 100, 0), note(96, 48, 81, 100, 0)], ..Track::default() }],
        ..Smf::default()
    };
    let path = saved(&dir, "two.mid", &two);

    let (audio, info) = preview(&Session::default(), &path).unwrap();
    assert_eq!(info["notes"], 2);
    let rate = f64::from(audio.sample_rate);
    let span = |from: f64, to: f64| &audio.channels[0][(from * rate) as usize..(to * rate) as usize];
    let crossings = |x: &[f32]| x.windows(2).filter(|w| (w[0] < 0.0) != (w[1] < 0.0)).count();
    let peak = |x: &[f32]| x.iter().fold(0.0f32, |m, v| m.max(v.abs()));
    // Each pitch sounds where the file has it, at its frequency (two crossings a cycle over 0.3 s).
    assert!(crossings(span(0.05, 0.35)).abs_diff(264) <= 3, "{}", crossings(span(0.05, 0.35)));
    assert!(crossings(span(1.05, 1.35)).abs_diff(528) <= 3, "{}", crossings(span(1.05, 1.35)));
    assert!(peak(span(0.6, 0.95)) < 1e-6, "silent between the notes");
    assert!(peak(&audio.channels[0]) <= 0.9);

    let mut s = Session::default();
    let before = (s.project.channels.len(), s.project.patterns.len());
    let said = run(&mut s, "browser.preview", json!({"path": path}));
    assert!(said["summary"].as_str().unwrap().contains("2 notes"), "{said}");
    assert_eq!((s.project.channels.len(), s.project.patterns.len()), before, "no channel, no pattern");
    assert!(!s.can_undo(), "no undo step");
    let output_rate = s.with_renderer(|r| r.sample_rate());
    let frames = |secs: f32| vec![0.0f32; 2 * (secs * output_rate) as usize];
    let mut block = frames(0.2);
    s.with_renderer(|r| r.render(&mut block));
    assert!(peak(&block) > 0.05, "heard with the transport stopped");

    // Another file replaces it: the first note, which still had a quarter second to go, stops.
    let late = Smf { ppq: 96, tracks: vec![Track { notes: vec![note(192, 48, 60, 100, 0)], ..Track::default() }], ..Smf::default() };
    run(&mut s, "browser.preview", json!({"path": saved(&dir, "late.mid", &late)}));
    let mut block = frames(0.25);
    s.with_renderer(|r| r.render(&mut block));
    assert!(peak(&block) < 1e-6, "the old notes stopped");
    std::fs::write(dir.join("bad.mid"), b"broken").unwrap();
    assert!(s.execute("browser.preview", &json!({"path": dir.join("bad.mid")})).is_err());
    assert!(s.with_renderer(|r| r.preview_pos()).is_none(), "a failed replacement leaves the preview stopped");
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn preview_keeps_sub_project_tick_notes_and_tempo_changes() {
    let dir = folder("preview-ppq");
    for (ppq, change, second) in [(960, 2, 4), (3840, 1, 1)] {
        let mut smf = Smf {
            ppq,
            tempos: vec![Tempo { tick: change, bpm: 60.0 }],
            tracks: vec![Track { notes: vec![note(0, 120, 69, 100, 0)], ..Track::default() }],
            ..Smf::default()
        };
        let (first, _) = preview(&Session::default(), &saved(&dir, "first.mid", &smf)).unwrap();
        smf.tracks[0].notes.push(note(second, 120, 81, 100, 0));
        let (both, _) = preview(&Session::default(), &saved(&dir, "both.mid", &smf)).unwrap();
        // 120 BPM up to the change, then 60. The second tone starts with a zero sample.
        let onset = ((0.5 * f64::from(change) + f64::from(second - change)) / f64::from(ppq) * f64::from(PREVIEW_RATE)) as usize;
        assert_eq!(&first.channels[0][..=onset], &both.channels[0][..=onset]);
        assert_ne!(first.channels[0][onset + 1], both.channels[0][onset + 1]);
    }
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn preview_and_import_agree_on_duration_after_a_trailing_controller() {
    let dir = folder("preview-duration");
    let smf = Smf {
        ppq: 480,
        tracks: vec![Track { notes: vec![note(0, 480, 60, 100, 0)], changes: vec![set(3840, 0, What::Control(cc::VOLUME), 80)], ..Track::default() }],
        ..Smf::default()
    };
    let params = json!({"path": saved(&dir, "trailing.mid", &smf)});
    let mut session = Session::default();
    let heard = run(&mut session, "browser.preview", params.clone());
    let dialog = run(&mut session, "view.midiImport", params);
    assert_eq!(heard["seconds"], 0.5);
    assert_eq!(heard["summary"], dialog["summary"]);
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn preview_plays_high_pitches_without_folded_harmonics() {
    for key in 125..=127 {
        let smf = Smf { ppq: 96, ticks: 96, tracks: vec![Track { notes: vec![note(0, 96, key, 100, 0)], ..Track::default() }], ..Smf::default() };
        let (audio, _) = render_preview(&smf);
        let rate = f64::from(audio.sample_rate);
        let hz = 440.0 * 2.0_f64.powf((f64::from(key) - 69.0) / 12.0);
        assert!(hz < rate / 2.0);
        let strength = |frequency: f64| {
            let mut re = 0.0;
            let mut im = 0.0;
            for (i, &sample) in audio.channels[0].iter().enumerate() {
                let (sin, cos) = (std::f64::consts::TAU * frequency * i as f64 / rate).sin_cos();
                re += f64::from(sample) * cos;
                im += f64::from(sample) * sin;
            }
            re.hypot(im) / audio.frames() as f64
        };
        assert!(strength(hz) > 0.02, "missing fundamental at {hz} Hz");
        assert!(strength(rate - 2.0 * hz) < 0.001, "aliased second harmonic for key {key}");
    }
}

#[test]
fn preview_reports_limits_that_affect_the_audition() {
    let dir = folder("preview-limits");
    let mut notes = vec![note(0, 384, 69, 100, 0)];
    notes.extend((0..PREVIEW_NOTES as u32).map(|i| note(60_000 + i, 1, 81, 100, 0)));
    let smf = Smf { ppq: 96, tracks: vec![Track { notes, ..Track::default() }], ..Smf::default() };
    let result = run(&mut Session::default(), "browser.preview", json!({"path": saved(&dir, "limited.mid", &smf)}));
    let summary = result["summary"].as_str().unwrap();
    assert!(summary.starts_with("first 20000 notes, first 300 seconds, 1 s hold limit · Partial preview"), "{summary}");
    std::fs::remove_dir_all(dir).unwrap();
}

/// A single hit across a tempo step. At 8192 Hz a bar at either tempo ends on a block boundary.
fn tempo_step((before, after): (f32, f32), end: u32, (start, len): (u32, u32), delay: f32, pulse: bool) -> (Project, Arc<loopcraft_audio::SampleBank>) {
    let mut p = Project { tempo: before, ..Project::default() };
    let mut bank = loopcraft_audio::SampleBank::new();
    let ch = if pulse {
        bank.insert("pulse".into(), Arc::new(loopcraft_dsp::AudioBuffer { sample_rate: 8192, channels: vec![vec![0.5; 64]] }));
        let mut sampler = Plugin::new(PluginKind::Sampler);
        sampler.sample = "pulse".into();
        p.channels[0].plugin = sampler;
        0
    } else {
        2
    };
    assert!(p.channels[ch].settings.set("offset", delay));
    p.patterns[0].notes.insert(p.channels[ch].id, vec![Note { start, len, key: 60, ..Note::default() }]);
    let value = (after - TEMPO_RANGE.0) / (TEMPO_RANGE.1 - TEMPO_RANGE.0);
    p.automation.push(AutomationClip { target: Target::Tempo, points: vec![AutoPoint::at(0, value)], ..AutomationClip::default() });
    p.clips = vec![clip(0, 0, end, ClipSource::Pattern { index: 0 }), clip(1, 384, 384, ClipSource::Automation { index: 0 })];
    (p, Arc::new(bank))
}

fn one_hit(p: &Project, tick: u32) {
    let smf = file_of(p, 0, true, None, false, true, &mut Report::default()).unwrap();
    let starts = smf.tracks.iter().flat_map(|track| track.notes.iter().map(|n| n.start)).collect::<Vec<_>>();
    assert_eq!(starts, [tick]);
}

fn one_block(p: &Project, bank: &Arc<loopcraft_audio::SampleBank>, from: f64) -> Vec<f32> {
    let mut r = loopcraft_audio::Renderer::new(Arc::new(p.clone()), bank.clone(), 8192.0);
    r.mode = loopcraft_audio::PlayMode::Song;
    r.seek(from);
    r.play();
    let mut out = vec![0.0; 2 * 2048];
    r.render(&mut out);
    out
}

#[test]
fn a_delayed_hit_keeps_its_milliseconds_across_a_tempo_change_in_the_file() {
    let (p, bank) = tempo_step((120.0, 240.0), 384, (380, 4), 100.0, false);
    let smf = file_of(&p, 0, true, None, false, true, &mut Report::default()).unwrap();
    assert!(smf.tempos.iter().any(|t| t.tick == 384 && (t.bpm - 240.0).abs() < 1e-3));
    let seconds = clock(&smf);
    let at = seconds(smf.tracks[0].notes[0].start);
    // Four ticks at 120 BPM, then the rest of the delay at 240 BPM. Allow a MIDI
    // tick for rounding and a sample or two for the attack.
    assert!((at - seconds(380) - 0.100).abs() < 0.003);
    let out = loopcraft_audio::render_offline(Arc::new(p), bank, 8000, loopcraft_audio::PlayMode::Song, 0.5);
    let onset = out.channels[0].iter().position(|s| s.abs() > 1e-4).unwrap();
    assert!((at - onset as f64 / 8000.0).abs() < 0.003);
}

#[test]
fn a_delay_inside_a_clip_fires_once_across_a_tempo_step_in_either_direction() {
    for (before, after) in [(240.0, 120.0), (120.0, 240.0)] {
        let (p, bank) = tempo_step((before, after), 388, (370, 12), 60.0, true);
        let smf = file_of(&p, 0, true, None, false, true, &mut Report::default()).unwrap();
        let seconds = clock(&smf);
        let at = seconds(smf.tracks[0].notes[0].start);
        assert!((at - seconds(370) - 0.060).abs() < 0.003);
        let p = Arc::new(p);
        for (from, to) in [(0, 768), (384, 768), (384, 388)] {
            let (out, _) = loopcraft_audio::render_span(p.clone(), bank.clone(), 8192, loopcraft_audio::PlayMode::Song, Some((from, to)), 0.5);
            let pulse = &out.channels[0];
            let heard = |s: &f32| s.abs() > 1e-4;
            if !(seconds(from)..seconds(to)).contains(&at) {
                assert!(!pulse.iter().any(heard), "neither the note nor its onset is in this range");
            } else {
                let first = pulse.iter().position(heard).expect("missing delayed hit");
                assert!((seconds(from) + first as f64 / 8192.0 - at).abs() < 0.003, "{before} to {after}, from {from}");
                assert!(pulse.iter().rposition(heard).unwrap() - first < 80, "only one short pulse");
            }
        }
    }
}

#[test]
fn a_slice_during_a_delay_that_crosses_a_tempo_step_keeps_one_hit() {
    let (mut p, bank) = tempo_step((120.0, 240.0), 768, (382, 4), 60.0, false);
    p.play_cut_notes = true;
    let hear = |p: &Project| {
        one_hit(p, 403);
        loopcraft_audio::render_offline(Arc::new(p.clone()), bank.clone(), 8192, loopcraft_audio::PlayMode::Song, 0.5)
    };
    // A single block from tick 360 to 408 spans both the step and the cut.
    let block = |p: &Project| one_block(p, &bank, 360.0);
    let whole = hear(&p);
    let unsliced = block(&p);
    assert!(whole.peak() > 0.0 && unsliced.iter().any(|s| s.abs() > 1e-4));
    // The old tempo puts the note-off at 397.52, but the delay actually runs
    // past the cut. Two hits on the same frame would still have just one onset.
    p.clips[0].len = 400;
    p.clips.push(Clip { offset: 400, ..clip(0, 400, 368, ClipSource::Pattern { index: 0 }) });
    assert!(hear(&p).channels == whole.channels, "the right piece must not double the hit");
    assert!(block(&p) == unsliced, "a cut in the same block must not double the hit");
    p.clips[0].muted = true;
    assert!(hear(&p).channels == whole.channels, "the right piece alone resumes the pending hit");
}

#[test]
fn a_tempo_drop_cannot_sort_a_resumed_pulse_ahead_of_its_original() {
    let (mut p, bank) = tempo_step((240.0, 120.0), 768, (382, 4), 60.0, true);
    p.play_cut_notes = true;
    assert!(p.channels[0].settings.set("max_voices", 2.0));
    let piece = |start, len| Clip { offset: start, ..clip(0, start, len, ClipSource::Pattern { index: 0 }) };
    let block = |p: &Project, from| {
        one_hit(p, 395);
        one_block(p, &bank, from)
    };
    // First straddle the tempo step and the cut, then seek into the wait.
    for from in [360.0, 384.0] {
        let whole = block(&p, from);
        assert!(whole.iter().any(|s| s.abs() > 1e-4));
        let mut sliced = p.clone();
        sliced.clips[0].len = 392;
        sliced.clips.push(piece(392, 376));
        assert!(block(&sliced, from) == whole);
        // Two successive cuts, with the pieces stored right to left.
        sliced.clips[0].len = 388;
        sliced.clips.insert(1, piece(388, 4));
        sliced.clips.reverse();
        assert!(block(&sliced, from) == whole);
    }
}

#[test]
fn a_swung_hit_belongs_to_the_slice_where_it_sounds() {
    let mut p = Project { tempo: 140.0, swing: 1.0, ..Project::default() };
    p.patterns[0].notes.insert(p.channels[2].id, vec![Note { start: 360, len: 12, key: 60, ..Note::default() }]);
    let pattern = ClipSource::Pattern { index: 0 };
    let hear = |p: &Project| {
        one_hit(p, 368);
        loopcraft_audio::render_offline(Arc::new(p.clone()), Arc::new(loopcraft_audio::SampleBank::new()), 14336, loopcraft_audio::PlayMode::Song, 0.5)
    };
    p.clips.push(clip(0, 0, 480, pattern.clone()));
    let whole = hear(&p);
    assert!(whole.peak() > 0.0);
    for resume in [false, true] {
        p.play_cut_notes = resume;
        p.clips = vec![Clip { offset: 364, ..clip(0, 364, 116, pattern.clone()) }];
        assert!(hear(&p).channels == whole.channels);
        p.clips.push(clip(0, 0, 364, pattern.clone()));
        assert!(hear(&p).channels == whole.channels);
    }
}

#[test]
fn an_as_heard_song_keeps_late_notes_once_past_their_clip() {
    let mut p = Project { tempo: 140.0, ..Project::default() };
    assert!(p.channels[2].settings.set("offset", 60.0));
    let hit = Note { start: 372, len: 12, key: 60, ..Note::default() };
    p.patterns[0].notes.insert(p.channels[2].id, vec![Note { muted: true, start: 371, ..hit.clone() }, hit]);
    let pattern = ClipSource::Pattern { index: 0 };
    p.clips = vec![clip(0, 0, 384, pattern.clone()), clip(0, 384, 384, pattern.clone())];
    let notes = |p: &Project, expand| {
        let smf = file_of(p, 0, true, None, false, expand, &mut Report::default()).unwrap();
        smf.tracks.iter().flat_map(|t| t.notes.iter().map(|n| (n.start, n.len))).collect::<Vec<_>>()
    };
    assert_eq!(notes(&p, false), [(372, 12), (756, 12)]);
    // At 140 BPM, 60 ms is 13.44 ticks. Each hit sounds just beyond the bar line.
    assert_eq!(notes(&p, true), [(385, 12), (769, 12)]);

    // Split a longer placement before the delayed onset. Each piece must agree on whose hit it is.
    let hear = |p: &Project| {
        loopcraft_audio::render_offline(Arc::new(p.clone()), Arc::new(loopcraft_audio::SampleBank::new()), 14336, loopcraft_audio::PlayMode::Song, 0.0)
    };
    p.clips = vec![clip(0, 0, 480, pattern.clone())];
    let once = hear(&p);
    assert!(once.peak() > 0.0);
    p.clips = vec![clip(0, 0, 384, pattern.clone()), Clip { offset: 384, ..clip(0, 384, 96, pattern) }];
    for resume in [false, true] {
        p.play_cut_notes = resume;
        assert_eq!(notes(&p, true), [(385, 12)]);
        assert!(hear(&p).channels == once.channels);
    }
    p.clips[0].muted = true;
    assert_eq!(notes(&p, true), [(385, 12)]);
    p.play_cut_notes = false;
    assert_eq!(notes(&p, true), [(385, 12)]);
    assert!(hear(&p).channels == once.channels);
    assert!(notes(&p, false).is_empty());
    p.clips[1].len = 1;
    assert!(notes(&p, true).is_empty(), "both starts are outside the short right piece");
    let last = Clip { offset: 385, ..clip(0, 385, 95, ClipSource::Pattern { index: 0 }) };
    p.clips.push(last);
    p.clips[0].muted = false;
    p.clips.reverse();
    assert_eq!(notes(&p, true), [(385, 12)], "one hit across a chain of slices");
    p.clips.truncate(1);
    p.clips[0].start = 386;
    p.clips[0].offset = 386;
    assert!(notes(&p, true).is_empty(), "an onset before the trim is a cut note");
}

#[test]
fn an_as_heard_song_plays_the_rest_of_a_note_its_clip_cuts_once() {
    let dir = folder("cut-notes");
    let path = dir.join("song.mid");
    let mut s = Session::default();
    let ch = run(&mut s, "channel.add", json!({"kind": "triple-osc"}))["channel"].clone();
    run(&mut s, "note.add", json!({"channel": ch, "start": 0, "key": 60, "len": 2 * PPQ}));
    run(&mut s, "playlist.addClip", json!({"start": 0, "len": 2 * PPQ}));
    run(&mut s, "playlist.sliceClip", json!({"clip": 0, "tick": PPQ}));
    let export = |s: &mut Session| {
        run(s, "file.exportMidi", json!({"path": path, "what": "song", "expand": true}));
        let smf = midi::read(&std::fs::read(&path).unwrap()).unwrap();
        smf.tracks.iter().flat_map(|t| t.notes.iter().map(|n| (n.start, n.len, n.key))).collect::<Vec<_>>()
    };
    let whole = vec![(0, 2 * PPQ, 60)];
    assert_eq!(export(&mut s), whole);
    run(&mut s, "options.playCutNotes", json!({"on": true}));
    assert_eq!(export(&mut s), whole, "the piece after the slice carries the note: no second one");
    run(&mut s, "playlist.removeClip", json!({"clip": 0}));
    assert_eq!(export(&mut s), [(PPQ, PPQ, 60)], "the piece alone plays the beat that is left");
    run(&mut s, "options.playCutNotes", json!({"on": false}));
    assert!(export(&mut s).is_empty());

    // Three beats over three slices, the first removed: the second resumes it, the third carries it on.
    let mut s = Session::default();
    let ch = run(&mut s, "channel.add", json!({"kind": "triple-osc"}))["channel"].clone();
    run(&mut s, "note.add", json!({"channel": ch, "start": 0, "key": 60, "len": 3 * PPQ}));
    run(&mut s, "playlist.addClip", json!({"start": 0, "len": 3 * PPQ}));
    run(&mut s, "playlist.sliceClip", json!({"clip": 0, "tick": 2 * PPQ}));
    run(&mut s, "playlist.sliceClip", json!({"clip": 0, "tick": PPQ}));
    run(&mut s, "options.playCutNotes", json!({"on": true}));
    assert_eq!(export(&mut s), [(0, 3 * PPQ, 60)], "one note through all three slices");
    run(&mut s, "playlist.removeClip", json!({"clip": 0}));
    assert_eq!(export(&mut s), [(PPQ, 2 * PPQ, 60)], "one note from the second slice on");
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn an_as_heard_song_reports_a_cut_notes_omissions_once_and_only_where_it_plays() {
    let dir = folder("cut-note-omissions");
    let path = dir.join("song.mid");
    let export = |s: &mut Session| {
        let answer = run(s, "file.exportMidi", json!({"path": path, "what": "song", "expand": true}));
        (answer["notes"].as_u64().unwrap(), answer["dropped"]["note pans"].as_u64().unwrap_or(0))
    };
    let mut s = Session::default();
    let ch = run(&mut s, "channel.add", json!({"kind": "triple-osc"}))["channel"].clone();
    // One panned note ending before the second beat, one held through three.
    run(&mut s, "note.add", json!({"channel": ch, "start": 0, "key": 60, "len": PPQ / 2, "pan": 0.5}));
    run(&mut s, "note.add", json!({"channel": ch, "start": 0, "key": 64, "len": 3 * PPQ, "pan": 0.5}));
    run(&mut s, "playlist.addClip", json!({"start": 0, "len": 3 * PPQ}));
    run(&mut s, "playlist.sliceClip", json!({"clip": 0, "tick": 2 * PPQ}));
    run(&mut s, "playlist.sliceClip", json!({"clip": 0, "tick": PPQ}));
    run(&mut s, "options.playCutNotes", json!({"on": true}));
    assert_eq!(export(&mut s), (2, 2), "the held note carried over both cuts loses its pan once");
    run(&mut s, "playlist.removeClip", json!({"clip": 0}));
    assert_eq!(export(&mut s), (1, 1), "the note that ended before the slices loses nothing");
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn an_as_heard_song_skips_omissions_for_a_filtered_note_at_the_cut() {
    let dir = folder("filtered-note-omissions");
    let path = dir.join("song.mid");
    let mut s = Session::default();
    let ch = run(&mut s, "channel.add", json!({"kind": "triple-osc"}))["channel"].clone();
    run(&mut s, "channel.settings", json!({"channel": ch, "key_low": 61}));
    run(&mut s, "note.add", json!({"channel": ch, "start": PPQ, "key": 60, "len": PPQ, "pan": 0.5}));
    run(&mut s, "note.add", json!({"channel": ch, "start": PPQ, "key": 61, "len": PPQ}));
    run(&mut s, "playlist.addClip", json!({"start": 0, "len": 2 * PPQ}));
    run(&mut s, "playlist.sliceClip", json!({"clip": 0, "tick": PPQ}));
    run(&mut s, "playlist.removeClip", json!({"clip": 0}));
    run(&mut s, "options.playCutNotes", json!({"on": true}));
    let answer = run(&mut s, "file.exportMidi", json!({"path": path, "what": "song", "expand": true}));
    let smf = midi::read(&std::fs::read(&path).unwrap()).unwrap();
    assert_eq!(smf.tracks.iter().flat_map(|t| t.notes.iter().map(|n| (n.start, n.key))).collect::<Vec<_>>(), [(PPQ, 61)]);
    assert!(answer["dropped"].get("note pans").is_none());
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn an_as_heard_song_carries_each_cut_note_of_its_own_placement() {
    let dir = folder("cut-notes-apart");
    let path = dir.join("song.mid");
    let onsets = |s: &mut Session| {
        run(s, "file.exportMidi", json!({"path": path, "what": "song", "expand": true}));
        let smf = midi::read(&std::fs::read(&path).unwrap()).unwrap();
        let mut on: Vec<_> = smf.tracks.iter().flat_map(|t| t.notes.iter().map(|n| (n.start, n.key))).collect();
        on.sort_unstable();
        on
    };
    let song = |notes: &[u32]| {
        let mut s = Session::default();
        let ch = run(&mut s, "channel.add", json!({"kind": "triple-osc"}))["channel"].clone();
        for len in notes {
            run(&mut s, "note.add", json!({"channel": ch, "start": 0, "key": 60, "len": len}));
        }
        run(&mut s, "playlist.addClip", json!({"start": 0, "len": 2 * PPQ}));
        run(&mut s, "options.playCutNotes", json!({"on": true}));
        s
    };

    // Two notes of one key and start, one ending before the cut: the long one is carried, in either order.
    for lens in [[2 * PPQ, PPQ / 2], [PPQ / 2, 2 * PPQ]] {
        let mut s = song(&lens);
        let whole = onsets(&mut s);
        assert_eq!(whole, [(0, 60), (0, 60)]);
        run(&mut s, "playlist.sliceClip", json!({"clip": 0, "tick": PPQ}));
        assert_eq!(onsets(&mut s), whole, "{lens:?}");
    }

    // Two aligned copies on one track, the later one sliced: the unsliced copy plays on past the
    // cut, so the right piece starts its own note, in either storage order.
    for reversed in [false, true] {
        let mut s = song(&[2 * PPQ]);
        let copy = s.project.clips[0].clone();
        s.edit().clips.push(copy);
        run(&mut s, "playlist.sliceClip", json!({"clip": 1, "tick": PPQ}));
        if reversed {
            s.edit().clips.reverse();
        }
        assert_eq!(onsets(&mut s), [(0, 60), (0, 60), (PPQ, 60)], "reversed: {reversed}");
        // Muted, the unsliced copy plays nothing past the cut: the sliced one carries its note.
        let unsliced = if reversed { 2 } else { 0 };
        run(&mut s, "playlist.muteClips", json!({"clips": [unsliced], "muted": true}));
        assert_eq!(onsets(&mut s), [(0, 60)], "muted, reversed: {reversed}");
        // Both copies sliced at the same tick: each carries its own note, as playback does.
        run(&mut s, "playlist.muteClips", json!({"clips": [unsliced], "muted": false}));
        run(&mut s, "playlist.sliceClip", json!({"clip": unsliced, "tick": PPQ}));
        assert_eq!(onsets(&mut s), [(0, 60), (0, 60)], "both sliced, reversed: {reversed}");
    }
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn an_as_heard_cut_arpeggio_leads_each_layer_with_the_keys_it_still_holds() {
    let dir = folder("cut-arp");
    let path = dir.join("song.mid");
    let mut s = Session::default();
    let synth = |s: &mut Session| run(s, "channel.add", json!({"kind": "triple-osc"}))["channel"].as_u64().unwrap() as usize;
    let (parent, child) = (synth(&mut s), synth(&mut s));
    run(&mut s, "channel.layer", json!({"channel": parent, "children": [child]}));
    run(&mut s, "channel.settings", json!({"channel": parent, "arp": "up", "arp_rate": 4}));
    // The child's short gate has ended the first key at the slice, but not the second.
    run(&mut s, "channel.settings", json!({"channel": child, "gate": 0.4}));
    run(&mut s, "note.add", json!({"channel": parent, "start": 0, "key": 60, "len": 2 * PPQ}));
    run(&mut s, "note.add", json!({"channel": parent, "start": 0, "key": 64, "len": 4 * PPQ}));
    run(&mut s, "playlist.addClip", json!({"start": 0, "len": 2 * PPQ}));
    run(&mut s, "options.playCutNotes", json!({"on": true}));
    // One track a channel with notes, in rack order: the parent's, then the child's.
    let keys = |s: &mut Session| {
        run(s, "file.exportMidi", json!({"path": path, "what": "song", "expand": true}));
        let smf = midi::read(&std::fs::read(&path).unwrap()).unwrap();
        smf.tracks.iter().map(|t| t.notes.iter().map(|n| (n.start, n.key)).collect::<Vec<_>>()).collect::<Vec<_>>()
    };
    let whole = keys(&mut s);
    assert_eq!(whole[1], [(0, 60), (0, 64)], "unsliced, the child (which does not arpeggiate) plays every key");
    // Both pieces: the parent carries its arpeggio on, and the child the key it still holds.
    run(&mut s, "playlist.sliceClip", json!({"clip": 0, "tick": PPQ}));
    let both = keys(&mut s);
    assert_eq!(both[0], whole[0], "the parent's arpeggio goes on through the cut");
    assert_eq!(both[1], whole[1], "the child's held key goes on through the cut");
    // The second piece alone: both start there, each with the keys it still holds.
    run(&mut s, "playlist.removeClip", json!({"clip": 0}));
    let alone = keys(&mut s);
    assert_eq!(alone.len(), 2, "the child has notes too");
    assert_eq!(alone[0].iter().map(|n| (n.0 >= PPQ, n.1)).collect::<BTreeSet<_>>(), BTreeSet::from([(true, 60), (true, 64)]));
    assert_eq!(alone[1], [(PPQ, 64)], "the child plays the key it still holds");
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn an_as_heard_layered_arpeggio_held_by_its_longer_key_goes_on_through_a_cut() {
    let dir = folder("cut-layer-arp");
    let path = dir.join("song.mid");
    let mut s = Session::default();
    let synth = |s: &mut Session| run(s, "channel.add", json!({"kind": "triple-osc"}))["channel"].as_u64().unwrap() as usize;
    let (parent, child) = (synth(&mut s), synth(&mut s));
    run(&mut s, "channel.layer", json!({"channel": parent, "children": [child]}));
    run(&mut s, "channel.settings", json!({"channel": child, "arp": "up", "arp_rate": "2 steps"}));
    // The first key ends before the arpeggio's second step; the second is held past the slice,
    // and past the step where the arpeggio comes round to the first again.
    run(&mut s, "note.add", json!({"channel": parent, "start": 0, "key": 60, "len": 12}));
    run(&mut s, "note.add", json!({"channel": parent, "start": 0, "key": 64, "len": 3 * PPQ / 2}));
    run(&mut s, "playlist.addClip", json!({"start": 0, "len": 2 * PPQ}));
    run(&mut s, "options.playCutNotes", json!({"on": true}));
    let keys = |s: &mut Session| {
        run(s, "file.exportMidi", json!({"path": path, "what": "song", "expand": true}));
        let smf = midi::read(&std::fs::read(&path).unwrap()).unwrap();
        smf.tracks.iter().map(|t| t.notes.iter().map(|n| (n.start, n.key)).collect::<Vec<_>>()).collect::<Vec<_>>()
    };
    let whole = keys(&mut s);
    assert!(whole[1].contains(&(PPQ / 2, 64)), "unsliced, the child's arpeggio runs on while the second key is held");
    assert!(whole[1].contains(&(PPQ, 64)) && !whole[1].contains(&(PPQ, 60)), "the key let go leaves the arpeggio: {:?}", whole[1]);
    run(&mut s, "playlist.sliceClip", json!({"clip": 0, "tick": PPQ / 2}));
    assert_eq!(keys(&mut s)[1], whole[1], "the cut starts nothing the unsliced chord does not play");
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn an_as_heard_layer_left_no_room_by_its_parents_arpeggio_starts_nothing_at_a_cut() {
    let dir = folder("cut-layer-full");
    let path = dir.join("song.mid");
    let mut s = Session::default();
    let synth = |s: &mut Session| run(s, "channel.add", json!({"kind": "triple-osc"}))["channel"].as_u64().unwrap() as usize;
    let (parent, child) = (synth(&mut s), synth(&mut s));
    run(&mut s, "channel.layer", json!({"channel": parent, "children": [child]}));
    // The parent's arpeggio and its echoes take every event the first key becomes.
    run(&mut s, "channel.settings", json!({"channel": parent, "arp": "up", "arp_rate": "1 step", "echoes": 16}));
    run(&mut s, "note.add", json!({"channel": parent, "start": 0, "key": 60, "len": 12}));
    run(&mut s, "note.add", json!({"channel": parent, "start": 0, "key": 64, "len": 2 * PPQ}));
    run(&mut s, "playlist.addClip", json!({"start": 0, "len": 2 * PPQ}));
    run(&mut s, "options.playCutNotes", json!({"on": true}));
    let keys = |s: &mut Session| {
        run(s, "file.exportMidi", json!({"path": path, "what": "song", "expand": true}));
        let smf = midi::read(&std::fs::read(&path).unwrap()).unwrap();
        smf.tracks.iter().map(|t| t.notes.iter().map(|n| (n.start, n.key)).collect::<Vec<_>>()).collect::<Vec<_>>()
    };
    let whole = keys(&mut s);
    assert!(whole[1].contains(&(0, 60)) && whole[1].contains(&(0, 64)), "the child still plays the whole chord: {:?}", whole[1]);
    run(&mut s, "playlist.sliceClip", json!({"clip": 0, "tick": 6}));
    assert_eq!(keys(&mut s), whole, "the cut starts nothing the unsliced chord does not play");
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn an_as_heard_layered_arpeggio_that_plays_off_the_keyboard_stays_silent_through_a_cut() {
    let dir = folder("cut-layer-off-keys");
    let path = dir.join("song.mid");
    let mut s = Session::default();
    let synth = |s: &mut Session| run(s, "channel.add", json!({"kind": "triple-osc"}))["channel"].as_u64().unwrap() as usize;
    let (parent, child) = (synth(&mut s), synth(&mut s));
    run(&mut s, "channel.layer", json!({"channel": parent, "children": [child]}));
    // Four octaves down, the child's only step plays the chord's lower key below the keyboard: nothing.
    run(&mut s, "channel.settings", json!({"channel": child, "arp": "up", "arp_rate": "2 steps", "coarse": -48}));
    run(&mut s, "note.add", json!({"channel": parent, "start": 0, "key": 36, "len": 6}));
    run(&mut s, "note.add", json!({"channel": parent, "start": 0, "key": 60, "len": 24}));
    run(&mut s, "playlist.addClip", json!({"start": 0, "len": 2 * PPQ}));
    run(&mut s, "options.playCutNotes", json!({"on": true}));
    let keys = |s: &mut Session| {
        run(s, "file.exportMidi", json!({"path": path, "what": "song", "expand": true}));
        let smf = midi::read(&std::fs::read(&path).unwrap()).unwrap();
        smf.tracks.iter().map(|t| t.notes.iter().map(|n| (n.start, n.key)).collect::<Vec<_>>()).collect::<Vec<_>>()
    };
    let whole = keys(&mut s);
    assert!(whole.get(1).is_none_or(Vec::is_empty), "unsliced, the child plays nothing: {whole:?}");
    // Sliced after the lower key has ended, the higher key leads what is left: still nothing starts.
    run(&mut s, "playlist.sliceClip", json!({"clip": 0, "tick": 12}));
    assert_eq!(keys(&mut s), whole, "the cut starts nothing the unsliced chord does not play");
    std::fs::remove_dir_all(dir).unwrap();
}

fn add_hold_curve(p: &mut Project, track: usize, start: u32, len: u32, target: Target, points: &[(u32, f32)]) -> usize {
    let index = p.automation.len();
    let pts = points.iter().map(|&(tick, value)| AutoPoint { mode: CurveMode::Hold, ..AutoPoint::at(tick, value) }).collect();
    p.automation.push(AutomationClip { name: "Curve".into(), target, points: pts, ..AutomationClip::default() });
    p.clips.push(clip(track, start, len, ClipSource::Automation { index }));
    index
}

fn track_events(track: &Track, what: What) -> Vec<(u32, i16)> {
    track.changes.iter().filter(|c| c.what == what).map(|c| (c.tick, c.value)).collect()
}

#[test]
fn song_export_writes_controllers_and_pitch_bend_and_round_trips() {
    let dir = folder("export-controllers-rt");
    let path = dir.join("song.mid").to_str().unwrap().to_string();
    let mut s = Session::default();
    let wave = run(&mut s, "channel.add", json!({"kind": "wavetable", "name": "Wave"}))["channel"].as_u64().unwrap() as usize;
    let strs = run(&mut s, "channel.add", json!({"kind": "strings", "name": "Strings"}))["channel"].as_u64().unwrap() as usize;
    run(&mut s, "note.add", json!({"channel": wave, "start": 0, "key": 60, "len": 384}));
    run(&mut s, "note.add", json!({"channel": strs, "start": 0, "key": 64, "len": 384}));
    run(&mut s, "playlist.addClip", json!({"start": 0, "len": 384}));

    let p = s.edit();
    let (wave_id, strs_id) = (p.channels[wave].id, p.channels[strs].id);
    let pitch_level = |semi: f32| Scale::linear(-PITCH_RANGE, PITCH_RANGE).level(semi);
    let pan_level = |pan: f32| Scale::linear(-1.0, 1.0).level(pan);
    add_hold_curve(p, 1, 0, 384, Target::ChannelVolume { channel: wave_id }, &[(0, 0.5), (96, 1.0), (192, 0.25)]);
    add_hold_curve(p, 2, 0, 384, Target::ChannelPan { channel: wave_id }, &[(0, pan_level(-0.5)), (192, pan_level(0.5))]);
    add_hold_curve(p, 3, 0, 384, Target::ChannelParam { channel: wave_id, param: wavetable::LFO_DEPTH }, &[(0, 0.2), (144, 0.8)]);
    add_hold_curve(p, 4, 0, 384, Target::ChannelPitch { channel: wave_id }, &[(0, pitch_level(12.0)), (192, pitch_level(-6.0))]);

    add_hold_curve(p, 5, 0, 384, Target::ChannelParam { channel: strs_id, param: strings::VIBRATO }, &[(0, 0.0), (96, 1.0)]);
    add_hold_curve(p, 6, 0, 384, Target::ChannelPitch { channel: strs_id }, &[(0, pitch_level(0.0)), (96, pitch_level(1.5)), (240, pitch_level(-1.0))]);

    let out = run(&mut s, "file.exportMidi", json!({"path": path, "what": "song"}));
    assert_eq!(out["dropped"], json!({}));
    let smf = midi::read(&std::fs::read(&path).unwrap()).unwrap();
    assert_eq!(smf.tracks.len(), 2);

    let wt = &smf.tracks[0];
    // No duplicate tick-0 CC 7 or CC 10 when automation covers tick 0.
    assert_eq!(track_events(wt, What::Control(cc::VOLUME)), [(0, 64), (96, 127), (192, 32)]);
    assert_eq!(track_events(wt, What::Control(cc::PAN)), [(0, 33), (192, 96)]);
    assert_eq!(track_events(wt, What::Control(cc::MODULATION)), [(0, 25), (144, 102)]);
    // Wide ±12 semitone pitch bend emits RPN 0 = 12 at tick 0 before the tick-0 Bend event.
    assert_eq!(track_events(wt, What::Bend), [(0, 8191), (192, -4096)]);
    let rpn_pos = wt.changes.iter().position(|c| c.tick == 0 && c.what == What::Control(RPN) && c.value == 0).unwrap();
    let data_pos = wt.changes.iter().position(|c| c.tick == 0 && c.what == What::Control(DATA_ENTRY) && c.value == 12).unwrap();
    let null_pos = wt.changes.iter().position(|c| c.tick == 0 && c.what == What::Control(RPN) && c.value == 127).unwrap();
    let bend_pos = wt.changes.iter().position(|c| c.tick == 0 && c.what == What::Bend).unwrap();
    assert!(rpn_pos < data_pos && data_pos < null_pos && null_pos < bend_pos, "{:?}", wt.changes);

    let st = &smf.tracks[1];
    assert_eq!(track_events(st, What::Control(cc::MODULATION)), [(0, 0), (96, 127)]);
    // Narrow ±1.5 semitone bend stays within default ±2 range: no RPN emitted.
    assert!(st.changes.iter().all(|c| !matches!(c.what, What::Control(RPN | RPN_FINE | DATA_ENTRY | DATA_ENTRY_FINE))));
    assert_eq!(track_events(st, What::Bend), [(96, 6143), (240, -4096)]);

    // Round-trip back via file.importMidi: no dropped events, matching automation curves.
    let mut back = Session::default();
    let read = run(&mut back, "file.importMidi", json!({"path": path, "mode": "newProject"}));
    assert_eq!(read["dropped"], json!({}), "{read}");
    let bp = &*back.project;
    let curve_of = |ch_idx: usize, match_fn: fn(&Target, u32) -> bool| -> Vec<(u32, f32)> {
        let id = bp.channels[ch_idx].id;
        bp.automation.iter().find(|a| match_fn(&a.target, id)).map(|a| a.points.iter().map(|pt| (pt.tick, pt.value)).collect()).unwrap_or_default()
    };
    let vol_pts = curve_of(0, |t, id| matches!(t, Target::ChannelVolume { channel } if *channel == id));
    assert_eq!(vol_pts.iter().map(|&(t, _)| t).collect::<Vec<_>>(), [0, 96, 192]);
    assert!((vol_pts[0].1 - 64.0 / 127.0).abs() < 0.01 && (vol_pts[1].1 - 1.0).abs() < 0.01 && (vol_pts[2].1 - 32.0 / 127.0).abs() < 0.01);
    let pan_pts = curve_of(0, |t, id| matches!(t, Target::ChannelPan { channel } if *channel == id));
    assert_eq!(pan_pts.iter().map(|&(t, _)| t).collect::<Vec<_>>(), [0, 192]);
    let mod_pts = curve_of(0, |t, id| matches!(t, Target::ChannelParam { channel, param } if *channel == id && *param == wavetable::LFO_DEPTH));
    assert_eq!(mod_pts.iter().map(|&(t, _)| t).collect::<Vec<_>>(), [0, 144]);
    let bend_pts = bend_of(bp, 0).unwrap();
    assert_eq!(bend_pts.iter().map(|&(t, _)| t).collect::<Vec<_>>(), [0, 192]);
    assert!((bend_pts[0].1 - 12.0).abs() < 0.05 && (bend_pts[1].1 + 6.0).abs() < 0.05, "{bend_pts:?}");

    let st_mod = curve_of(1, |t, id| matches!(t, Target::ChannelParam { channel, param } if *channel == id && *param == strings::VIBRATO));
    assert_eq!(st_mod.iter().map(|&(t, _)| t).collect::<Vec<_>>(), [0, 96]);
    let st_bend = bend_of(bp, 1).unwrap();
    assert_eq!(st_bend.iter().map(|&(t, _)| t).collect::<Vec<_>>(), [0, 96, 240]);
    assert!((st_bend[1].1 - 1.5).abs() < 0.05 && (st_bend[2].1 + 1.0).abs() < 0.05, "{st_bend:?}");
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn controller_export_handles_shapes_lfo_gaps_overlaps_and_muting() {
    let dir = folder("export-controllers-shapes");
    let path = dir.join("song.mid").to_str().unwrap().to_string();
    let mut s = Session::default();
    let ch = run(&mut s, "channel.add", json!({"kind": "wavetable", "name": "Pad"}))["channel"].as_u64().unwrap() as usize;
    run(&mut s, "note.add", json!({"channel": ch, "start": 0, "key": 60, "len": 384}));
    run(&mut s, "playlist.addClip", json!({"start": 0, "len": 384}));

    let p = s.edit();
    let id = p.channels[ch].id;
    p.channels[ch].volume = 0.5;
    // Continuous ramp 0..192 followed by a gap 192..384 that restores stored volume (64).
    let ramp = p.automation.len();
    p.automation.push(AutomationClip {
        name: "Vol ramp".into(),
        target: Target::ChannelVolume { channel: id },
        points: vec![AutoPoint::at(0, 0.0), AutoPoint::at(192, 1.0)],
        ..AutomationClip::default()
    });
    p.clips.push(clip(1, 0, 192, ClipSource::Automation { index: ramp }));

    // Overlapping pan clips: later clip on track 3 overrides track 2; muted clip and muted track are ignored.
    add_hold_curve(p, 2, 0, 384, Target::ChannelPan { channel: id }, &[(0, 0.0), (96, 1.0)]);
    add_hold_curve(p, 3, 96, 96, Target::ChannelPan { channel: id }, &[(0, 0.5)]);
    let muted_auto = add_hold_curve(p, 4, 0, 384, Target::ChannelPan { channel: id }, &[(0, 0.25)]);
    if let Some(last) = p.clips.last_mut() {
        last.muted = true;
    }
    let _ = muted_auto;
    add_hold_curve(p, 5, 0, 384, Target::ChannelPan { channel: id }, &[(0, 0.75)]);
    p.tracks[5].muted = true;

    // Stepped Stairs/Pulse curve on CC 1 keeps its exact steps.
    let mod_idx = p.automation.len();
    p.automation.push(AutomationClip {
        name: "Mod pulse".into(),
        target: Target::ChannelParam { channel: id, param: wavetable::LFO_DEPTH },
        points: vec![AutoPoint { mode: CurveMode::Pulse, steps: 2, ..AutoPoint::at(0, 0.0) }, AutoPoint::at(192, 1.0)],
        ..AutomationClip::default()
    });
    p.clips.push(clip(6, 0, 192, ClipSource::Automation { index: mod_idx }));

    // LFO on a flat base curve emits moving values.
    let lfo_auto = p.automation.len();
    p.automation.push(AutomationClip {
        name: "Pitch LFO".into(),
        target: Target::ChannelPitch { channel: id },
        points: vec![AutoPoint::at(0, 0.5), AutoPoint::at(192, 0.5)],
        lfo: loopcraft_project::Lfo { on: true, beats: 0.5, depth: 0.25, ..Default::default() },
        ..AutomationClip::default()
    });
    p.clips.push(clip(7, 0, 192, ClipSource::Automation { index: lfo_auto }));

    run(&mut s, "file.exportMidi", json!({"path": path, "what": "song"}));
    let smf = midi::read(&std::fs::read(&path).unwrap()).unwrap();
    let track = &smf.tracks[0];

    let vol = track_events(track, What::Control(cc::VOLUME));
    assert!(vol.len() > 10, "continuous ramp should be sampled: {vol:?}");
    assert_eq!(vol.first().copied(), Some((0, 0)));
    assert_eq!(vol.last().copied(), Some((192, 64)), "gap restores stored volume");

    // Pan: 0 at tick 0 (track 2), 64 at tick 96 (track 3 override), 127 at tick 192 (back to track 2).
    assert_eq!(track_events(track, What::Control(cc::PAN)), [(0, 1), (96, 64), (192, 127)]);

    // Pulse of 2 steps over 0..192 transitions at 48, 96, 144, then restores 0 at 192.
    assert_eq!(track_events(track, What::Control(cc::MODULATION)), [(0, 0), (48, 127), (96, 0), (144, 127), (192, 0)]);

    // LFO bends move across the clip, then settle back to 0 at tick 192.
    let bends = track_events(track, What::Bend);
    assert!(bends.len() > 4, "LFO should emit multiple pitch bend events: {bends:?}");
    assert_eq!(bends.last().copied(), Some((192, 0)));

    // Full-song clip emits no spurious trailing restore at tick 384.
    let p2 = s.edit();
    p2.clips.retain(|c| c.track == 0);
    p2.automation.clear();
    add_hold_curve(p2, 1, 0, 384, Target::ChannelVolume { channel: id }, &[(0, 0.25), (192, 0.9)]);
    run(&mut s, "file.exportMidi", json!({"path": path, "what": "song"}));
    let vol2 = track_events(&midi::read(&std::fs::read(&path).unwrap()).unwrap().tracks[0], What::Control(cc::VOLUME));
    assert_eq!(vol2, [(0, 32), (192, 114)]);
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn controller_export_respects_end_marker_static_pitch_single_track_expand_and_pattern_mode() {
    let dir = folder("export-controllers-modes");
    let path = dir.join("song.mid").to_str().unwrap().to_string();
    let mut s = Session::default();
    let ch = run(&mut s, "channel.add", json!({"kind": "wavetable", "name": "Lead"}))["channel"].as_u64().unwrap() as usize;
    run(&mut s, "note.add", json!({"channel": ch, "start": 0, "key": 60, "len": 384}));
    run(&mut s, "playlist.addClip", json!({"start": 0, "len": 384}));

    let p = s.edit();
    let id = p.channels[ch].id;
    p.channels[ch].pitch = 7.0;
    add_hold_curve(p, 1, 0, 768, Target::ChannelVolume { channel: id }, &[(0, 0.8), (192, 0.4), (384, 0.1)]);
    add_hold_curve(p, 2, 0, 768, Target::ChannelParam { channel: id, param: wavetable::LFO_DEPTH }, &[(0, 0.5), (384, 1.0)]);
    p.markers.push(Marker { tick: 288, name: "End".into(), kind: MarkerKind::End, ..Marker::default() });

    // Song mode: end marker stops controller changes before 288; static pitch 7 emits RPN 0 = 7 and Bend at tick 0.
    run(&mut s, "file.exportMidi", json!({"path": path, "what": "song"}));
    let smf = midi::read(&std::fs::read(&path).unwrap()).unwrap();
    let t = &smf.tracks[0];
    assert_eq!(track_events(t, What::Control(cc::VOLUME)), [(0, 102), (192, 51)]);
    assert_eq!(track_events(t, What::Control(cc::MODULATION)), [(0, 64)]);
    assert_eq!(track_events(t, What::Bend), [(0, 8191)]);
    assert_eq!(track_events(t, What::Control(DATA_ENTRY)), [(0, 7)]);

    // split: single (format 0) and expand: true preserve controller and bend curves.
    run(&mut s, "file.exportMidi", json!({"path": path, "what": "song", "split": "single", "expand": true}));
    let single = midi::read(&std::fs::read(&path).unwrap()).unwrap();
    assert_eq!(single.format, 0);
    assert_eq!(track_events(&single.tracks[0], What::Control(cc::VOLUME)), [(0, 102), (192, 51)]);
    assert_eq!(track_events(&single.tracks[0], What::Bend), [(0, 8191)]);

    // Pattern and channel score exports omit playlist controller/bend curves.
    for what in ["pattern", "channel"] {
        run(&mut s, "file.exportMidi", json!({"path": path, "what": what}));
        let pat = midi::read(&std::fs::read(&path).unwrap()).unwrap();
        let pt = &pat.tracks[0];
        assert_eq!(track_events(pt, What::Control(cc::VOLUME)).len(), 1, "{what}");
        assert!(track_events(pt, What::Control(cc::MODULATION)).is_empty(), "{what}");
        assert!(track_events(pt, What::Bend).is_empty(), "{what}");
    }
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn oversized_controller_export_preserves_the_destination() {
    let dir = folder("controller-limit");
    let path = dir.join("existing.mid");
    std::fs::write(&path, b"existing").unwrap();
    let mut s = Session::default();
    let ch = run(&mut s, "channel.add", json!({"kind": "wavetable", "name": "Dense"}))["channel"].as_u64().unwrap() as usize;
    run(&mut s, "note.add", json!({"channel": ch, "start": 0, "key": 60, "len": 96}));
    run(&mut s, "playlist.addClip", json!({"start": 0, "len": 96}));
    let p = s.edit();
    let id = p.channels[ch].id;
    let points: Vec<AutoPoint> = (0..MAX_POINTS).map(|i| AutoPoint { mode: CurveMode::Hold, ..AutoPoint::at(i as u32, (i % 2) as f32) }).collect();
    let index = p.automation.len();
    p.automation.push(AutomationClip { name: "Dense".into(), target: Target::ChannelVolume { channel: id }, points, ..AutomationClip::default() });
    let span = MAX_POINTS as u32;
    let count = (midi::MAX_EVENTS / MAX_POINTS) + 2;
    for i in 0..count {
        p.clips.push(clip(1, i as u32 * span, span, ClipSource::Automation { index }));
    }
    let err = s.execute("file.exportMidi", &json!({"path": path, "what": "song"})).unwrap_err();
    assert!(err.to_string().contains("events"), "{err}");
    assert_eq!(std::fs::read(&path).unwrap(), b"existing");
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn shared_midi_channel_omits_conflicting_automation_and_keeps_agreeing_curves() {
    let dir = folder("shared-channel-automation");
    let path = dir.join("drums.mid").to_str().unwrap().to_string();

    // Case 1: Kick has static +7 pitch and a volume fade; Snare has 0 pitch and no volume curve.
    let mut s = Session::default();
    let kick = run(&mut s, "channel.add", json!({"kind": "drum-synth", "name": "Kick"}))["channel"].as_u64().unwrap() as usize;
    let snare = run(&mut s, "channel.add", json!({"kind": "drum-synth", "name": "Snare"}))["channel"].as_u64().unwrap() as usize;
    run(&mut s, "note.add", json!({"channel": kick, "start": 0, "key": 60, "len": 96}));
    run(&mut s, "note.add", json!({"channel": snare, "start": 96, "key": 60, "len": 96}));
    run(&mut s, "playlist.addClip", json!({"start": 0, "len": 192}));
    let p = s.edit();
    p.channels[kick].pitch = 7.0;
    p.channels[kick].volume = 0.8;
    p.channels[snare].volume = 0.6;
    let kick_id = p.channels[kick].id;
    add_hold_curve(p, 1, 0, 192, Target::ChannelVolume { channel: kick_id }, &[(0, 0.9), (96, 0.3)]);

    let out = run(&mut s, "file.exportMidi", json!({"path": path, "what": "song"}));
    assert_eq!(out["dropped"]["pitch bends on a shared MIDI channel"], json!(1), "{out}");
    assert_eq!(out["dropped"]["controller curves on a shared MIDI channel"], json!(1), "{out}");
    assert!(out["warnings"].as_array().unwrap().iter().any(|w| w.as_str().unwrap().contains("share a MIDI channel")), "{out}");

    let smf = midi::read(&std::fs::read(&path).unwrap()).unwrap();
    assert_eq!(smf.tracks.len(), 2);
    for t in &smf.tracks {
        assert!(track_events(t, What::Bend).is_empty(), "{:?}", t.changes);
        assert!(track_events(t, What::Control(DATA_ENTRY)).is_empty(), "{:?}", t.changes);
        assert_eq!(track_events(t, What::Control(cc::VOLUME)).len(), 1, "{:?}", t.changes);
    }
    assert_eq!(track_events(&smf.tracks[0], What::Control(cc::VOLUME)), [(0, 102)]);
    assert_eq!(track_events(&smf.tracks[1], What::Control(cc::VOLUME)), [(0, 76)]);

    // Re-importing gives no bend on either channel (Snare never inherits Kick's +7 bend).
    let mut back = Session::default();
    run(&mut back, "file.importMidi", json!({"path": path, "mode": "newProject"}));
    for ch in 0..back.project.channels.len() {
        assert!(bend_of(&back.project, ch).is_none(), "channel {ch} inherited a bend");
    }

    // Case 2: Different pitch-bend RPN ranges (±12 vs ±5) on shared channel 10 are both omitted.
    let mut s2 = Session::default();
    let d1 = run(&mut s2, "channel.add", json!({"kind": "drum-synth", "name": "D1"}))["channel"].as_u64().unwrap() as usize;
    let d2 = run(&mut s2, "channel.add", json!({"kind": "drum-synth", "name": "D2"}))["channel"].as_u64().unwrap() as usize;
    run(&mut s2, "note.add", json!({"channel": d1, "start": 0, "key": 60, "len": 96}));
    run(&mut s2, "note.add", json!({"channel": d2, "start": 96, "key": 60, "len": 96}));
    run(&mut s2, "playlist.addClip", json!({"start": 0, "len": 192}));
    let p2 = s2.edit();
    let (d1_id, d2_id) = (p2.channels[d1].id, p2.channels[d2].id);
    let pitch_level = |semi: f32| Scale::linear(-PITCH_RANGE, PITCH_RANGE).level(semi);
    add_hold_curve(p2, 1, 0, 192, Target::ChannelPitch { channel: d1_id }, &[(0, pitch_level(0.0)), (96, pitch_level(12.0))]);
    add_hold_curve(p2, 2, 0, 192, Target::ChannelPitch { channel: d2_id }, &[(0, pitch_level(0.0)), (96, pitch_level(5.0))]);
    let out2 = run(&mut s2, "file.exportMidi", json!({"path": path, "what": "song"}));
    assert_eq!(out2["dropped"]["pitch bends on a shared MIDI channel"], json!(2), "{out2}");
    let smf2 = midi::read(&std::fs::read(&path).unwrap()).unwrap();
    for t in &smf2.tracks {
        assert!(track_events(t, What::Bend).is_empty());
        assert!(track_events(t, What::Control(DATA_ENTRY)).is_empty());
    }

    // Case 3: Identical pitch-bend curves (±12 at tick 96) emit RPN 0 and Bend once on the first track only.
    let mut s3 = Session::default();
    let a = run(&mut s3, "channel.add", json!({"kind": "drum-synth", "name": "A"}))["channel"].as_u64().unwrap() as usize;
    let b = run(&mut s3, "channel.add", json!({"kind": "drum-synth", "name": "B"}))["channel"].as_u64().unwrap() as usize;
    run(&mut s3, "note.add", json!({"channel": a, "start": 0, "key": 60, "len": 96}));
    run(&mut s3, "note.add", json!({"channel": b, "start": 96, "key": 60, "len": 96}));
    run(&mut s3, "playlist.addClip", json!({"start": 0, "len": 192}));
    let p3 = s3.edit();
    let (a_id, b_id) = (p3.channels[a].id, p3.channels[b].id);
    add_hold_curve(p3, 1, 0, 192, Target::ChannelPitch { channel: a_id }, &[(0, pitch_level(0.0)), (96, pitch_level(12.0))]);
    add_hold_curve(p3, 2, 0, 192, Target::ChannelPitch { channel: b_id }, &[(0, pitch_level(0.0)), (96, pitch_level(12.0))]);
    let out3 = run(&mut s3, "file.exportMidi", json!({"path": path, "what": "song"}));
    assert_eq!(out3["dropped"], json!({}), "{out3}");
    let smf3 = midi::read(&std::fs::read(&path).unwrap()).unwrap();
    assert_eq!(track_events(&smf3.tracks[0], What::Control(DATA_ENTRY)), [(0, 12)]);
    assert_eq!(track_events(&smf3.tracks[0], What::Bend), [(96, 8191)]);
    assert!(track_events(&smf3.tracks[1], What::Control(DATA_ENTRY)).is_empty());
    assert!(track_events(&smf3.tracks[1], What::Bend).is_empty());

    // Case 4: Agreeing volume/pan curves that change before the first note preserve the tick-48
    // setup value on every track, so both drum channels re-import at the tick-48 settings.
    let mut s4 = Session::default();
    let k4 = run(&mut s4, "channel.add", json!({"kind": "drum-synth", "name": "K4"}))["channel"].as_u64().unwrap() as usize;
    let sn4 = run(&mut s4, "channel.add", json!({"kind": "drum-synth", "name": "SN4"}))["channel"].as_u64().unwrap() as usize;
    run(&mut s4, "note.add", json!({"channel": k4, "start": 96, "key": 60, "len": 96}));
    run(&mut s4, "note.add", json!({"channel": sn4, "start": 96, "key": 60, "len": 96}));
    run(&mut s4, "playlist.addClip", json!({"start": 0, "len": 192}));
    let p4 = s4.edit();
    let (k4_id, sn4_id) = (p4.channels[k4].id, p4.channels[sn4].id);
    for (track_base, id) in [(1, k4_id), (3, sn4_id)] {
        add_hold_curve(p4, track_base, 0, 192, Target::ChannelVolume { channel: id }, &[(0, 0.8), (48, 0.4), (144, 0.9)]);
        add_hold_curve(p4, track_base + 1, 0, 192, Target::ChannelPan { channel: id }, &[(0, 0.25), (48, 0.75), (144, 0.5)]);
    }
    let out4 = run(&mut s4, "file.exportMidi", json!({"path": path, "what": "song"}));
    assert_eq!(out4["dropped"], json!({}), "{out4}");
    let smf4 = midi::read(&std::fs::read(&path).unwrap()).unwrap();
    assert_eq!(track_events(&smf4.tracks[0], What::Control(cc::VOLUME)), [(0, 102), (48, 51), (144, 114)]);
    assert_eq!(track_events(&smf4.tracks[1], What::Control(cc::VOLUME)), [(48, 51)]);
    assert_eq!(track_events(&smf4.tracks[0], What::Control(cc::PAN)), [(0, 33), (48, 96), (144, 64)]);
    assert_eq!(track_events(&smf4.tracks[1], What::Control(cc::PAN)), [(48, 96)]);
    let mut back4 = Session::default();
    let read4 = run(&mut back4, "file.importMidi", json!({"path": path, "mode": "newProject"}));
    assert_eq!(read4["dropped"], json!({}), "{read4}");
    for ch in 0..2 {
        assert!((back4.project.channels[ch].volume - 51.0 / 127.0).abs() < 0.01, "ch {ch} vol={}", back4.project.channels[ch].volume);
        assert!((back4.project.channels[ch].pan - (96.0 - 64.0) / 63.0).abs() < 0.02, "ch {ch} pan={}", back4.project.channels[ch].pan);
    }
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn controller_restores_stored_value_in_gap_before_later_automation_or_end_marker() {
    let dir = folder("gap-restore-horizon");
    let path = dir.join("song.mid").to_str().unwrap().to_string();
    for with_end_marker in [false, true] {
        let mut s = Session::default();
        let ch = run(&mut s, "channel.add", json!({"kind": "wavetable", "name": "Lead"}))["channel"].as_u64().unwrap() as usize;
        // Note ends at tick 96; volume clip ends at tick 192; pan changes at tick 240 inside 0..384.
        run(&mut s, "note.add", json!({"channel": ch, "start": 0, "key": 60, "len": 96}));
        run(&mut s, "playlist.addClip", json!({"start": 0, "len": 96}));
        let p = s.edit();
        let id = p.channels[ch].id;
        p.channels[ch].volume = 0.8;
        add_hold_curve(p, 1, 0, 192, Target::ChannelVolume { channel: id }, &[(0, 0.25)]);
        add_hold_curve(p, 2, 0, 384, Target::ChannelPan { channel: id }, &[(0, 0.5), (240, 1.0)]);
        if with_end_marker {
            p.markers.push(Marker { tick: 384, name: "End".into(), kind: MarkerKind::End, ..Marker::default() });
        }
        run(&mut s, "file.exportMidi", json!({"path": path, "what": "song"}));
        let smf = midi::read(&std::fs::read(&path).unwrap()).unwrap();
        let vol = track_events(&smf.tracks[0], What::Control(cc::VOLUME));
        assert_eq!(vol, [(0, 32), (192, 102)], "with_end_marker={with_end_marker}: {vol:?}");
        let pan = track_events(&smf.tracks[0], What::Control(cc::PAN));
        assert_eq!(pan, [(0, 64), (240, 127)], "with_end_marker={with_end_marker}: {pan:?}");
    }

    // Later time-signature change alone (no later automation, no end marker) also extends the horizon.
    let mut s = Session::default();
    let ch = run(&mut s, "channel.add", json!({"kind": "wavetable", "name": "Lead"}))["channel"].as_u64().unwrap() as usize;
    run(&mut s, "note.add", json!({"channel": ch, "start": 0, "key": 60, "len": 96}));
    run(&mut s, "playlist.addClip", json!({"start": 0, "len": 96}));
    run(&mut s, "marker.signature", json!({"bar": 2, "name": "3/4"}));
    let p = s.edit();
    let id = p.channels[ch].id;
    p.channels[ch].volume = 0.8;
    add_hold_curve(p, 1, 0, 192, Target::ChannelVolume { channel: id }, &[(0, 0.25)]);
    run(&mut s, "file.exportMidi", json!({"path": path, "what": "song"}));
    let smf = midi::read(&std::fs::read(&path).unwrap()).unwrap();
    assert_eq!(track_events(&smf.tracks[0], What::Control(cc::VOLUME)), [(0, 32), (192, 102)]);
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn oversized_pitch_export_preserves_the_destination() {
    let dir = folder("pitch-limit");
    let path = dir.join("existing.mid");
    std::fs::write(&path, b"existing").unwrap();
    let mut s = Session::default();
    let ch = run(&mut s, "channel.add", json!({"kind": "wavetable", "name": "Bendy"}))["channel"].as_u64().unwrap() as usize;
    run(&mut s, "note.add", json!({"channel": ch, "start": 0, "key": 60, "len": 96}));
    run(&mut s, "playlist.addClip", json!({"start": 0, "len": 96}));
    let p = s.edit();
    let id = p.channels[ch].id;
    let index = p.automation.len();
    // Each clip has 64 Pulse steps = 128 transitions between -2 and +2 semitones.
    p.automation.push(AutomationClip {
        name: "Dense pitch".into(),
        target: Target::ChannelPitch { channel: id },
        points: vec![AutoPoint { mode: CurveMode::Pulse, steps: 64, ..AutoPoint::at(0, 0.0) }, AutoPoint::at(128, 1.0)],
        ..AutomationClip::default()
    });
    let count = (midi::MAX_EVENTS / 128) + 2;
    for i in 0..count {
        p.clips.push(clip(1, i as u32 * 128, 128, ClipSource::Automation { index }));
    }
    let err = s.execute("file.exportMidi", &json!({"path": path, "what": "song"})).unwrap_err();
    assert!(err.to_string().contains("events"), "{err}");
    assert_eq!(std::fs::read(&path).unwrap(), b"existing");
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn sub_wheel_pitch_pulse_does_not_fail_event_limit() {
    let dir = folder("sub-wheel-pitch");
    let path = dir.join("song.mid").to_str().unwrap().to_string();
    let mut s = Session::default();
    let ch = run(&mut s, "channel.add", json!({"kind": "wavetable", "name": "Flat"}))["channel"].as_u64().unwrap() as usize;
    run(&mut s, "note.add", json!({"channel": ch, "start": 0, "key": 60, "len": 96}));
    run(&mut s, "playlist.addClip", json!({"start": 0, "len": 96}));
    let p = s.edit();
    let id = p.channels[ch].id;
    let index = p.automation.len();
    // Alternates between 0.5 and 0.500001 (both quantize to wheel 0 at range 2) more times than MAX_EVENTS.
    p.automation.push(AutomationClip {
        name: "Tiny pitch".into(),
        target: Target::ChannelPitch { channel: id },
        points: vec![AutoPoint { mode: CurveMode::Pulse, steps: 64, ..AutoPoint::at(0, 0.5) }, AutoPoint::at(128, 0.500001)],
        ..AutomationClip::default()
    });
    let count = (midi::MAX_EVENTS / 128) + 2;
    for i in 0..count {
        p.clips.push(clip(1, i as u32 * 128, 128, ClipSource::Automation { index }));
    }
    run(&mut s, "file.exportMidi", json!({"path": path, "what": "song"}));
    let smf = midi::read(&std::fs::read(&path).unwrap()).unwrap();
    assert!(track_events(&smf.tracks[0], What::Bend).is_empty());
    assert!(track_events(&smf.tracks[0], What::Control(DATA_ENTRY)).is_empty());
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn multi_track_controller_export_enforces_combined_event_budget() {
    let dir = folder("combined-budget");
    let path = dir.join("existing.mid");
    std::fs::write(&path, b"existing").unwrap();
    let mut s = Session::default();
    let c1 = run(&mut s, "channel.add", json!({"kind": "wavetable", "name": "C1"}))["channel"].as_u64().unwrap() as usize;
    let c2 = run(&mut s, "channel.add", json!({"kind": "wavetable", "name": "C2"}))["channel"].as_u64().unwrap() as usize;
    run(&mut s, "note.add", json!({"channel": c1, "start": 0, "key": 60, "len": 96}));
    run(&mut s, "note.add", json!({"channel": c2, "start": 0, "key": 64, "len": 96}));
    run(&mut s, "playlist.addClip", json!({"start": 0, "len": 96}));
    let p = s.edit();
    let span = MAX_POINTS as u32;
    // Each channel emits ~1.06M events (fits alone under MAX_EVENTS = 2.097M); together they exceed it.
    let clips_per_channel = (midi::MAX_EVENTS / 2 / MAX_POINTS) + 2;
    for (track, ch) in [(1, c1), (2, c2)] {
        let id = p.channels[ch].id;
        let points: Vec<AutoPoint> = (0..MAX_POINTS).map(|i| AutoPoint { mode: CurveMode::Hold, ..AutoPoint::at(i as u32, (i % 2) as f32) }).collect();
        let index = p.automation.len();
        p.automation.push(AutomationClip { name: "Dense".into(), target: Target::ChannelVolume { channel: id }, points, ..AutomationClip::default() });
        for i in 0..clips_per_channel {
            p.clips.push(clip(track, i as u32 * span, span, ClipSource::Automation { index }));
        }
    }
    let err = s.execute("file.exportMidi", &json!({"path": path, "what": "song"})).unwrap_err();
    assert!(err.to_string().contains("events"), "{err}");
    assert_eq!(std::fs::read(&path).unwrap(), b"existing");
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn conflicting_oversized_shared_channel_curves_are_omitted_and_export_succeeds() {
    let dir = folder("shared-oversized-conflict");
    let path = dir.join("song.mid").to_str().unwrap().to_string();
    let span = MAX_POINTS as u32;
    let dense_clips = (midi::MAX_EVENTS / 2 / MAX_POINTS) + 2;

    // Volume case: test both (dense, short) and (short, dense) drum ordering.
    for dense_first in [true, false] {
        let mut s = Session::default();
        let lead = run(&mut s, "channel.add", json!({"kind": "wavetable", "name": "Lead"}))["channel"].as_u64().unwrap() as usize;
        let d1 = run(&mut s, "channel.add", json!({"kind": "drum-synth", "name": "D1"}))["channel"].as_u64().unwrap() as usize;
        let d2 = run(&mut s, "channel.add", json!({"kind": "drum-synth", "name": "D2"}))["channel"].as_u64().unwrap() as usize;
        run(&mut s, "note.add", json!({"channel": lead, "start": 0, "key": 60, "len": 96}));
        run(&mut s, "note.add", json!({"channel": d1, "start": 0, "key": 60, "len": 96}));
        run(&mut s, "note.add", json!({"channel": d2, "start": 96, "key": 60, "len": 96}));
        run(&mut s, "playlist.addClip", json!({"start": 0, "len": 192}));

        let p = s.edit();
        let (lead_id, dense_id, short_id) =
            if dense_first { (p.channels[lead].id, p.channels[d1].id, p.channels[d2].id) } else { (p.channels[lead].id, p.channels[d2].id, p.channels[d1].id) };
        let points: Vec<AutoPoint> = (0..MAX_POINTS).map(|i| AutoPoint { mode: CurveMode::Hold, ..AutoPoint::at(i as u32, (i % 2) as f32) }).collect();
        for (track, id) in [(1, lead_id), (2, dense_id)] {
            let index = p.automation.len();
            p.automation.push(AutomationClip {
                name: "Dense".into(),
                target: Target::ChannelVolume { channel: id },
                points: points.clone(),
                ..AutomationClip::default()
            });
            for i in 0..dense_clips {
                p.clips.push(clip(track, i as u32 * span, span, ClipSource::Automation { index }));
            }
        }
        add_hold_curve(p, 3, 0, 192, Target::ChannelVolume { channel: short_id }, &[(0, 0.25)]);

        let out = run(&mut s, "file.exportMidi", json!({"path": path, "what": "song"}));
        assert_eq!(out["dropped"]["controller curves on a shared MIDI channel"], json!(2), "dense_first={dense_first}: {out}");
        assert!(out["warnings"].as_array().unwrap().iter().any(|w| w.as_str().unwrap().contains("share a MIDI channel")), "{out}");
        let smf = midi::read(&std::fs::read(&path).unwrap()).unwrap();
        assert!(track_events(&smf.tracks[0], What::Control(cc::VOLUME)).len() > dense_clips * MAX_POINTS / 2);
        assert_eq!(track_events(&smf.tracks[1], What::Control(cc::VOLUME)).len(), 1);
        assert_eq!(track_events(&smf.tracks[2], What::Control(cc::VOLUME)).len(), 1);
    }

    // Pitch case: same bend range (±48), first has dense Pulse exceeding MAX_EVENTS, second conflicts.
    let mut s = Session::default();
    let d1 = run(&mut s, "channel.add", json!({"kind": "drum-synth", "name": "D1"}))["channel"].as_u64().unwrap() as usize;
    let d2 = run(&mut s, "channel.add", json!({"kind": "drum-synth", "name": "D2"}))["channel"].as_u64().unwrap() as usize;
    run(&mut s, "note.add", json!({"channel": d1, "start": 0, "key": 60, "len": 96}));
    run(&mut s, "note.add", json!({"channel": d2, "start": 96, "key": 60, "len": 96}));
    run(&mut s, "playlist.addClip", json!({"start": 0, "len": 192}));
    let p = s.edit();
    let (d1_id, d2_id) = (p.channels[d1].id, p.channels[d2].id);
    let dense_idx = p.automation.len();
    p.automation.push(AutomationClip {
        name: "Dense pitch".into(),
        target: Target::ChannelPitch { channel: d1_id },
        points: vec![AutoPoint { mode: CurveMode::Pulse, steps: 64, ..AutoPoint::at(0, 0.0) }, AutoPoint::at(128, 1.0)],
        ..AutomationClip::default()
    });
    let count = (midi::MAX_EVENTS / 128) + 2;
    for i in 0..count {
        p.clips.push(clip(1, i as u32 * 128, 128, ClipSource::Automation { index: dense_idx }));
    }
    add_hold_curve(p, 2, 0, 192, Target::ChannelPitch { channel: d2_id }, &[(0, 1.0)]);

    let out = run(&mut s, "file.exportMidi", json!({"path": path, "what": "song"}));
    assert_eq!(out["dropped"]["pitch bends on a shared MIDI channel"], json!(2), "{out}");
    let smf = midi::read(&std::fs::read(&path).unwrap()).unwrap();
    for t in &smf.tracks {
        assert!(track_events(t, What::Bend).is_empty());
        assert!(track_events(t, What::Control(DATA_ENTRY)).is_empty());
    }
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn agreeing_oversized_shared_channel_curves_still_fail_event_limit() {
    let dir = folder("shared-oversized-agree");
    let path = dir.join("existing.mid");
    std::fs::write(&path, b"existing").unwrap();
    let mut s = Session::default();
    let d1 = run(&mut s, "channel.add", json!({"kind": "drum-synth", "name": "D1"}))["channel"].as_u64().unwrap() as usize;
    let d2 = run(&mut s, "channel.add", json!({"kind": "drum-synth", "name": "D2"}))["channel"].as_u64().unwrap() as usize;
    run(&mut s, "note.add", json!({"channel": d1, "start": 0, "key": 60, "len": 96}));
    run(&mut s, "note.add", json!({"channel": d2, "start": 96, "key": 60, "len": 96}));
    run(&mut s, "playlist.addClip", json!({"start": 0, "len": 192}));
    let p = s.edit();
    let (d1_id, d2_id) = (p.channels[d1].id, p.channels[d2].id);
    let points: Vec<AutoPoint> = (0..MAX_POINTS).map(|i| AutoPoint { mode: CurveMode::Hold, ..AutoPoint::at(i as u32, (i % 2) as f32) }).collect();
    let span = MAX_POINTS as u32;
    let count = (midi::MAX_EVENTS / MAX_POINTS) + 2;
    for (track, id) in [(1, d1_id), (2, d2_id)] {
        let index = p.automation.len();
        p.automation.push(AutomationClip {
            name: "Dense".into(),
            target: Target::ChannelVolume { channel: id },
            points: points.clone(),
            ..AutomationClip::default()
        });
        for i in 0..count {
            p.clips.push(clip(track, i as u32 * span, span, ClipSource::Automation { index }));
        }
    }
    let err = s.execute("file.exportMidi", &json!({"path": path, "what": "song"})).unwrap_err();
    assert!(err.to_string().contains("events"), "{err}");
    assert_eq!(std::fs::read(&path).unwrap(), b"existing");
    std::fs::remove_dir_all(&dir).unwrap();
}
