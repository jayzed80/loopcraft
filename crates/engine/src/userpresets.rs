//! User presets: the settings of an instrument or an effect saved under a name, one small JSON
//! file each, `presets/<plugin id>/<name>.json` in the user data folder. A file names its
//! parameters by id, so it still loads after the plugin's table has changed: values are brought
//! into range, parameters the plugin no longer has are ignored and new ones stay at their
//! defaults. A preset of a plugin that plays a file keeps the file's path too.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use craft_mcp::roots::{Access, Roots};
use loopcraft_project::{Plugin, PluginKind};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::commands::{Command, cmd, index, missing, text};
use crate::scope::Scoped;
use crate::{Error, Result, Session, autosave, presets};

pub const COMMANDS: &[Command] = &[
    cmd("preset.save", "Save preset…", "", "", "name, channel? — or — insert?, slot (an effect); a preset of yours with that name is replaced", save),
    cmd("preset.delete", "Delete preset", "", "", "kind (plugin id), name (one of yours)", delete),
    cmd("preset.rename", "Rename preset", "", "", "kind (plugin id), from (one of yours), name (the new one)", rename),
];

/// Longest preset name, and the most presets listed of one plugin.
const MAX_NAME: usize = 64;
const MAX_LISTED: usize = 1000;

/// What a preset file holds.
#[derive(Serialize, Deserialize)]
struct Saved {
    kind: PluginKind,
    /// Parameter id to value.
    #[serde(default)]
    params: BTreeMap<String, f32>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    sample: String,
    /// Sampler: the region of `sample` it plays (a take's inputs), as [`Plugin::part`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    part: Option<(u16, u16)>,
    /// The pads' files of a Drum Pads kit.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    samples: Vec<String>,
}

/// The presets on disk as last listed, with the folder they were listed from (tests and
/// portable installs move it): asking costs a clone, not a walk through the folder.
#[derive(Default)]
struct Listed {
    presets: Option<(PathBuf, Vec<(PluginKind, String)>)>,
    revision: u64,
}

static LISTED: Scoped<Listed> = Scoped::new();

/// Bumped whenever a preset is saved, renamed or deleted: what lists them compares it.
pub fn revision() -> u64 {
    LISTED.with(|listed| listed.revision)
}

fn folder() -> Result<PathBuf> {
    Ok(autosave::data_dir().ok_or_else(|| Error::Io("no user data folder to keep presets in".into()))?.join("presets"))
}

/// Every user preset, by plugin and then by name.
pub fn all() -> Vec<(PluginKind, String)> {
    let Ok(folder) = folder() else { return Vec::new() };
    if let Some(presets) = LISTED.with(|listed| listed.presets.as_ref().filter(|(of, _)| *of == folder).map(|(_, presets)| presets.clone())) {
        return presets;
    }
    let mut presets = Vec::new();
    for kind in PluginKind::ALL {
        let files = std::fs::read_dir(folder.join(kind.id())).into_iter().flatten().flatten().map(|entry| entry.path());
        let mut names: Vec<String> = files
            .filter(|path| path.extension().is_some_and(|ext| ext == "json"))
            .filter_map(|path| Some(path.file_stem()?.to_str()?.to_string()))
            .filter(|name| file(*kind, name).is_ok())
            .take(MAX_LISTED)
            .collect();
        names.sort_by_key(|name| name.to_lowercase());
        presets.extend(names.into_iter().map(|name| (*kind, name)));
    }
    LISTED.with(|listed| listed.presets = Some((folder, presets.clone())));
    presets
}

/// The user's presets of one plugin kind, by name.
pub fn of(kind: PluginKind) -> Vec<String> {
    all().into_iter().filter(|(of, _)| *of == kind).map(|(_, name)| name).collect()
}

/// The user's preset of `kind` that `name` names, as it is spelled on disk.
pub fn find(kind: PluginKind, name: &str) -> Option<String> {
    of(kind).into_iter().find(|own| own.eq_ignore_ascii_case(name.trim()))
}

fn changed() {
    LISTED.with(|listed| {
        listed.presets = None;
        listed.revision += 1;
    });
}

/// The file of the preset `name` of `kind`.
fn file(kind: PluginKind, name: &str) -> Result<PathBuf> {
    Ok(folder()?.join(kind.id()).join(format!("{}.json", file_name(name, "a preset")?)))
}

/// `name` trimmed, when it can be the name of a file of the user's (`what` it names: "a preset").
/// A name is a file name, never a path: one that would lead out of its folder, or that no file
/// system takes, is refused.
pub(crate) fn file_name<'a>(name: &'a str, what: &str) -> Result<&'a str> {
    let name = name.trim();
    let stem = name.split('.').next().unwrap_or_default().to_ascii_lowercase();
    // The device names Windows keeps for itself, whatever follows their dot.
    let device = matches!(stem.as_str(), "con" | "prn" | "aux" | "nul")
        || (stem.len() == 4 && (stem.starts_with("com") || stem.starts_with("lpt")) && stem.ends_with(|c: char| c.is_ascii_digit()));
    let unfit = |c: char| c.is_control() || r#"/\:*?"<>|"#.contains(c);
    if name.is_empty() || name.chars().count() > MAX_NAME || name.starts_with('.') || name.ends_with('.') || name.contains(unfit) || device {
        return Err(Error::BadParam(format!(
            "'{name}' cannot name {what}: use up to {MAX_NAME} characters, none of / \\ : * ? \" < > |, not starting or ending with a dot"
        )));
    }
    Ok(name)
}

fn kind_of(p: &Value) -> Result<PluginKind> {
    let id = text(p, "kind").ok_or_else(|| Error::BadParam("'kind' (a plugin id) is required".into()))?;
    PluginKind::from_id(id).ok_or_else(|| Error::BadParam(format!("unknown plugin kind '{id}'")))
}

/// A name for a preset of the user's: any that no factory preset of the plugin has.
fn name_of(kind: PluginKind, p: &Value) -> Result<&str> {
    let name = text(p, "name").map(str::trim).ok_or_else(|| Error::BadParam("'name' is required".into()))?;
    if presets::of(kind).any(|factory| factory.name.eq_ignore_ascii_case(name)) {
        return Err(Error::BadParam(format!("'{name}' is a factory preset of {}: give yours another name", kind.label())));
    }
    Ok(name)
}

fn own(kind: PluginKind, name: &str) -> Result<String> {
    find(kind, name).ok_or_else(|| Error::NotFound(format!("{} has no preset of yours called '{name}'", kind.label())))
}

fn io(path: &std::path::Path) -> impl Fn(std::io::Error) -> Error + '_ {
    move |e| Error::Io(format!("{}: {e}", path.display()))
}

fn save(s: &mut Session, p: &Value) -> Result<Value> {
    let plugin = if p.get("slot").is_some() {
        let (insert, slot) = (index(p, "insert", s.insert)?, index(p, "slot", 0)?);
        let track = s.project.mixer.get(insert).ok_or_else(|| missing("mixer track", insert))?;
        &track.effects.get(slot).ok_or_else(|| missing("effect slot", slot))?.plugin
    } else {
        let channel = index(p, "channel", s.channel)?;
        &s.project.channels.get(channel).ok_or_else(|| missing("channel", channel))?.plugin
    };
    let (kind, name) = (plugin.kind, name_of(plugin.kind, p)?);
    let path = file(kind, name)?;
    let params = kind.params().iter().enumerate().map(|(i, d)| (d.id.to_string(), plugin.get(i))).collect();
    let pads = if kind == PluginKind::DrumPads { plugin.samples.clone() } else { Vec::new() };
    let (sample, part) = if kind.takes_sample() { (plugin.sample.clone(), plugin.part) } else { (String::new(), None) };
    let saved = Saved { kind, params, sample, part, samples: pads };
    let json = serde_json::to_vec_pretty(&saved).map_err(|e| Error::Io(e.to_string()))?;
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(io(&path))?;
    }
    // One spelled otherwise is the same preset: where file names tell them apart, it goes first.
    let replaced = find(kind, name);
    if let Some(old) = replaced.as_deref().filter(|old| *old != name) {
        let _ = std::fs::remove_file(file(kind, old)?);
    }
    // Atomic: a failed save never truncates the preset that was there.
    craft_atomic::atomic_write(&path, &json).map_err(io(&path))?;
    changed();
    Ok(json!({"kind": kind.id(), "name": name, "replaced": replaced.is_some()}))
}

fn delete(_: &mut Session, p: &Value) -> Result<Value> {
    let kind = kind_of(p)?;
    let name = own(kind, text(p, "name").unwrap_or_default())?;
    let path = file(kind, &name)?;
    std::fs::remove_file(&path).map_err(io(&path))?;
    changed();
    Ok(Value::Null)
}

fn rename(_: &mut Session, p: &Value) -> Result<Value> {
    let kind = kind_of(p)?;
    let from = own(kind, text(p, "from").unwrap_or_default())?;
    let name = name_of(kind, p)?;
    if find(kind, name).is_some_and(|taken| taken != from) {
        return Err(Error::BadParam(format!("{} already has a preset of yours called '{name}'", kind.label())));
    }
    let (old, new) = (file(kind, &from)?, file(kind, name)?);
    std::fs::rename(&old, &new).map_err(io(&old))?;
    changed();
    Ok(json!({"kind": kind.id(), "name": name}))
}

/// Points `plugin` at the files `saved` names. A preset that names none leaves the ones that are loaded.
fn take_files(plugin: &mut Plugin, saved: &Saved) {
    if !saved.sample.is_empty() {
        // The file plays as the preset's did: never through the region of the one it replaces.
        plugin.sample.clone_from(&saved.sample);
        plugin.part = saved.part;
    }
    if saved.samples.iter().any(|path| !path.is_empty()) {
        plugin.samples.clear();
        for (pad, path) in saved.samples.iter().enumerate() {
            plugin.set_pad(pad, path);
        }
    }
}

/// Resets `plugin` to its defaults and applies the user's preset `name` of its kind (`preset.apply`
/// looks among the factory presets first). With `roots`, the preset's file is checked against them
/// before it is opened, and the files it plays before the plugin takes them.
pub(crate) fn load(plugin: &mut Plugin, name: &str, roots: Option<&Roots>) -> Result<()> {
    let kind = plugin.kind;
    let Some(own) = find(kind, name) else {
        let known: Vec<String> = presets::of(kind).map(|factory| factory.name.to_string()).chain(of(kind)).collect();
        return Err(Error::NotFound(format!("{} has no preset '{name}' (it has: {})", kind.label(), known.join(", "))));
    };
    let path = file(kind, &own)?;
    let allow = |path: &Path| match roots {
        Some(roots) => roots.check(path, Access::Read).map(drop).map_err(|e| Error::BadParam(e.to_string())),
        None => Ok(()),
    };
    allow(&path)?;
    let unfit = |why: String| Error::Io(format!("{} is not a {} preset: {why}", path.display(), kind.label()));
    let saved: Saved = serde_json::from_slice(&crate::read_file(&path).map_err(io(&path))?).map_err(|e| unfit(e.to_string()))?;
    if saved.kind != kind {
        return Err(unfit(format!("it was saved from {}", saved.kind.label())));
    }
    let mut named = Plugin::new(kind);
    take_files(&mut named, &saved);
    named.files().try_for_each(|file| allow(Path::new(file)))?;
    plugin.reset();
    take_files(plugin, &saved);
    // By id: what the plugin no longer has is passed over, and `set` brings the rest into range.
    for (id, value) in &saved.params {
        plugin.set_by_id(id, *value);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// One test: the presets on disk are process-global state. It keeps to plugins whose presets
    /// no other test counts.
    #[test]
    fn presets_are_saved_listed_applied_renamed_and_deleted_and_old_files_still_load() {
        let mut s = Session::default();
        let run = |s: &mut Session, id: &str, p: Value| s.execute(id, &p);
        let pluck = folder().unwrap().join("pluck");
        let _ = std::fs::remove_dir_all(&pluck);
        changed();
        s.execute("channel.add", &json!({"kind": "pluck"})).unwrap();
        s.execute("channel.param", &json!({"param": "decay", "value": 0.33})).unwrap();
        let (revision, listed) = (s.revision, super::revision());

        let saved = run(&mut s, "preset.save", json!({"name": " My Harp "})).unwrap();
        assert_eq!(saved, json!({"kind": "pluck", "name": "My Harp", "replaced": false}));
        assert!(pluck.join("My Harp.json").is_file() && s.revision == revision && super::revision() > listed, "saving is no project edit");
        let all = run(&mut s, "preset.list", json!({"kind": "pluck"})).unwrap();
        assert_eq!(all.as_array().unwrap().last(), Some(&json!({"kind": "pluck", "name": "My Harp", "user": true})));
        assert_eq!(all[0]["user"], false);

        // Applied by name, whatever the case, over whatever the plugin was set to.
        s.execute("channel.param", &json!({"param": "decay", "value": 0.9})).unwrap();
        run(&mut s, "preset.apply", json!({"name": "my harp"})).unwrap();
        let decay = PluginKind::Pluck.param_index("decay").unwrap();
        assert_eq!(s.project.channels.last().unwrap().plugin.get(decay), 0.33);

        // Saving again replaces, and says so; an effect's goes by its slot.
        s.execute("channel.param", &json!({"param": "decay", "value": 0.5})).unwrap();
        assert_eq!(run(&mut s, "preset.save", json!({"name": "my harp"})).unwrap()["replaced"], true);
        assert_eq!(of(PluginKind::Pluck), ["my harp"]);
        s.execute("mixer.addEffect", &json!({"insert": 1, "kind": "tuner"})).unwrap();
        run(&mut s, "preset.save", json!({"insert": 1, "slot": 0, "name": "Baroque"})).unwrap();
        assert_eq!(find(PluginKind::Tuner, "baroque").as_deref(), Some("Baroque"));

        // A file from another version: out-of-range values are clamped, unknown parameters ignored,
        // missing ones left at their defaults.
        std::fs::write(pluck.join("Old.json"), br#"{"kind": "pluck", "params": {"decay": 99, "gone": 1, "damp": "x"}, "future": true}"#).unwrap();
        changed();
        let loaded = run(&mut s, "preset.apply", json!({"name": "Old"}));
        assert!(loaded.is_err(), "a value that is no number is no preset: {loaded:?}");
        std::fs::write(pluck.join("Old.json"), br#"{"kind": "pluck", "params": {"decay": 99, "gone": 1}, "future": true}"#).unwrap();
        run(&mut s, "preset.apply", json!({"name": "Old"})).unwrap();
        let plugin = &s.project.channels.last().unwrap().plugin;
        let d = &PluginKind::Pluck.params()[decay];
        assert_eq!((plugin.get(decay), plugin.params.len()), (d.max, PluginKind::Pluck.params().len()));
        for (name, text) in [("Torn", &b"{\"kind\": \"plu"[..]), ("Other", br#"{"kind": "tuner"}"#)] {
            std::fs::write(pluck.join(format!("{name}.json")), text).unwrap();
            changed();
            let before = s.project.clone();
            assert!(matches!(run(&mut s, "preset.apply", json!({"name": name})), Err(Error::Io(_))) && s.project == before, "{name}");
            run(&mut s, "preset.delete", json!({"kind": "pluck", "name": name})).unwrap();
        }

        // Renamed and deleted; names that are taken, are no file names or lead elsewhere are refused.
        run(&mut s, "preset.rename", json!({"kind": "pluck", "from": "OLD", "name": "Older"})).unwrap();
        assert_eq!(of(PluginKind::Pluck), ["my harp", "Older"]);
        assert!(run(&mut s, "preset.rename", json!({"kind": "pluck", "from": "Older", "name": "My Harp"})).is_err(), "taken");
        run(&mut s, "preset.rename", json!({"kind": "pluck", "from": "my harp", "name": "My Harp"})).unwrap();
        for bad in ["", "  ", "../escape", "a/b", "a\\b", "C:evil", ".hidden", "dot.", "nul", "COM1.x", "what?", &"x".repeat(MAX_NAME + 1), "Nylon"] {
            assert!(matches!(run(&mut s, "preset.save", json!({"name": bad})), Err(Error::BadParam(_))), "{bad:?} was taken for a name");
            assert!(run(&mut s, "preset.rename", json!({"kind": "pluck", "from": "Older", "name": bad})).is_err(), "{bad:?}");
            assert!(run(&mut s, "preset.delete", json!({"kind": "pluck", "name": bad})).is_err(), "{bad:?}");
        }
        assert!(!folder().unwrap().join("escape.json").exists() && !folder().unwrap().parent().unwrap().join("escape.json").exists());
        run(&mut s, "preset.delete", json!({"kind": "pluck", "name": "older"})).unwrap();
        run(&mut s, "preset.delete", json!({"kind": "tuner", "name": "Baroque"})).unwrap();
        assert_eq!((of(PluginKind::Pluck), of(PluginKind::Tuner)), (vec!["My Harp".to_string()], Vec::new()));
        for bad in [json!({"kind": "pluck", "name": "none"}), json!({"kind": "nope", "name": "My Harp"}), json!({"name": "My Harp"})] {
            assert!(run(&mut s, "preset.delete", bad.clone()).is_err(), "{bad}");
        }
        assert!(run(&mut s, "preset.save", json!({"name": "x", "channel": 99})).is_err() && run(&mut s, "preset.save", json!({})).is_err());

        // A sampler's preset brings its sample along; one without leaves the channel's own.
        s.execute("channel.add", &json!({"kind": "sampler", "sample": "kick.wav"})).unwrap();
        run(&mut s, "preset.save", json!({"name": "Kick"})).unwrap();
        s.execute("channel.sample", &json!({"path": "snare.wav"})).unwrap();
        run(&mut s, "preset.apply", json!({"name": "Kick"})).unwrap();
        assert_eq!(s.project.channels.last().unwrap().plugin.sample, "kick.wav");
        run(&mut s, "preset.delete", json!({"kind": "sampler", "name": "Kick"})).unwrap();
        run(&mut s, "preset.delete", json!({"kind": "pluck", "name": "My Harp"})).unwrap();

        // So does a kit's, pad by pad; a factory kit, which names no files, leaves the ones that are loaded.
        s.execute("channel.add", &json!({"kind": "drum-pads"})).unwrap();
        for (pad, path) in [(0, "kick.wav"), (4, "hat.wav")] {
            s.execute("pads.load", &json!({"pad": pad, "path": path})).unwrap();
        }
        s.execute("pads.set", &json!({"pad": 4, "tune": 3})).unwrap();
        run(&mut s, "preset.save", json!({"name": "My Kit"})).unwrap();
        s.execute("pads.load", &json!({"pad": 9, "path": "snare.wav"})).unwrap();
        s.execute("pads.clear", &json!({"pad": 4})).unwrap();
        let tune = 4 * loopcraft_project::drum_pads::STRIDE + loopcraft_project::drum_pads::TUNE;
        let kit = |s: &Session| (s.project.channels.last().unwrap().plugin.samples.clone(), s.project.channels.last().unwrap().plugin.get(tune));
        run(&mut s, "preset.apply", json!({"name": "Hats Choke"})).unwrap();
        assert_eq!(kit(&s).0.len(), 10, "{:?}", kit(&s));
        run(&mut s, "preset.apply", json!({"name": "my kit"})).unwrap();
        assert_eq!(kit(&s), (vec!["kick.wav".to_string(), String::new(), String::new(), String::new(), "hat.wav".into()], 3.0));
        run(&mut s, "preset.delete", json!({"kind": "drum-pads", "name": "My Kit"})).unwrap();
    }

    /// A take recorded from some inputs of a multi-input capture plays a region of its file: the
    /// sampler's `part`. A preset keeps it with the file, and a preset's file never plays through
    /// the region of the file it replaces.
    #[test]
    fn a_sampler_preset_keeps_the_take_region_with_its_file() {
        let mut s = Session::default();
        let run = |s: &mut Session, id: &str, p: Value| s.execute(id, &p).unwrap_or_else(|e| panic!("{id} {p}: {e}"));
        let dir = folder().unwrap().join("sampler");
        let _ = std::fs::remove_dir_all(&dir);
        changed();
        let plays = |s: &Session, channel: usize| {
            let plugin = &s.project.channels[channel].plugin;
            (plugin.sample.clone(), plugin.part)
        };
        // A take of input 3 of a four-input capture, and a sampler that plays a stereo kick.
        run(&mut s, "channel.add", json!({"kind": "sampler", "sample": "capture.wav", "name": "Take"}));
        let take = s.channel;
        s.edit().channels[take].plugin.part = Some((2, 1));
        run(&mut s, "channel.add", json!({"kind": "sampler", "sample": "kick.wav", "name": "Kick"}));
        let kick = s.channel;
        run(&mut s, "preset.save", json!({"channel": kick, "name": "My Kick"}));
        run(&mut s, "preset.save", json!({"channel": take, "name": "My Take"}));

        // The kick's preset on the take: the whole kick plays, not its third channel (which it has not).
        run(&mut s, "preset.apply", json!({"channel": take, "name": "my kick"}));
        assert_eq!(plays(&s, take), ("kick.wav".to_string(), None));
        run(&mut s, "edit.undo", json!({}));
        assert_eq!(plays(&s, take), ("capture.wav".to_string(), Some((2, 1))));

        // The take's preset plays the take's input, on another channel and on a new one.
        run(&mut s, "preset.apply", json!({"channel": kick, "name": "My Take"}));
        assert_eq!(plays(&s, kick), ("capture.wav".to_string(), Some((2, 1))));
        run(&mut s, "channel.add", json!({"kind": "sampler", "preset": "My Take"}));
        assert_eq!(plays(&s, s.channel), ("capture.wav".to_string(), Some((2, 1))));
        // A file given with the preset is that file, played as it comes.
        run(&mut s, "channel.add", json!({"kind": "sampler", "preset": "My Take", "sample": "snare.wav"}));
        assert_eq!(plays(&s, s.channel), ("snare.wav".to_string(), None));

        // A factory preset, which names no file, leaves the file and its region.
        let factory = presets::of(PluginKind::Sampler).next().unwrap().name;
        run(&mut s, "preset.apply", json!({"channel": take, "name": factory}));
        assert_eq!(plays(&s, take), ("capture.wav".to_string(), Some((2, 1))));
        for name in ["My Kick", "My Take"] {
            run(&mut s, "preset.delete", json!({"kind": "sampler", "name": name}));
        }
    }
}
