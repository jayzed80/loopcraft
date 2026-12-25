//! Channel states: a channel's sound (its instrument, note settings, level, pan, pitch, name and
//! colour) written to a `.loopchan` file and read back into any channel of any project, as the
//! mixer's `.loopmix` files do for a mixer track. The file is the channel as a project stores it.

use loopcraft_project::{Channel, Project, Target};
use serde_json::{Value, json};

use crate::commands::{Command, cmd, index, missing, no_history, path_of};
use crate::{Error, Result, Session};

/// File extension of a channel state (JSON inside).
pub const CHANNEL_STATE_EXTENSION: &str = "loopchan";

pub const COMMANDS: &[Command] = &[
    no_history(cmd(
        "channel.saveState",
        "Save channel state…",
        "",
        "",
        "channel?, path (.loopchan: instrument, note settings, level, pan, pitch, name and colour)",
        save_state,
    )),
    cmd("channel.loadState", "Load channel state…", "", "", "channel?, path (.loopchan; the channel keeps its notes, routing, group and layer)", load_state),
];

/// Gives `dst` the sound of `src`. `dst` stays the channel it is: its id (and so its notes), its
/// mixer track, mute, solo, rack group, the keyboard it receives notes from and the channels
/// layered under it. An installed plugin is loaded anew, in the state `src` has.
fn adopt(dst: &mut Channel, src: Channel) {
    let layer = std::mem::take(&mut dst.settings.layer);
    *dst = Channel { id: dst.id, insert: dst.insert, muted: dst.muted, solo: dst.solo, group: std::mem::take(&mut dst.group), input: dst.input.take(), ..src };
    dst.settings.layer = layer;
    if let Some(hosted) = &mut dst.plugin.hosted {
        hosted.uid = 0;
    }
}

fn save_state(s: &mut Session, p: &Value) -> Result<Value> {
    let mut path = path_of(p)?.to_string();
    if std::path::Path::new(&path).extension().is_none() {
        path = format!("{path}.{CHANNEL_STATE_EXTENSION}");
    }
    let i = index(p, "channel", s.channel)?;
    let mut state = Channel::default();
    let mut src = s.project.channels.get(i).ok_or_else(|| missing("channel", i))?.clone();
    crate::hosting::copied(s, &mut src.plugin);
    adopt(&mut state, src);
    let json = serde_json::to_vec_pretty(&state).map_err(|e| Error::Io(e.to_string()))?;
    // Atomic: a failed save never truncates the file that was there.
    craft_atomic::atomic_write(std::path::Path::new(&path), &json).map_err(|e| Error::Io(format!("{path}: {e}")))?;
    Ok(json!({"path": path}))
}

fn load_state(s: &mut Session, p: &Value) -> Result<Value> {
    let path = path_of(p)?;
    let not_a_state = |why: String| Error::Io(format!("{path} is not a channel state: {why}"));
    let bytes = crate::read_file(path).map_err(|e| Error::Io(format!("{path}: {e}")))?;
    let json: Value = serde_json::from_slice(&bytes).map_err(|e| not_a_state(e.to_string()))?;
    // Every field has a default, so any JSON object would load: a state is known by its instrument.
    if !json.get("plugin").is_some_and(Value::is_object) {
        return Err(not_a_state("it names no instrument".into()));
    }
    let state: Channel = serde_json::from_value(json).map_err(|e| not_a_state(e.to_string()))?;
    if !state.plugin.kind.is_generator() {
        return Err(not_a_state(format!("{} is an effect", state.plugin.kind.label())));
    }
    // The file is held to what a project keeps true of its channels, by the project's own rules.
    let mut scratch = Project { channels: vec![state], ..Project::default() };
    scratch.sanitise();
    let state = scratch.channels.pop().ok_or_else(|| not_a_state("it holds no channel".into()))?;
    let i = index(p, "channel", s.channel)?;
    let channel = s.edit().channels.get_mut(i).ok_or_else(|| missing("channel", i))?;
    let (id, was, kind) = (channel.id, channel.plugin.kind, state.plugin.kind);
    let installed = |plugin: &loopcraft_project::Plugin| plugin.hosted.as_deref().map(|h| (h.format, h.path.clone(), h.id.clone()));
    let same_installed = installed(&channel.plugin) == installed(&state.plugin);
    adopt(channel, state);
    if was != kind || !same_installed {
        // What drove a parameter of the instrument that was there has nothing to drive; the
        // parameters of an installed plugin are that plugin's own.
        crate::routing::retarget(s, |target| match target {
            Target::ChannelParam { channel, .. } => was == kind || *channel != id,
            Target::ChannelPluginParam { channel, .. } => same_installed || *channel != id,
            _ => true,
        });
    }
    Ok(json!({"kind": kind.id(), "warnings": s.load_samples()}))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_channel_state_round_trips_and_a_wild_or_foreign_file_does_no_harm() {
        let dir = std::env::temp_dir().join(format!("loopcraft-chanstate-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let mut s = Session::default();
        let run = |s: &mut Session, id: &str, p: Value| s.execute(id, &p).unwrap();
        run(&mut s, "channel.add", json!({"kind": "pluck", "name": "Harp"}));
        let harp = s.channel;
        run(&mut s, "channel.set", json!({"volume": 0.4, "pan": -0.5, "color": "#102030", "insert": 2}));
        run(&mut s, "channel.param", json!({"param": "decay", "value": 0.33}));
        run(&mut s, "channel.settings", json!({"echoes": 3}));
        let first = s.project.channels[0].id;
        run(&mut s, "automation.add", json!({"target": {"type": "channel-param", "channel": first, "param": 0}}));
        let (revision, undo) = (s.revision, s.history().0.len());
        let saved = run(&mut s, "channel.saveState", json!({"path": dir.join("harp").to_str().unwrap()}));
        let path = saved["path"].as_str().unwrap().to_string();
        assert!(path.ends_with("harp.loopchan") && s.revision == revision, "saving changes nothing in the project");

        // Into the first channel: it sounds like the harp, and is still itself.
        run(&mut s, "note.add", json!({"channel": 0, "start": 0, "key": 60}));
        let before = s.project.channels[0].clone();
        assert_eq!(run(&mut s, "channel.loadState", json!({"channel": 0, "path": path}))["kind"], "pluck");
        let (now, src) = (&s.project.channels[0], &s.project.channels[harp]);
        assert_eq!((&now.plugin, &now.settings, now.volume, now.pan, &now.name, now.color), (&src.plugin, &src.settings, 0.4, -0.5, &src.name, [16, 32, 48]));
        assert_eq!((now.id, now.insert, now.muted, &now.group), (before.id, before.insert, before.muted, &before.group));
        assert_eq!(s.project.patterns[0].notes[&now.id].len(), 1, "its notes stay");
        assert!(s.project.automation.is_empty(), "what drove the old instrument's parameter went with it");
        assert_eq!(s.history().0.len(), undo + 2);
        run(&mut s, "edit.undo", json!({}));
        assert_eq!((&s.project.channels[0], s.project.automation.len()), (&before, 1));

        // Numbers out of range are brought into it; ids, routing and layers of another project are not taken.
        let wild = dir.join("wild.loopchan");
        std::fs::write(
            &wild,
            r#"{"id": 77, "insert": 999, "volume": 1e9, "pan": -40, "settings": {"layer": [1, 2]}, "plugin": {"kind": "pluck", "params": [1e9]}}"#,
        )
        .unwrap();
        run(&mut s, "channel.loadState", json!({"channel": 0, "path": wild.to_str().unwrap()}));
        let now = &s.project.channels[0];
        assert_eq!((now.id, now.insert, now.volume, now.pan, now.settings.layer.len()), (before.id, before.insert, 1.0, -1.0, 0));
        assert_eq!(now.plugin.get(0), loopcraft_project::PluginKind::Pluck.params()[0].max);

        let kept = s.project.clone();
        for (name, text) in [
            ("project.loopchan", r#"{"tempo": 120, "channels": []}"#),
            ("list.loopchan", "[1, 2]"),
            ("torn.loopchan", r#"{"plugin": {"ki"#),
            ("effect.loopchan", r#"{"plugin": {"kind": "reverb"}}"#),
        ] {
            std::fs::write(dir.join(name), text).unwrap();
            let loaded = s.execute("channel.loadState", &json!({"path": dir.join(name).to_str().unwrap()}));
            assert!(matches!(&loaded, Err(Error::Io(why)) if why.contains("not a channel state")) && s.project == kept, "{name}: {loaded:?}");
        }
        assert!(s.execute("channel.loadState", &json!({"path": dir.join("none.loopchan").to_str().unwrap()})).is_err());
        assert!(s.execute("channel.loadState", &json!({})).is_err() && s.execute("channel.saveState", &json!({"channel": 999, "path": path})).is_err());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_channel_state_leaves_the_keyboard_binding_where_it_is() {
        let dir = std::env::temp_dir().join(format!("loopcraft-chanstate-input-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let mut s = Session::default();
        let run = |s: &mut Session, id: &str, p: Value| s.execute(id, &p).unwrap();
        run(&mut s, "channel.input", json!({"channel": 0, "port": "Keys A", "midiChannel": 1}));
        run(&mut s, "channel.input", json!({"channel": 2, "port": "Pads B"}));
        let (kick, clap) = (dir.join("kick.loopchan"), dir.join("clap.loopchan"));
        run(&mut s, "channel.saveState", json!({"channel": 0, "path": kick.to_str().unwrap()}));
        run(&mut s, "channel.saveState", json!({"channel": 1, "path": clap.to_str().unwrap()}));
        assert!(!std::fs::read_to_string(&kick).unwrap().contains("\"input\""), "the binding is the project's, not the file's");

        let pads = s.project.channels[2].input.clone();
        assert!(pads.is_some());
        run(&mut s, "channel.loadState", json!({"channel": 1, "path": kick.to_str().unwrap()}));
        run(&mut s, "channel.loadState", json!({"channel": 2, "path": clap.to_str().unwrap()}));
        assert_eq!((&s.project.channels[1].input, &s.project.channels[2].input), (&None, &pads));

        // A file written before the binding was left out still loads, and the channel keeps its own.
        let old = dir.join("old.loopchan");
        std::fs::write(&old, r#"{"plugin": {"kind": "pluck"}, "input": {"port": "Keys A", "channel": 0}}"#).unwrap();
        run(&mut s, "channel.loadState", json!({"channel": 1, "path": old.to_str().unwrap()}));
        run(&mut s, "channel.loadState", json!({"channel": 2, "path": old.to_str().unwrap()}));
        assert_eq!((&s.project.channels[1].input, &s.project.channels[2].input), (&None, &pads));
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
