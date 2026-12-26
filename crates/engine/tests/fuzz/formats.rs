//! Hostile files: every format the engine reads, damaged at random (bytes cut, flipped, repeated,
//! sizes overwritten; JSON values swapped for other types and absurd numbers) and written by hand
//! to be wrong in the ways files are. A file either loads, into a session that is sound, or is
//! an error: never a panic, never a hang, never memory by the gigabyte.

use loopcraft_engine::prefs::Prefs;

use super::*;

/// How many damaged files of each kind a test tries: `FUZZ_FILES` for a long run.
fn files() -> usize {
    env("FUZZ_FILES", 40)
}

/// `bytes` with a few wounds, as a bad disk, a cut-off download or a hex editor leaves them. Half
/// of them land in the first bytes, where formats keep their sizes and counts.
pub fn damaged(rng: &mut Rng, bytes: &[u8]) -> Vec<u8> {
    let mut out = bytes.to_vec();
    for _ in 0..1 + rng.below(3) {
        let at = if rng.chance(50) { rng.below(out.len().min(128)) } else { rng.below(out.len()) };
        let end = (at + rng.below(64)).min(out.len());
        match rng.below(7) {
            0 => out.truncate(at),
            1 => {
                for _ in 0..1 + rng.below(8) {
                    let (i, bit) = (rng.below(out.len()), rng.below(8));
                    out.get_mut(i).into_iter().for_each(|byte| *byte ^= 1 << bit);
                }
            }
            // A size or a count that is all ones, nothing, or its sign bit, in either byte order.
            2 => {
                let field = *rng.pick(&[[0xff; 4], [0; 4], [0, 0, 0, 0x80], [0x80, 0, 0, 0], [0xff, 0xff, 0xff, 0x7f], [0x7f, 0xff, 0xff, 0xff]]);
                out.iter_mut().skip(at).zip(field).for_each(|(byte, value)| *byte = value);
            }
            3 => drop(out.drain(at..end)),
            4 => drop(out.splice(at..at, bytes.get(at..end).unwrap_or_default().to_vec())),
            5 => drop(out.splice(at..at, (0..end - at).map(|_| rng.next() as u8).collect::<Vec<_>>())),
            _ => out.get_mut(at).into_iter().for_each(|byte| *byte = rng.next() as u8),
        }
    }
    out
}

fn count(value: &Value) -> usize {
    1 + match value {
        Value::Array(items) => items.iter().map(count).sum(),
        Value::Object(fields) => fields.values().map(count).sum(),
        _ => 0,
    }
}

/// The `n`th value inside `value`, counted depth first.
fn nth<'a>(value: &'a mut Value, n: &mut usize) -> Option<&'a mut Value> {
    if *n == 0 {
        return Some(value);
    }
    *n -= 1;
    match value {
        Value::Array(items) => items.iter_mut().find_map(|item| nth(item, n)),
        Value::Object(fields) => fields.values_mut().find_map(|field| nth(field, n)),
        _ => None,
    }
}

/// `value` with a few of the values inside it swapped for what a wrong or hostile writer puts
/// there: numbers no field can hold, other types, values from elsewhere in the document.
pub fn twisted(rng: &mut Rng, value: &Value) -> Value {
    let mut out = value.clone();
    for _ in 0..1 + rng.below(4) {
        let total = count(&out);
        let elsewhere = nth(&mut out, &mut rng.below(total)).cloned().unwrap_or_default();
        let Some(node) = nth(&mut out, &mut rng.below(total)) else { continue };
        // Mostly a value of the kind that was there, so that the file still loads and the wrong
        // value gets in; now and then another kind altogether.
        *node = match (&*node, rng.below(10)) {
            (Value::Number(number), 0..=3) => {
                json!(*rng.pick(&[0u64, 1, 2, 7, 255, 256, 65_535, 1 << 31, u32::MAX as u64, number.as_u64().unwrap_or(1).saturating_mul(1000)]))
            }
            // (Past what a 32-bit float holds, a number loads as infinity.)
            (Value::Number(number), 4..=7) => {
                let number = number.as_f64().unwrap_or(0.0);
                json!(*rng.pick(&[1e39, -1e39, 3.5e38, 1e30, -1e30, 1e-30, number * 1e6, -number, number + 0.5]))
            }
            (Value::String(_), 0..=7) => json!(*rng.pick(STRINGS)),
            (Value::Bool(on), 0..=7) => json!(!on),
            (Value::Array(items), 0..=7) => match rng.below(3) {
                0 => json!([]),
                1 => Value::Array(items.iter().chain(items).cloned().collect()),
                _ => Value::Array(items.iter().take(rng.below(items.len())).cloned().collect()),
            },
            (Value::Object(fields), 0..=7) => {
                let gone = rng.below(fields.len());
                Value::Object(fields.iter().enumerate().filter(|(i, _)| *i != gone).map(|(_, (key, field))| (key.clone(), field.clone())).collect())
            }
            (_, 8) => elsewhere,
            _ => match rng.below(8) {
                0 => json!(*rng.pick(HUGE)),
                1 => json!(-1),
                2 => Value::Null,
                3 => json!(*rng.pick(STRINGS)),
                4 => json!([]),
                5 => json!({}),
                6 => json!(rng.chance(50)),
                _ => json!(vec![0; 50_000]),
            },
        };
    }
    out
}

/// A session on the large project, the project as JSON, and where the test may write its files.
fn bench(name: &str, seed: u64) -> (Session, Rng, Value, PathBuf) {
    root();
    let mut rng = Rng(seed);
    let s = start(Start::Large, &mut rng);
    let project = serde_json::to_value(&*s.project).unwrap();
    (s, rng, project, root().join("out").join(name))
}

/// Runs `id` on `path` holding `bytes`: it may fail, and must not panic or take long; a session it
/// leaves is sound.
fn opened(s: &mut Session, id: &str, path: &Path, bytes: &[u8]) -> Result<bool, String> {
    std::fs::write(path, bytes).map_err(|e| e.to_string())?;
    let began = Instant::now();
    let outcome = caught(|| s.execute(id, &json!({"path": path.to_string_lossy()}))).map_err(|panic| format!("{id} panicked: {panic}"))?;
    if began.elapsed() > Duration::from_secs(20) {
        return Err(format!("{id} took {:?}", began.elapsed()));
    }
    sound(s).map(|()| outcome.is_ok())
}

#[test]
fn damaged_projects_load_sound_or_not_at_all() {
    let (mut s, mut rng, project, path) = bench("damaged.loopproj", 1);
    let (bank, bytes) = (s.bank(), serde_json::to_vec(&project).unwrap());
    let (mut found, mut loaded) = (Vec::new(), 0);
    for n in 0..files() {
        let (twist, hostile) = if rng.chance(70) {
            let twist = twisted(&mut rng, &project);
            let hostile = serde_json::to_vec(&twist).unwrap();
            (Some(twist), hostile)
        } else {
            (None, damaged(&mut rng, &bytes))
        };
        let mut verdict = opened(&mut s, "file.open", &path, &hostile).and_then(|ok| {
            loaded += usize::from(ok);
            sound_render(&s, &mut rng)
        });
        // The renderer on its own takes the file as it is, unrepaired, and must not mind.
        if let Some(raw) = twist.and_then(|twist| serde_json::from_value::<Project>(twist).ok()) {
            verdict = verdict.and(rendered(&Arc::new(raw), &bank, &mut rng).map_err(|what| format!("unrepaired: {what}")));
        }
        if let Err(what) = verdict {
            let kept = path.with_file_name(format!("finding-{n}.loopproj"));
            std::fs::write(&kept, &hostile).unwrap();
            found.push(format!("file {n} (kept as {}): {what}", kept.display()));
        }
    }
    assert!(loaded > files() / 10, "only {loaded} of {} damaged projects loaded: the damage is too crude to test what loads", files());
    report(found);
}

#[test]
fn damaged_packages_and_mixer_states_load_sound_or_not_at_all() {
    let (mut s, mut rng, _, path) = bench("damaged.bin", 2);
    let seeds = seeds();
    let seed = |name: &str| seeds.iter().find(|(n, _)| *n == name).unwrap().1.clone();
    let (zip, state) = (seed("pack.zip"), seed("track.loopmix"));
    let state_json: Value = serde_json::from_slice(&state).unwrap();
    let mut found = Vec::new();
    for n in 0..files() {
        let (id, hostile) = match rng.below(3) {
            0 => ("file.openZip", damaged(&mut rng, &zip)),
            1 => ("mixer.loadState", damaged(&mut rng, &state)),
            _ => ("mixer.loadState", serde_json::to_vec(&twisted(&mut rng, &state_json)).unwrap()),
        };
        if let Err(what) = opened(&mut s, id, &path, &hostile).and_then(|_| sound_render(&s, &mut rng)) {
            found.push(format!("{id} of file {n}: {what}\n    {}", String::from_utf8_lossy(&hostile).chars().take(400).collect::<String>()));
        }
    }
    report(found);
}

#[test]
fn damaged_audio_and_midi_files_decode_or_fail() {
    let (mut s, mut rng, _, path) = bench("damaged-audio", 3);
    let mut found = Vec::new();
    for (name, bytes) in seeds().into_iter().filter(|(name, _)| [".wav", ".flac", ".mp3", ".mid", "tiny.sf2"].iter().any(|ext| name.ends_with(ext))) {
        let ext = name.rsplit('.').next().unwrap();
        for n in 0..files() {
            let hostile = damaged(&mut rng, &bytes);
            let began = Instant::now();
            let decoded = caught(|| match ext {
                "mid" => loopcraft_midi::read(&hostile).map_err(|e| e.to_string()).and_then(|mut smf| {
                    // A few hundred bytes hold a few hundred events at most, whatever their sizes claim;
                    // what was read can be counted in other ticks, written, and read again.
                    let events: usize = smf.tracks.iter().map(|t| t.notes.len() + t.changes.len()).sum();
                    smf.rescale(*rng.pick(&[1, 96, 480, 32767]));
                    let again = loopcraft_midi::read(&loopcraft_midi::write(&smf)).map_err(|e| format!("PANIC: what was read does not read back: {e}"))?;
                    let sane =
                        events <= hostile.len() && smf.warnings.len() <= 64 && smf.tracks.iter().flat_map(|t| &t.notes).all(|n| n.len >= 1 && n.vel >= 1);
                    if sane && again.tracks.len() <= smf.tracks.len() {
                        Ok(events)
                    } else {
                        Err(format!("PANIC: {events} events out of {} bytes", hostile.len()))
                    }
                }),
                "sf2" => loopcraft_audiofile::parse_sf2(&hostile).map_err(|e| e.to_string()).and_then(|font| {
                    let sane = font.pool.frames() < 1_000_000 && font.presets.iter().map(|preset| preset.regions.len()).sum::<usize>() < 100_000;
                    if sane {
                        Ok(font.presets.len())
                    } else {
                        Err(format!("PANIC: a font of {} frames and {} presets out of {} bytes", font.pool.frames(), font.presets.len(), hostile.len()))
                    }
                }),
                _ => loopcraft_audiofile::decode(hostile.clone(), Some(ext)).map_err(|e| e.to_string()).and_then(|audio| {
                    // A few hundred bytes of file do not hold minutes of sound.
                    let sane = audio.frames() < 10_000_000 && audio.sample_rate > 0 && audio.channels.iter().flatten().all(|x| x.is_finite());
                    if sane {
                        Ok(audio.frames())
                    } else {
                        Err(format!("PANIC: {} frames at {} Hz, or a sample that is no number", audio.frames(), audio.sample_rate))
                    }
                }),
            });
            let mut verdict = match decoded {
                Err(panic) => Err(format!("the decoder panicked: {panic}")),
                Ok(Err(what)) if what.starts_with("PANIC") => Err(what),
                Ok(_) if began.elapsed() > Duration::from_secs(10) => Err(format!("decoding took {:?}", began.elapsed())),
                Ok(_) => Ok(()),
            };
            // Now and then through the commands that load such files, into the session.
            if verdict.is_ok() && n % 8 == 0 {
                let id = if ext == "mid" { "file.importMidi" } else { "file.importSample" };
                verdict = opened(&mut s, id, &path.with_extension(ext), &hostile).and_then(|_| sound_render(&s, &mut rng));
                // A MIDI file also under every way of importing it, into a session of its own, and out again.
                if ext == "mid" && verdict.is_ok() {
                    let (file, mut fresh) = (path.with_extension(ext), Session::default());
                    let options = json!({
                        "path": file.to_string_lossy(),
                        "mode": *rng.pick(&["appendChannels", "newProject", "intoPattern"]),
                        "split": *rng.pick(&[None, Some("byTrack"), Some("byChannel"), Some("single")]),
                        "patterns": *rng.pick(&["one", "perBars(1)", "perBars(64)", "byMarkers"]),
                        "tempo": rng.chance(50),
                        "quantize": *rng.pick(&[0u32, 1, 24, 5000]),
                        "tick": *rng.pick(&[0u32, 96, u32::MAX]),
                    });
                    let back = json!({"path": file.with_extension("out.mid").to_string_lossy(), "expand": rng.chance(50), "split": *rng.pick(&["byChannel", "single"])});
                    verdict =
                        caught(|| (fresh.execute("file.importMidi", &options).is_ok(), fresh.execute("file.exportMidi", &back).map_err(|e| e.to_string())))
                            .map_err(|panic| format!("importing with {options} panicked: {panic}"))
                            .and_then(|(_, written)| written.map(drop).map_err(|e| format!("after {options} the export failed: {e}")))
                            .and_then(|()| sound(&fresh).and_then(|()| sound_render(&fresh, &mut rng)).map_err(|e| format!("after {options}: {e}")));
                }
                // A SoundFont is loaded by the channel that plays it, and played.
                if ext == "sf2" && verdict.is_ok() {
                    let add = json!({"kind": PluginKind::SoundFont.id(), "sample": path.with_extension(ext).to_string_lossy()});
                    verdict = caught(|| s.execute("channel.add", &add)).map_err(|panic| format!("loading the font panicked: {panic}")).and_then(|added| {
                        let channel = added.ok().map(|added| added["channel"].clone());
                        s.execute("note.add", &json!({"channel": channel, "start": 0, "key": 40 + n % 60, "len": 96})).map_err(|e| e.to_string())?;
                        sound(&s).and_then(|()| rendered(&s.project, &s.bank(), &mut Rng(0)))
                    });
                }
            }
            if let Err(what) = verdict {
                let kept = path.with_file_name(format!("finding-{n}-{name}"));
                std::fs::write(&kept, &hostile).unwrap();
                found.push(format!("{name}, file {n} (kept as {}): {what}", kept.display()));
            }
        }
    }
    report(found);
}

#[test]
fn damaged_preferences_load_clamped() {
    let (mut s, mut rng, _, _) = bench("unused", 4);
    let defaults = serde_json::to_value(Prefs::default()).unwrap();
    let mut found = Vec::new();
    for _ in 0..files() {
        let hostile = twisted(&mut rng, &defaults);
        let Ok(prefs) = serde_json::from_value::<Prefs>(hostile.clone()) else { continue };
        let verdict = caught(|| {
            let prefs = prefs.clamped();
            s.apply_prefs(&prefs);
            // What is kept saves and loads as itself: no number in it is NaN or infinite.
            let saved = serde_json::to_string(&prefs).unwrap();
            serde_json::from_str::<Prefs>(&saved).map_err(|e| format!("the preferences do not load back: {e}"))
        });
        match verdict {
            Err(panic) => found.push(format!("preferences {hostile}\n    panicked: {panic}")),
            Ok(Err(what)) => found.push(format!("preferences {hostile}\n    {what}")),
            Ok(Ok(_)) => found.extend(sound(&s).err().map(|what| format!("preferences {hostile}\n    {what}"))),
        }
    }
    // The run leaves the process with the defaults again.
    s.apply_prefs(&Prefs::default());
    report(found);
}

/// Project files written by hand to be wrong: what each must come to, and for the ones that load,
/// words the warnings must hold.
const HOSTILE: &[(&str, &str, Result<&[&str], ()>)] = &[
    ("cut off", r#"{"tempo": 120, "channels": [{"id": 1, "name": "Ki"#, Err(())),
    ("empty", "", Err(())),
    ("not an object", "[1, 2, 3]", Err(())),
    ("wrong types", r#"{"tempo": "fast", "channels": {"0": true}}"#, Err(())),
    ("a number no float holds", r#"{"tempo": 1e400}"#, Err(())),
    ("not a number", r#"{"tempo": NaN}"#, Err(())),
    ("a negative index", r#"{"clips": [{"track": -1, "start": 0, "len": 96, "source": {"type": "pattern", "index": 0}}]}"#, Err(())),
    ("a tick past 32 bits", r#"{"clips": [{"track": 0, "start": 99999999999, "len": 96, "source": {"type": "pattern", "index": 0}}]}"#, Err(())),
    ("the same key twice", r#"{"tempo": 100, "tempo": 200}"#, Err(())),
    ("an instrument of a later version", r#"{"channels": [{"id": 1, "plugin": {"kind": "quantum-harp"}}]}"#, Err(())),
    (
        "an instrument of a later version in a file of one",
        r#"{"version": 999, "channels": [{"id": 1, "plugin": {"kind": "quantum-harp"}}, {"id": 2}],
            "clips": [{"track": 0, "start": 0, "len": 96, "source": {"type": "audio", "channel": 1}}]}"#,
        Ok(&["newer LoopCraft", "opens untitled"]),
    ),
    ("a file from before versions", r#"{"tempo": 90, "channels": [{"id": 1, "name": "Old"}]}"#, Ok(&[])),
    ("a later version", r#"{"version": 999, "tempo": 100, "holograms": [{"depth": 3}], "channels": [{"id": 1, "aura": "blue"}]}"#, Ok(&["newer LoopCraft"])),
    (
        "numbers out of every range",
        r#"{"tempo": 1e39, "swing": -5, "beats_per_bar": 0, "beat_unit": 3, "patterns": [],
            "channels": [{"id": 1, "volume": 1e39, "pan": -1e39, "pitch": 9000, "insert": 4000000000,
                          "plugin": {"kind": "triple-osc", "params": [1e39, -1e39, 1e30, 5, 5, 5, 5, 5, 5, 5, 5, 5, 5, 5, 5, 5, 5, 5, 5, 5, 5, 5, 5, 5, 5, 5, 5, 5, 5, 5, 5, 5, 5, 5, 5, 5, 5, 5, 5, 5]},
                          "settings": {"echoes": 1e39, "arp": -3, "gate": 0}}],
            "mixer": [{"volume": -1e39, "pan": 1e39, "effects": [{"plugin": {"kind": "delay", "params": [1e39, 1e39, 1e39]}, "mix": 1e39}]}]}"#,
        Ok(&[
            "tempo",
            "swing",
            "time signature",
            "no pattern",
            "channel level",
            "pan",
            "pitch",
            "master",
            "plugin parameter",
            "channel setting",
            "mixer level",
            "effect mix",
        ]),
    ),
    (
        "names of what is not there",
        r#"{"channels": [{"id": 7, "name": "A", "settings": {"layer": [7, 8, 99, 8]}}, {"id": 7, "name": "B"}, {"id": 3, "plugin": {"kind": "reverb"}}],
            "patterns": [{"notes": {"7": [{"start": 4000000000, "len": 0, "key": 200, "vel": 1e39}], "55": [{"start": 0}]}, "bars": 9999}],
            "tracks": [{}, {}],
            "mixer": [{"sends": [{"to": 1, "level": 1}]}, {"sends": [{"to": 1}, {"to": 2, "level": 1e39}, {"to": 2}, {"to": 300}], "effects": [{"plugin": {"kind": "sampler"}}]},
                      {"sends": [{"to": 1, "level": 1}]}],
            "automation": [{"target": {"type": "channel-volume", "channel": 99}},
                           {"target": {"type": "tempo"}, "points": [{"tick": 96, "value": 1e39, "tension": -1e39, "steps": 200}, {"tick": 0, "value": -1}],
                            "lfo": {"beats": 0, "hz": 1e39, "depth": -1, "phase": 7}},
                           {"target": {"type": "effect-param", "insert": 1, "slot": 0, "param": 0}}],
            "clips": [{"track": 9999, "start": 0, "len": 96, "source": {"type": "pattern", "index": 0}},
                      {"track": 0, "start": 0, "len": 96, "source": {"type": "pattern", "index": 77}},
                      {"track": 0, "start": 0, "len": 96, "source": {"type": "audio", "channel": 42}},
                      {"track": 0, "start": 0, "len": 96, "source": {"type": "automation", "index": 0}},
                      {"track": 1, "start": 4000000000, "len": 0, "offset": 4000000000, "gain": 1e39, "source": {"type": "automation", "index": 1}}],
            "markers": [{"tick": 4000000000, "name": "late"}, {"tick": 5, "name": "early"}],
            "controllers": [{"channel": 0, "cc": 1, "target": {"type": "insert-pan", "insert": 400}}, {"channel": 99, "cc": 1, "target": {"type": "tempo"}},
                            {"channel": 0, "cc": 7, "target": {"type": "tempo"}}]}"#,
        Ok(&[
            "shared its id",
            "empty sampler",
            "layer entry",
            "channel that is not there",
            "pattern length",
            "note past",
            "note length",
            "highest key",
            "velocity",
            "send to nowhere",
            "send level",
            "feedback loop",
            "held an instrument",
            "drove nothing",
            "automation level",
            "tension",
            "more steps",
            "sorted",
            "LFO",
            "controller link",
            "playlist clip of",
            "position or length",
            "clip gain",
            "marker past",
        ]),
    ),
    (
        "more of everything than a project holds",
        r#"{"tracks": [TRACKS], "mixer": [INSERTS]}"#,
        Ok(&["playlist track past the most", "mixer track past the most", "effect past the most"]),
    ),
];

#[test]
fn hostile_project_files_are_errors_or_load_repaired() {
    let (mut s, mut rng, _, path) = bench("hostile.loopproj", 5);
    let many = |what: &str, n: usize| vec![what; n].join(", ");
    let effects = many(r#"{"plugin": {"kind": "delay"}}"#, 30);
    for (name, text, expected) in HOSTILE {
        let text = text.replace("TRACKS", &many("{}", 2000)).replace("INSERTS", &many(&format!(r#"{{"effects": [{effects}]}}"#), 200));
        std::fs::write(&path, &text).unwrap();
        let opened =
            caught(|| s.execute("file.open", &json!({"path": path.to_string_lossy()}))).unwrap_or_else(|panic| panic!("{name}: opening panicked: {panic}"));
        match (opened, expected) {
            (Err(_), Err(())) => {}
            (Ok(answer), Ok(words)) => {
                let warnings = answer["warnings"].to_string();
                assert_eq!(words.is_empty(), warnings == "[]", "{name}: {warnings}");
                let unsaid: Vec<&&str> = words.iter().filter(|word| !warnings.contains(**word)).collect();
                assert!(unsaid.is_empty(), "{name}: the warnings do not say {unsaid:?}: {warnings}");
                assert_eq!(s.project.version, loopcraft_project::VERSION, "{name}: saved again, the file is one of this version");
                sound(&s).and_then(|()| sound_render(&s, &mut rng)).unwrap_or_else(|what| panic!("{name}: {what}"));
            }
            (opened, expected) => panic!("{name}: expected {expected:?}, got {opened:?}"),
        }
    }
    // Nesting deeper than any parser should follow, and a file that is one long list.
    for (name, text) in [("nested", "[".repeat(200_000)), ("nested objects", r#"{"a":"#.repeat(100_000)), ("long", format!("[{}0]", "0,".repeat(2_000_000)))] {
        std::fs::write(&path, text).unwrap();
        let opened =
            caught(|| s.execute("file.open", &json!({"path": path.to_string_lossy()}))).unwrap_or_else(|panic| panic!("{name}: opening panicked: {panic}"));
        assert!(opened.is_err(), "{name}");
    }
}

#[test]
fn the_encoders_take_any_buffer() {
    let frames = |n: usize, value: f32| (0..n).map(|i| value * (i as f32 * 0.1).sin()).collect::<Vec<f32>>();
    let odd = [f32::NAN, f32::INFINITY, f32::NEG_INFINITY, 1e30, -1e30, 0.0];
    let buffers = [
        AudioBuffer { sample_rate: 44100, channels: Vec::new() },
        AudioBuffer { sample_rate: 44100, channels: vec![Vec::new(), Vec::new()] },
        AudioBuffer { sample_rate: 0, channels: vec![frames(100, 1.0)] },
        AudioBuffer { sample_rate: u32::MAX, channels: vec![frames(100, 1.0), frames(100, -1.0)] },
        AudioBuffer { sample_rate: 48000, channels: vec![frames(3000, 1.0), frames(7, 1.0), Vec::new()] },
        AudioBuffer { sample_rate: 32000, channels: vec![odd.iter().copied().cycle().take(2400).collect(), frames(2400, 50.0)] },
        AudioBuffer { sample_rate: 8000, channels: vec![frames(1, 1.0); 70] },
    ];
    for (n, buffer) in buffers.iter().enumerate() {
        let encoded = caught(|| {
            let mut files: Vec<(&str, Vec<u8>)> =
                [WavFormat::Pcm16, WavFormat::Pcm24, WavFormat::Float32].into_iter().map(|format| ("wav", encode_wav(buffer, format))).collect();
            files.extend([0, 8, 16, 24, 32, 255].map(|bits| ("flac", encode_flac(buffer, bits))));
            files.extend([7, 128, 320, u32::MAX].map(|kbps| ("mp3", encode_mp3(buffer, kbps).unwrap_or_default())));
            files
        })
        .unwrap_or_else(|panic| panic!("encoding buffer {n} panicked: {panic}"));
        // What was written reads back as audio or as an error, and never panics the reader.
        for (ext, bytes) in encoded {
            let decoded =
                caught(|| loopcraft_audiofile::decode(bytes, Some(ext))).unwrap_or_else(|panic| panic!("decoding the {ext} of buffer {n} panicked: {panic}"));
            assert!(decoded.is_err() || decoded.is_ok_and(|audio| audio.channels.iter().flatten().all(|x| x.is_finite())), "the {ext} of buffer {n}");
        }
    }
}
