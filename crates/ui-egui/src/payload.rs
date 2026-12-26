//! What is dragged out of the browser, and what letting go of it does where.

use std::path::Path;

use loopcraft_project::{PluginKind, Project};
use serde_json::{Value, json};

use crate::LoopcraftApp;

/// What is dragged out of the browser (what a drop of each does where is in the impl below).
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum DragPayload {
    /// A file on disk: its path and kind.
    File(String, String),
    /// An instrument or an effect from the plugin database.
    Plugin(PluginKind),
    /// A preset of a plugin kind, by name.
    Preset(PluginKind, String),
    /// A pattern of the project, by index.
    Pattern(usize),
    /// An automation clip of the project, by index.
    Automation(usize),
}

/// The `channel.add` parameters of a channel that plays the file at `path`: a sampler for audio,
/// the SoundFont player for a SoundFont, named after the file.
pub(crate) fn channel_for(path: &str, kind: &str) -> Value {
    let plugin = if kind == "soundfont" { PluginKind::SoundFont } else { PluginKind::Sampler };
    json!({"kind": plugin.id(), "sample": path, "name": Path::new(path).file_stem().and_then(|stem| stem.to_str())})
}

/// Takes the file at `path` into the project by its kind: a project opens, a MIDI file opens its
/// import dialog, a SoundFont gets a player channel and audio a sampler. `kind` is
/// `library::kind_of`'s, for a file opened in the browser or dropped on the window.
pub(crate) fn open_file(app: &mut LoopcraftApp, path: &str, kind: &str) {
    let (command, params) = match kind {
        // Opening replaces the project: unsaved work is asked about first, as File ▸ Open does.
        "project" => return app.invoke_with("file.open", json!({"path": path})),
        "midi" => return app.invoke_with("file.importMidi", json!({"path": path})),
        "soundfont" => ("channel.add", channel_for(path, kind)),
        _ => ("file.importSample", json!({"path": path})),
    };
    app.exec(command, params);
}

/// What letting go of a drag does, by where: the command and its parameters, or nothing.
impl DragPayload {
    /// The import of a MIDI file dropped where it adds channels (the rack, the playlist): the
    /// project keeps its tempo. Nothing for anything else.
    fn midi(&self, place: Value) -> Option<(&'static str, Value)> {
        let DragPayload::File(path, kind) = self else { return None };
        let mut params = place;
        (params["path"], params["mode"], params["tempo"]) = (json!(path), json!("appendChannels"), json!(false));
        (kind == "midi").then_some(("file.importMidi", params))
    }

    /// On the piano roll showing `pattern` for `channel`, at `tick`: a MIDI file's notes go in
    /// from there (a file of several tracks opens the import dialog set to that, to choose one or
    /// all), and so do the notes a pattern holds for the channel. A pattern with none is nothing
    /// to it.
    pub(crate) fn on_piano(&self, project: &Project, channel: usize, pattern: usize, tick: u32) -> Option<(&'static str, Value)> {
        match self {
            // The channel goes by its id too, so that the dialog keeps to it while the rack changes.
            DragPayload::File(path, kind) if kind == "midi" => {
                let id = project.channels.get(channel)?.id;
                let params =
                    json!({"path": path, "mode": "intoPattern", "channel": channel, "channel_id": id, "pattern": pattern, "tick": tick, "choose": true});
                Some(("view.midiImport", params))
            }
            DragPayload::Pattern(from) => {
                let id = project.channels.get(channel)?.id;
                let holds = project.patterns.get(*from)?.notes.get(&id).is_some_and(|notes| !notes.is_empty());
                holds.then(|| ("note.pastePattern", json!({"from": from, "channel": channel, "pattern": pattern, "start": tick})))
            }
            _ => None,
        }
    }

    /// Whether this is a file a channel playing a `kind` instrument can load in place of its own.
    /// A preset of that instrument's kind counts too: it replaces the channel's sound.
    pub(crate) fn loads_into(&self, kind: PluginKind) -> bool {
        match self {
            DragPayload::File(_, file) => kind.plays_files() && file != "midi" && (file == "soundfont") == (kind == PluginKind::SoundFont),
            DragPayload::Preset(preset, _) => *preset == kind,
            _ => false,
        }
    }

    /// On the channel rack: a file goes into the channel `over` (one that [`Self::loads_into`]
    /// it: a kit takes it on its first free pad), else it or an instrument becomes a new channel in
    /// row `at`. A MIDI file becomes a channel for each of its tracks, with their pattern and clip.
    /// An instrument's preset loads into the channel `over`, else it becomes a new channel in row
    /// `at` with the preset loaded.
    pub(crate) fn on_rack(&self, over: Option<usize>, at: usize) -> Option<(&'static str, Value)> {
        if let Some(import) = self.midi(json!({})) {
            return Some(import);
        }
        let mut added = match (self, over) {
            (DragPayload::File(path, _), Some(channel)) => return Some(("channel.sample", json!({"channel": channel, "path": path}))),
            (DragPayload::Preset(kind, name), Some(channel)) if kind.is_generator() => {
                return Some(("preset.apply", json!({"channel": channel, "name": name})));
            }
            (DragPayload::Preset(kind, name), None) if kind.is_generator() => json!({"kind": kind.id(), "preset": name}),
            (DragPayload::File(path, kind), None) => channel_for(path, kind),
            (DragPayload::Plugin(kind), _) if kind.is_generator() => json!({"kind": kind.id()}),
            _ => return None,
        };
        added["at"] = json!(at);
        Some(("channel.add", added))
    }

    /// On pad `pad` of the Drum Pads kit on `channel`: a file the kit can play becomes the pad's.
    pub(crate) fn on_pad(&self, channel: usize, pad: usize) -> Option<(&'static str, Value)> {
        match self {
            DragPayload::File(path, _) if self.loads_into(PluginKind::DrumPads) => Some(("pads.load", json!({"channel": channel, "pad": pad, "path": path}))),
            _ => None,
        }
    }

    /// On the playlist grid: an audio file becomes a channel and its clip, a pattern or an
    /// automation clip a clip of it, a MIDI file channels and the clips of its patterns from there on.
    pub(crate) fn on_playlist(&self, track: usize, tick: u32) -> Option<(&'static str, Value)> {
        match self {
            DragPayload::File(_, kind) if kind == "midi" => self.midi(json!({"tick": tick, "track": track})),
            DragPayload::File(path, kind) if kind == "audio" => Some(("record.import", json!({"path": path, "tick": tick, "track": track}))),
            DragPayload::Pattern(pattern) => Some(("playlist.addClip", json!({"pattern": pattern, "track": track, "start": tick}))),
            DragPayload::Automation(automation) => Some(("playlist.addClip", json!({"automation": automation, "track": track, "start": tick}))),
            _ => None,
        }
    }

    /// On a mixer track: an effect joins its chain, and so does an effect's preset, with the preset loaded.
    pub(crate) fn on_mixer(&self, insert: usize) -> Option<(&'static str, Value)> {
        match self {
            DragPayload::Preset(kind, name) if !kind.is_generator() => Some(("mixer.addEffect", json!({"insert": insert, "kind": kind.id(), "preset": name}))),
            DragPayload::Plugin(kind) if !kind.is_generator() => Some(("mixer.addEffect", json!({"insert": insert, "kind": kind.id()}))),
            _ => None,
        }
    }
}
