//! Drum Pads commands: the files and settings of a kit's sixteen pads, a kit from a folder of
//! one-shots, and a kit taken apart into sampler channels or put together from them.
//!
//! A pad is a number from 0 to 15 everywhere: pad `n` plays on key `ROOT_KEY + n`. Its settings
//! are plugin parameters like any other (`pad1_level` … `pad16_mute`, which `channel.param`
//! sets and automation drives); `pads.set` names them by pad.
//!
//! shortcut: a sampler one-shot has no envelope, so a pad's attack and decay stay behind when a
//! kit is split into channels; carry them once the sampler shapes its one-shots too.

use loopcraft_dsp::{db_to_gain, gain_to_db};
use loopcraft_project::{Channel, Plugin, PluginKind, ROOT_KEY, drum_pads as dp, sampler};
use serde_json::{Map, Value, json};

use crate::commands::{Command, as_flag, channel_ids, channel_mut, cmd, flag, index, missing, num, path_of, rack_full, remove_channels, room_in_rack};
use crate::{Error, Result, Session};

pub const COMMANDS: &[Command] = &[
    cmd("pads.load", "Load pad sample", "", "", "channel?, pad? (0–15; the first pad without a file), path", load),
    cmd("pads.clear", "Clear pad", "", "", "channel?, pad (its file goes and its settings are as they come)", clear),
    cmd("pads.swap", "Swap pads", "", "", "channel?, a, b (files and settings change places; the notes stay on their keys)", swap),
    cmd("pads.copy", "Copy pad", "", "", "channel?, from, to (file and settings)", copy),
    cmd(
        "pads.set",
        "Set pad",
        "",
        "",
        "channel?, pad, level?, pan?, tune? (semitones), fine? (cents), start?, end? (0–1), attack?, decay? (seconds; 10 rings out), reverse?, choke? (0 none, 1–8), mute?; answers with the pad as it is then",
        set,
    ),
    cmd("pads.fromFolder", "Kit from folder", "", "", "channel?, path (a folder: its first 16 audio files by name become the pads)", from_folder),
    cmd(
        "pads.toChannels",
        "Split kit into channels",
        "",
        "",
        "channel? (a sampler channel for every loaded pad, below the kit, with the pad's notes on its root key)",
        to_channels,
    ),
    cmd(
        "pads.fromChannels",
        "Collect channels into a kit",
        "Tools/Collect channels into a kit",
        "",
        "channels? (indexes of sampler channels with a sample, at most 16; the rack's selection without: they become the pads of one kit, their notes its hits)",
        from_channels,
    ),
];

/// What a pad's settings are called in `pads.set`: the ids of the first pad's parameters, without the pad.
fn names() -> impl Iterator<Item = &'static str> {
    PluginKind::DrumPads.params().iter().take(dp::STRIDE).filter_map(|d| d.id.strip_prefix("pad1_"))
}

fn pad(p: &Value, key: &str) -> Result<usize> {
    let pad = index(p, key, usize::MAX)?;
    if pad < dp::PADS { Ok(pad) } else { Err(Error::BadParam(format!("'{key}' must be a pad, 0 to {}", dp::PADS - 1))) }
}

/// The addressed channel's kit, to change.
fn kit<'a>(s: &'a mut Session, p: &Value) -> Result<&'a mut Plugin> {
    let ch = channel_mut(s, p)?;
    if ch.plugin.kind != PluginKind::DrumPads {
        return Err(Error::BadParam(format!("channel '{}' is not a Drum Pads kit", ch.name)));
    }
    Ok(&mut ch.plugin)
}

/// A pad's file and settings.
type Pad = (String, [f32; dp::STRIDE]);

fn taken(plugin: &Plugin, pad: usize) -> Pad {
    (plugin.samples.get(pad).cloned().unwrap_or_default(), std::array::from_fn(|i| plugin.get(pad * dp::STRIDE + i)))
}

fn put(plugin: &mut Plugin, pad: usize, (file, settings): &Pad) {
    plugin.set_pad(pad, file);
    for (i, value) in settings.iter().enumerate() {
        plugin.set(pad * dp::STRIDE + i, *value);
    }
}

fn described(plugin: &Plugin, pad: usize) -> Value {
    let (file, settings) = taken(plugin, pad);
    let mut out: Map<String, Value> = names().zip(settings).map(|(name, value)| (name.to_string(), json!(value))).collect();
    out.insert("pad".into(), json!(pad));
    out.insert("file".into(), json!(file));
    out.insert("name".into(), json!(dp::label(plugin, pad)));
    Value::Object(out)
}

pub(crate) fn load(s: &mut Session, p: &Value) -> Result<Value> {
    let path = path_of(p)?.to_string();
    let plugin = kit(s, p)?;
    let free = (0..dp::PADS).find(|pad| plugin.samples.get(*pad).is_none_or(String::is_empty));
    let pad = match p.get("pad").filter(|pad| !pad.is_null()) {
        Some(_) => pad(p, "pad")?,
        None => free.ok_or_else(|| Error::BadParam("every pad has a file: name the 'pad' to replace".into()))?,
    };
    if !plugin.set_pad(pad, &path) {
        return Err(Error::BadParam("that path is too long to be a file's".into()));
    }
    plugin.let_in(&path);
    // A file read before is read again: it may have been replaced since.
    let mut warnings = s.reread_files(std::iter::once(&path));
    warnings.extend(s.load_samples());
    Ok(json!({"pad": pad, "warnings": warnings}))
}

fn clear(s: &mut Session, p: &Value) -> Result<Value> {
    let pad = pad(p, "pad")?;
    put(kit(s, p)?, pad, &taken(&Plugin::new(PluginKind::DrumPads), pad));
    Ok(Value::Null)
}

fn swap(s: &mut Session, p: &Value) -> Result<Value> {
    let (a, b) = (pad(p, "a")?, pad(p, "b")?);
    let plugin = kit(s, p)?;
    let (first, second) = (taken(plugin, a), taken(plugin, b));
    put(plugin, a, &second);
    put(plugin, b, &first);
    Ok(Value::Null)
}

fn copy(s: &mut Session, p: &Value) -> Result<Value> {
    let (from, to) = (pad(p, "from")?, pad(p, "to")?);
    let plugin = kit(s, p)?;
    put(plugin, to, &taken(plugin, from));
    Ok(Value::Null)
}

fn set(s: &mut Session, p: &Value) -> Result<Value> {
    let pad = pad(p, "pad")?;
    let plugin = kit(s, p)?;
    for (i, name) in names().enumerate() {
        // (A switch may be given as one.)
        let value = if matches!(name, "mute" | "reverse") {
            flag(p, name)?.map(|on| f64::from(u8::from(on)))
        } else {
            num(p, name).or_else(|| p.get(name).and_then(as_flag).map(|on| f64::from(u8::from(on))))
        };
        if let Some(value) = value {
            plugin.set(pad * dp::STRIDE + i, value as f32);
        }
    }
    Ok(described(plugin, pad))
}

fn from_folder(s: &mut Session, p: &Value) -> Result<Value> {
    let path = path_of(p)?.to_string();
    s.may_read(&path)?;
    let io = |e: std::io::Error| Error::Io(format!("{path}: {e}"));
    let audio = |file: &std::path::PathBuf| crate::library::kind_of(file) == "audio" && s.finds_file(file);
    let mut files: Vec<String> = std::fs::read_dir(&path)
        .map_err(io)?
        .filter_map(|entry| Some(entry.ok()?.path()))
        .filter(audio)
        .map(|file| file.to_string_lossy().into_owned())
        .collect();
    if files.is_empty() {
        return Err(Error::NotFound(format!("{path} holds no audio files")));
    }
    files.sort_unstable();
    files.truncate(dp::PADS);
    let plugin = kit(s, p)?;
    plugin.samples.clear();
    for (pad, file) in files.iter().enumerate() {
        plugin.let_in(file);
        plugin.set_pad(pad, file);
    }
    Ok(json!({"pads": files.len(), "warnings": s.load_samples()}))
}

/// A sampler channel that plays what pad `pad` of the kit on `ch` does.
fn channel_of(ch: &Channel, pad: usize) -> Channel {
    let (kit, base) = (&ch.plugin, pad * dp::STRIDE);
    let mut plugin = Plugin { sample: kit.samples.get(pad).cloned().unwrap_or_default(), kept_out: kit.kept_out.clone(), ..Plugin::new(PluginKind::Sampler) };
    let level = gain_to_db(kit.get(base + dp::LEVEL) * kit.get(dp::MASTER));
    let carried = [
        (sampler::GAIN, level),
        (sampler::PITCH, kit.get(base + dp::TUNE)),
        (sampler::TUNE, kit.get(base + dp::FINE)),
        (sampler::START, kit.get(base + dp::START)),
        (sampler::END, kit.get(base + dp::END)),
        (sampler::REVERSE, kit.get(base + dp::REVERSE)),
        (sampler::VEL_VOLUME, kit.get(dp::VELOCITY)),
        (sampler::INTERPOLATION, 1.0),
    ];
    for (param, value) in carried {
        plugin.set(param, value);
    }
    let mut out = Channel {
        id: 0,
        name: dp::label(kit, pad).chars().take(64).collect(),
        plugin,
        pan: (ch.pan + kit.get(base + dp::PAN)).clamp(-1.0, 1.0),
        muted: ch.muted || kit.get(base + dp::MUTE) >= 0.5,
        solo: false,
        settings: Default::default(),
        ..ch.clone()
    };
    // A choke group is a cut group that cuts itself.
    let group = kit.get(base + dp::CHOKE);
    out.settings.set("cut", group);
    out.settings.set("cut_by", group);
    out
}

fn to_channels(s: &mut Session, p: &Value) -> Result<Value> {
    let i = index(p, "channel", s.channel)?;
    let ch =
        s.project.channels.get(i).filter(|c| c.plugin.kind == PluginKind::DrumPads).ok_or_else(|| Error::NotFound(format!("Drum Pads channel {i}")))?.clone();
    let loaded: Vec<usize> = (0..dp::PADS).filter(|pad| ch.plugin.samples.get(*pad).is_some_and(|file| !file.is_empty())).collect();
    if loaded.is_empty() {
        return Err(Error::BadParam(format!("no pad of channel '{}' has a file", ch.name)));
    }
    room_in_rack(s, loaded.len())?;
    let was = channel_ids(s);
    let project = s.edit();
    for (n, pad) in loaded.iter().enumerate() {
        // (The room for all of them was asked for above.)
        let at = project.add_channel(channel_of(&ch, *pad)).ok_or_else(rack_full)?;
        let id = project.channels.get(at).map_or(0, |c| c.id);
        for pattern in &mut project.patterns {
            let Some(notes) = pattern.notes.get_mut(&ch.id) else { continue };
            let (mut moved, kept): (Vec<_>, Vec<_>) = std::mem::take(notes).into_iter().partition(|note| dp::pad_of(note.key) == Some(*pad));
            *notes = kept;
            if !moved.is_empty() {
                moved.iter_mut().for_each(|note| note.key = ROOT_KEY);
                pattern.notes.insert(id, moved);
            }
        }
        // Below the kit, in the order of the pads.
        if let Some(below) = project.channels.get_mut(i + 1 + n..) {
            below.rotate_right(1);
        }
    }
    project.follow_channels(&was);
    Ok(json!({"channels": (i + 1..=i + loaded.len()).collect::<Vec<_>>(), "warnings": s.load_samples()}))
}

fn from_channels(s: &mut Session, p: &Value) -> Result<Value> {
    let list = crate::steps::targets(s, p)?;
    let one_shot = |i: &usize| {
        let ch = s.project.channels.get(*i).ok_or_else(|| missing("channel", *i))?;
        let fits = ch.plugin.kind == PluginKind::Sampler && !ch.plugin.sample.is_empty();
        if fits { Ok(ch.clone()) } else { Err(Error::BadParam(format!("channel '{}' is not a sampler with a sample", ch.name))) }
    };
    let sources = list.iter().map(one_shot).collect::<Result<Vec<Channel>>>()?;
    let Some((first, at)) = sources.first().zip(list.first().copied()) else { return Err(Error::BadParam("no channels to collect".into())) };
    if sources.len() > dp::PADS {
        return Err(Error::BadParam(format!("a kit has {} pads: {} channels are too many", dp::PADS, sources.len())));
    }
    // The kit is as loud as its loudest channel; the others' pads make up the difference.
    let volume = sources.iter().map(|ch| ch.volume).fold(0.0, f32::max);
    let mut plugin = Plugin::new(PluginKind::DrumPads);
    for (pad, ch) in sources.iter().enumerate() {
        let (from, share) = (&ch.plugin, if volume > 0.0 { ch.volume / volume } else { 1.0 });
        let (cut, cut_by) = (f32::from(ch.settings.cut()), f32::from(ch.settings.cut_by()));
        let settings = [
            (dp::LEVEL, db_to_gain(from.get(sampler::GAIN)) * share),
            (dp::PAN, ch.pan),
            (dp::TUNE, from.get(sampler::PITCH) + ch.pitch),
            (dp::FINE, from.get(sampler::TUNE)),
            (dp::START, from.get(sampler::START)),
            (dp::END, from.get(sampler::END)),
            (dp::REVERSE, from.get(sampler::REVERSE)),
            (dp::CHOKE, if cut == cut_by && cut <= 8.0 { cut } else { 0.0 }),
            (dp::MUTE, ch.muted.into()),
        ];
        plugin.set_pad(pad, &from.sample);
        plugin.kept_out.extend(from.kept_out.iter().cloned());
        for (param, value) in settings {
            plugin.set(pad * dp::STRIDE + param, value);
        }
    }
    let made = Channel {
        id: 0,
        name: PluginKind::DrumPads.label().into(),
        plugin,
        volume,
        pan: 0.0,
        pitch: 0.0,
        muted: false,
        solo: false,
        settings: Default::default(),
        ..first.clone()
    };
    // The kit is added before its channels go.
    room_in_rack(s, 1)?;
    let was = channel_ids(s);
    let project = s.edit();
    let end = project.add_channel(made).ok_or_else(rack_full)?;
    let id = project.channels.get(end).map_or(0, |c| c.id);
    for pattern in &mut project.patterns {
        let hits: Vec<_> = sources
            .iter()
            .enumerate()
            .flat_map(|(pad, ch)| pattern.notes.remove(&ch.id).unwrap_or_default().into_iter().map(move |note| (pad, note)))
            .map(|(pad, mut note)| {
                note.key = dp::key_of(pad);
                note
            })
            .collect();
        if !hits.is_empty() {
            pattern.notes.insert(id, hits);
        }
    }
    // Where the first of them was.
    if let Some(below) = project.channels.get_mut(at..) {
        below.rotate_right(1);
    }
    project.follow_channels(&was);
    remove_channels(s, &sources.iter().map(|ch| ch.id).collect::<Vec<_>>());
    s.channel = s.project.channels.iter().position(|c| c.id == id).unwrap_or(0);
    Ok(json!({"channel": s.channel, "pads": sources.len()}))
}

#[cfg(test)]
mod tests {
    use loopcraft_audio::{PlayMode, render_offline};
    use loopcraft_audiofile::{WavFormat, encode_wav};
    use loopcraft_dsp::AudioBuffer;
    use loopcraft_project::Project;

    use super::*;

    fn run(s: &mut Session, id: &str, p: Value) -> Value {
        s.execute(id, &p).unwrap_or_else(|e| panic!("{id} {p}: {e}"))
    }

    fn tone(hz: f32) -> AudioBuffer {
        AudioBuffer { sample_rate: 22050, channels: vec![(0..2000).map(|i| (i as f32 * hz * std::f32::consts::TAU / 22050.0).sin() * 0.5).collect()] }
    }

    /// A session whose selected channel is a kit, with `kick`, `snare` and `hat` in memory.
    fn session() -> Session {
        let mut s = Session::default();
        for (name, hz) in [("kick", 110.0), ("snare", 330.0), ("hat", 2200.0)] {
            s.add_sample(name, tone(hz));
        }
        run(&mut s, "channel.add", json!({"kind": "drum-pads"}));
        s
    }

    fn kit_of(s: &Session) -> &Plugin {
        &s.project.channels[s.channel].plugin
    }

    fn temp(name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("loopcraft-pads-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn pads_are_loaded_set_copied_swapped_and_cleared() {
        let mut s = session();
        // Without a pad named, a file goes to the first that has none.
        assert_eq!(run(&mut s, "pads.load", json!({"path": "kick"})), json!({"pad": 0, "warnings": []}));
        assert_eq!(run(&mut s, "pads.load", json!({"path": "snare"}))["pad"], 1);
        assert_eq!(run(&mut s, "pads.load", json!({"pad": 5, "path": "hat"}))["pad"], 5);
        assert_eq!(kit_of(&s).samples, ["kick", "snare", "", "", "", "hat"]);
        assert_eq!(run(&mut s, "pads.load", json!({"path": "/no/such.wav"}))["warnings"].as_array().unwrap().len(), 1, "a missing file is a warning");
        s.execute("edit.undo", &json!({})).unwrap();
        // By pad, and as the parameter it is.
        let set = run(&mut s, "pads.set", json!({"pad": 5, "level": 0.5, "pan": -3, "tune": 7, "choke": 2, "reverse": true, "decay": 0.2}));
        assert_eq!(
            (&set["level"], &set["pan"], &set["tune"], &set["choke"], &set["file"], &set["name"]),
            (&json!(0.5), &json!(-1.0), &json!(7.0), &json!(2.0), &json!("hat"), &json!("hat"))
        );
        run(&mut s, "channel.param", json!({"param": "pad6_fine", "value": 25}));
        assert_eq!(run(&mut s, "pads.set", json!({"pad": 5}))["fine"], 25.0);
        assert_eq!(kit_of(&s).get(5 * dp::STRIDE + dp::CHOKE), 2.0);
        let (undo, revision) = (s.undo.len(), s.revision);
        run(&mut s, "pads.set", json!({"pad": 5}));
        assert_eq!((s.undo.len(), s.revision), (undo, revision), "asking changes nothing");

        run(&mut s, "pads.copy", json!({"from": 5, "to": 15}));
        assert_eq!(taken(kit_of(&s), 15), taken(kit_of(&s), 5));
        run(&mut s, "pads.swap", json!({"a": 0, "b": 5}));
        assert_eq!(
            (kit_of(&s).samples[0].as_str(), kit_of(&s).samples[5].as_str(), kit_of(&s).get(dp::TUNE), kit_of(&s).get(5 * dp::STRIDE + dp::TUNE)),
            ("hat", "kick", 7.0, 0.0)
        );
        run(&mut s, "pads.clear", json!({"pad": 15}));
        run(&mut s, "pads.clear", json!({"pad": 0}));
        assert_eq!(kit_of(&s).samples, ["", "snare", "", "", "", "kick"], "the list ends with its last file");
        assert_eq!(taken(kit_of(&s), 0), taken(&Plugin::new(PluginKind::DrumPads), 0));
        let mut sound = (*s.project).clone();
        assert_eq!(sound.sanitise(), Vec::<String>::new(), "what the commands leave is a sound project");

        // What cannot be done says so and changes nothing.
        let before = s.project.clone();
        for (id, p) in [
            ("pads.load", json!({"pad": 16, "path": "kick"})),
            ("pads.load", json!({"pad": -1, "path": "kick"})),
            ("pads.load", json!({"pad": 0})),
            ("pads.load", json!({"pad": 0, "path": "x".repeat(5000)})),
            ("pads.clear", json!({})),
            ("pads.swap", json!({"a": 0})),
            ("pads.copy", json!({"from": 0, "to": 99})),
            ("pads.set", json!({"pad": "one"})),
            ("pads.set", json!({"pad": 0, "level": 0.5, "reverse": 2})),
            ("pads.load", json!({"channel": 0, "pad": 0, "path": "kick"})),
            ("pads.toChannels", json!({"channel": 0})),
            ("pads.fromFolder", json!({"path": "/no/such/folder"})),
            ("pads.fromChannels", json!({"channels": [s.channel]})),
        ] {
            assert!(s.execute(id, &p).is_err(), "{id} {p}");
        }
        assert_eq!(s.project, before);
    }

    #[test]
    fn a_folder_of_one_shots_becomes_a_kit() {
        let dir = temp("folder");
        for n in 0..18 {
            std::fs::write(dir.join(format!("hit {n:02}.WAV")), encode_wav(&tone(100.0 + n as f32), WavFormat::Pcm16)).unwrap();
        }
        std::fs::write(dir.join("a readme.txt"), b"not audio").unwrap();
        std::fs::create_dir_all(dir.join("a folder.wav")).unwrap();
        let mut s = session();
        run(&mut s, "pads.load", json!({"pad": 15, "path": "kick"}));
        let out = run(&mut s, "pads.fromFolder", json!({"path": dir.to_str().unwrap()}));
        assert_eq!(out, json!({"pads": 16, "warnings": []}));
        let files = &kit_of(&s).samples;
        assert!(files.len() == 16 && files[0].ends_with("hit 00.WAV") && files[15].ends_with("hit 15.WAV"), "{files:?}");
        assert!(files.iter().all(|file| s.sample(file).is_some()) && dp::label(kit_of(&s), 3) == "hit 03");
        s.execute("edit.undo", &json!({})).unwrap();
        assert_eq!(kit_of(&s).samples.len(), 16, "one step back is the kit before the folder");
        assert_eq!(kit_of(&s).samples[15], "kick");
        let empty = temp("folder-empty");
        assert!(s.execute("pads.fromFolder", &json!({"path": empty.to_str().unwrap()})).is_err());
        for dir in [dir, empty] {
            std::fs::remove_dir_all(dir).unwrap();
        }
    }

    /// The kit of [`session`] with its three files on pads 0, 1 and 3, the hats choking, and hits of each.
    fn beat() -> Session {
        let mut s = session();
        for (pad, path) in [(0, "kick"), (1, "snare"), (3, "hat")] {
            run(&mut s, "pads.load", json!({"pad": pad, "path": path}));
        }
        run(&mut s, "pads.set", json!({"pad": 1, "level": 0.5, "pan": 0.25, "tune": 3, "fine": 10, "start": 0.1, "end": 0.9, "reverse": true}));
        run(&mut s, "pads.set", json!({"pad": 3, "choke": 2, "mute": true}));
        run(&mut s, "channel.set", json!({"volume": 0.8, "insert": 2}));
        for (start, key) in [(0, 60), (96, 61), (48, 63), (144, 63), (192, 60), (0, 70)] {
            run(&mut s, "note.add", json!({"start": start, "key": key, "len": 12, "vel": 1}));
        }
        s
    }

    fn render(s: &Session) -> AudioBuffer {
        render_offline(s.project.clone(), s.bank(), 22050, PlayMode::Pattern(0), 0.2)
    }

    #[test]
    fn a_kit_splits_into_sampler_channels_and_comes_back_together() {
        let mut s = beat();
        let (kit, before, undo) = (s.channel, s.project.clone(), s.undo.len());
        let whole = render(&s);
        let out = run(&mut s, "pads.toChannels", json!({}));
        assert_eq!(out["channels"], json!([kit + 1, kit + 2, kit + 3]));
        assert_eq!(s.undo.len(), undo + 1, "one step");
        let made = &s.project.channels[kit + 1..=kit + 3];
        assert_eq!(
            made.iter().map(|c| (c.name.as_str(), c.plugin.sample.as_str(), c.plugin.kind)).collect::<Vec<_>>(),
            [("kick", "kick", PluginKind::Sampler), ("snare", "snare", PluginKind::Sampler), ("hat", "hat", PluginKind::Sampler)]
        );
        let snare = &made[1];
        assert_eq!((snare.volume, snare.pan, snare.insert, snare.muted, made[2].muted), (0.8, 0.25, 2, false, true));
        let of = |param: usize| snare.plugin.get(param);
        assert_eq!((of(sampler::PITCH), of(sampler::TUNE), of(sampler::START), of(sampler::END), of(sampler::REVERSE)), (3.0, 10.0, 0.1, 0.9, 1.0));
        assert!((of(sampler::GAIN) + 6.0206).abs() < 1e-3, "half the level is six decibels down: {}", of(sampler::GAIN));
        assert_eq!((made[2].settings.cut(), made[2].settings.cut_by(), made[0].settings.cut()), (2, 2, 0));
        // Each pad's hits are its channel's notes on the root key; what was on no loaded pad stays with the kit.
        fn notes(s: &Session, c: &Channel) -> Vec<(u32, u8)> {
            s.project.patterns[0].notes.get(&c.id).map_or(Vec::new(), |notes| notes.iter().map(|n| (n.start, n.key)).collect())
        }
        assert_eq!((notes(&s, &made[0]), notes(&s, &made[1]), notes(&s, &made[2])), (vec![(0, 60), (192, 60)], vec![(96, 60)], vec![(48, 60), (144, 60)]));
        assert_eq!(notes(&s, &s.project.channels[kit]), [(0, 70)]);
        let mut sound = (*s.project).clone();
        assert_eq!(sound.sanitise(), Vec::<String>::new());
        // It sounds as the kit did (the kit itself has nothing left to play).
        let split = render(&s);
        let apart = whole.channels[0].iter().zip(&split.channels[0]).map(|(a, b)| (a - b).abs()).fold(0.0, f32::max);
        assert!(whole.peak() > 0.05 && apart < 1e-3, "{apart} apart at a peak of {}", whole.peak());

        // And back: the three channels are one kit again, where the first of them was.
        let back = run(&mut s, "pads.fromChannels", json!({"channels": [kit + 1, kit + 2, kit + 3]}));
        assert_eq!(back, json!({"channel": kit + 1, "pads": 3}));
        assert_eq!(s.undo.len(), undo + 2);
        let again = &s.project.channels[kit + 1];
        assert_eq!(
            (again.plugin.kind, again.plugin.samples.as_slice(), again.volume, again.insert),
            (PluginKind::DrumPads, &["kick".to_string(), "snare".into(), "hat".into()][..], 0.8, 2)
        );
        let pad = |pad: usize, param: usize| again.plugin.get(pad * dp::STRIDE + param);
        assert!(
            (pad(1, dp::LEVEL) - 0.5).abs() < 1e-4
                && pad(1, dp::PAN) == 0.25
                && pad(1, dp::TUNE) == 3.0
                && pad(1, dp::FINE) == 10.0
                && pad(1, dp::REVERSE) == 1.0
        );
        assert_eq!((pad(2, dp::CHOKE), pad(2, dp::MUTE), pad(0, dp::CHOKE)), (2.0, 1.0, 0.0));
        assert_eq!(notes(&s, again).len(), 5);
        assert_eq!(s.project.channels.len(), before.channels.len() + 1, "the kit that was split, and the one collected");
        let collected = render(&s);
        let apart = whole.channels[0].iter().zip(&collected.channels[0]).map(|(a, b)| (a - b).abs()).fold(0.0, f32::max);
        assert!(apart < 1e-3, "{apart}");
        let mut sound = (*s.project).clone();
        assert_eq!(sound.sanitise(), Vec::<String>::new());
        s.execute("edit.undo", &json!({})).unwrap();
        s.execute("edit.undo", &json!({})).unwrap();
        assert_eq!(s.project, before);
        // More channels than a kit has pads are refused.
        for _ in 0..17 {
            run(&mut s, "channel.add", json!({"kind": "sampler", "sample": "kick"}));
        }
        let many: Vec<usize> = (s.project.channels.len() - 17..s.project.channels.len()).collect();
        assert!(s.execute("pads.fromChannels", &json!({"channels": many})).is_err());
        assert_eq!(run(&mut s, "pads.fromChannels", json!({"channels": many[1..]}))["pads"], 16);
    }

    #[test]
    fn an_envelope_controller_keeps_its_channel_as_a_kit_is_split_and_collected() {
        use loopcraft_project::envelope_controller as ev;
        let mut s = beat();
        let kit = s.channel;
        // A channel below the kit, watched by an Envelope Controller (which goes by rack rows).
        run(&mut s, "channel.add", json!({"kind": "triple-osc"}));
        let (row, watched) = (s.channel + 1, s.project.channels[s.channel].id);
        run(&mut s, "mixer.addEffect", json!({"insert": 2, "kind": "envelope-controller"}));
        run(&mut s, "mixer.effect", json!({"insert": 2, "slot": 0, "param": "channel", "value": row}));
        let named = |s: &Session| {
            let row = s.project.mixer[2].effects[0].plugin.get(ev::CHANNEL) as usize;
            s.project.channels.get(row.wrapping_sub(1)).map(|ch| ch.id)
        };
        assert_eq!(named(&s), Some(watched));
        run(&mut s, "pads.toChannels", json!({"channel": kit}));
        assert_eq!(named(&s), Some(watched), "after the kit is split");
        run(&mut s, "pads.fromChannels", json!({"channels": [kit + 1, kit + 2, kit + 3]}));
        assert_eq!(named(&s), Some(watched), "after its channels are collected");
    }

    #[test]
    fn a_package_a_preset_and_a_channel_state_keep_a_kit_with_its_files() {
        let dir = temp("package");
        let mut s = session();
        let files: Vec<String> = [("kick.wav", 110.0), ("snare.wav", 330.0)]
            .map(|(name, hz)| {
                let path = dir.join(name);
                std::fs::write(&path, encode_wav(&tone(hz), WavFormat::Pcm16)).unwrap();
                path.to_string_lossy().into_owned()
            })
            .into();
        // One file on two pads, one on one, and one that only lives in memory.
        for (pad, path) in [(0, files[0].as_str()), (2, files[1].as_str()), (3, files[0].as_str()), (9, "hat")] {
            run(&mut s, "pads.load", json!({"pad": pad, "path": path}));
        }
        run(&mut s, "pads.set", json!({"pad": 2, "tune": -5}));
        for (start, key) in [(0, 60), (48, 62), (96, 69)] {
            run(&mut s, "note.add", json!({"start": start, "key": key, "len": 12, "vel": 1}));
        }
        let (before, kit) = (s.project.clone(), s.channel);
        let out = run(&mut s, "file.exportZip", json!({"path": dir.join("song").to_str().unwrap()}));
        assert!(out["samples"] == 3 && out["warnings"] == json!([]), "{out}");
        let copied = run(&mut s, "file.exportData", json!({"path": dir.join("data").to_str().unwrap()}));
        assert_eq!((copied["copied"].as_array().unwrap().len(), &copied["missing"]), (2, &json!(["hat"])), "the files on disk are copied once each");
        let state = dir.join("kit.loopchan");
        run(&mut s, "channel.saveState", json!({"path": state.to_str().unwrap()}));

        // Opening works without the original files, and plays the same.
        for file in &files {
            std::fs::remove_file(file).unwrap();
        }
        let mut t = Session::default();
        let opened = run(&mut t, "file.openZip", json!({"path": out["path"]}));
        assert!(opened["samples"] == 3 && opened["warnings"] == json!([]), "{opened}");
        let unpacked = &t.project.channels[kit].plugin;
        assert_eq!(unpacked.samples.len(), 10);
        assert!(unpacked.files().all(|file| std::path::Path::new(file).is_file() && t.sample(file).is_some()), "{:?}", unpacked.samples);
        assert!(unpacked.samples[0] == unpacked.samples[3] && unpacked.samples[0] != unpacked.samples[2] && unpacked.samples[1].is_empty());
        let without_files = |p: &Project| {
            let mut p = p.clone();
            p.channels.iter_mut().flat_map(|c| c.plugin.files_mut()).for_each(String::clear);
            p
        };
        assert_eq!(without_files(&t.project), without_files(&before));
        let (original, reopened) = (render(&s), render(&t));
        assert!(original.peak() > 0.05 && original.channels == reopened.channels);

        // A channel state is the kit with its files; a file that has gone is a warning, not an error.
        run(&mut t, "channel.add", json!({"kind": "pluck"}));
        let loaded = run(&mut t, "channel.loadState", json!({"path": state.to_str().unwrap()}));
        assert_eq!((loaded["kind"].as_str(), loaded["warnings"].as_array().unwrap().len()), (Some("drum-pads"), 3));
        assert_eq!(t.project.channels[t.channel].plugin, before.channels[kit].plugin);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn an_edit_of_a_pads_sample_is_a_new_file_on_that_pad() {
        let dir = temp("edit");
        let mut s = beat();
        s.path = Some(dir.join("song.loopproj").to_str().unwrap().to_string());
        run(&mut s, "pads.set", json!({"pad": 1, "start": 0.2, "end": 0.6}));
        let (kit, before) = (s.channel, s.project.clone());
        // The editor opens on a pad's file, and its commands mean that pad from then on.
        assert_eq!(run(&mut s, "audio.edit", json!({"pad": 1})), json!({"open": true, "channel": kit, "pad": 1}));
        assert_eq!((s.view.audio_editor.channel, s.view.audio_editor.pad), (Some(s.project.channels[kit].id), 1));
        let out = run(&mut s, "audio.apply", json!({"op": "trim", "from": 500, "to": 1500}));
        let path = out["path"].as_str().unwrap();
        assert!(out["pad"] == 1 && out["frames"] == 1000 && path.ends_with("snare edit 1.wav") && std::path::Path::new(path).is_file(), "{out}");
        let now = kit_of(&s);
        assert_eq!((now.samples[1].as_str(), now.samples[0].as_str(), now.samples[3].as_str(), s.sample(path).unwrap().frames()), (path, "kick", "hat", 1000));
        // Its length changed, so the pad plays all of it again; the other pads are as they were.
        assert_eq!((now.get(dp::STRIDE + dp::START), now.get(dp::STRIDE + dp::END), now.get(dp::STRIDE + dp::TUNE)), (0.0, 1.0, 3.0));
        assert_eq!(taken(now, 3), taken(&before.channels[kit].plugin, 3));
        run(&mut s, "audio.apply", json!({"op": "reverse"}));
        assert!(kit_of(&s).samples[1].ends_with("snare edit 2.wav"), "an edit of an edit keeps the name: {:?}", kit_of(&s).samples);
        // Another pad is another file; one without a file, and a pad the kit does not have, are not there to edit.
        assert_eq!(run(&mut s, "audio.edit", json!({"pad": 3}))["pad"], 3);
        assert!(s.execute("audio.edit", &json!({"pad": 2})).is_err() && s.execute("audio.apply", &json!({"pad": 99, "op": "reverse"})).is_err());
        s.execute("edit.undo", &json!({})).unwrap();
        s.execute("edit.undo", &json!({})).unwrap();
        assert_eq!(s.project, before);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_factory_preset_sets_a_kit_up_and_leaves_its_files() {
        let mut s = beat();
        let files = kit_of(&s).samples.clone();
        let presets = run(&mut s, "preset.list", json!({"kind": "drum-pads"}));
        assert_eq!(presets.as_array().unwrap().iter().filter(|preset| preset["user"] == false).count(), 3, "{presets}");
        for preset in presets.as_array().unwrap().iter().filter(|preset| preset["user"] == false) {
            run(&mut s, "preset.apply", json!({"name": preset["name"]}));
            let kit = kit_of(&s);
            assert_eq!(kit.samples, files, "{preset}");
            // The hats of every kit cut each other off.
            assert_eq!((kit.get(2 * dp::STRIDE + dp::CHOKE), kit.get(3 * dp::STRIDE + dp::CHOKE), kit.get(dp::STRIDE + dp::TUNE)), (1.0, 1.0, 0.0));
        }
    }

    #[test]
    fn a_wild_kit_from_a_file_is_brought_into_shape() {
        let json = json!({"channels": [
            {"id": 1, "plugin": {"kind": "drum-pads", "params": [9.0, 5.0, 1e39], "samples": (0..40).map(|n| if n < 20 { format!("{n}.wav") } else { String::new() }).collect::<Vec<_>>()}},
            {"id": 2, "plugin": {"kind": "drum-pads", "samples": ["", "a.wav", "", ""]}},
            {"id": 3, "plugin": {"kind": "pluck", "samples": ["a.wav"]}},
            {"id": 4, "plugin": {"kind": "drum-pads", "samples": ["y".repeat(5000), "b.wav"]}},
        ]});
        let mut p: Project = serde_json::from_value(json).unwrap();
        let said = p.sanitise();
        assert!(said.len() >= 3, "{said:?}");
        let kits: Vec<&Plugin> = p.channels.iter().map(|c| &c.plugin).collect();
        assert_eq!((kits[0].samples.len(), kits[0].get(dp::LEVEL), kits[0].get(dp::PAN), kits[0].get(dp::TUNE)), (16, 2.0, 1.0, 0.0));
        assert_eq!(kits[1].samples, ["", "a.wav"]);
        assert!(kits[2].samples.is_empty() && kits[3].samples == ["", "b.wav"]);
        assert_eq!(p.clone().sanitise(), Vec::<String>::new(), "and once is enough");
        // A project from before the kit loads as it was, and writes nothing new.
        let old = json!({"kind": "sampler", "params": [0.0], "sample": "a.wav"});
        let plugin: Plugin = serde_json::from_value(old.clone()).unwrap();
        assert!(plugin.samples.is_empty() && serde_json::to_value(&plugin).unwrap() == old);
    }
}
