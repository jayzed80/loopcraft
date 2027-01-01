//! What an installed plugin's own editor changed is unsaved work, and the recovery copy has it. Its own process: the plugin loader and the data folder are set once for the process.

use std::sync::atomic::{AtomicU8, Ordering};

use loopcraft_audio::hosted::{self, Loader, Note, Transport};
use loopcraft_engine::{Session, autosave};
use loopcraft_project::{Hosted, Plugin, Project};
use serde_json::{Value, json};

/// What the plugin's editor is set to: the whole of its state.
static KNOB: AtomicU8 = AtomicU8::new(1);
/// As [`KNOB`], of another plugin: 0 for the state it was loaded with.
static OTHER_KNOB: AtomicU8 = AtomicU8::new(0);

/// Where [`KNOB`] is stuck: the plugin fails to give its state.
const STUCK: u8 = u8::MAX;

struct Synth;

/// The plugin with the other knob, and the state it was loaded with.
struct Other(Vec<u8>);

impl hosted::Plugin for Other {
    fn process(&mut self, _: &[Note], _: &Transport, _: &mut [f32], _: &mut [f32]) {}
    fn save(&mut self) -> Option<Vec<u8>> {
        Some(match OTHER_KNOB.load(Ordering::Relaxed) {
            0 => self.0.clone(),
            turned => vec![turned],
        })
    }
}

impl hosted::Plugin for Synth {
    fn process(&mut self, _: &[Note], _: &Transport, _: &mut [f32], _: &mut [f32]) {}
    fn save(&mut self) -> Option<Vec<u8>> {
        Some(KNOB.load(Ordering::Relaxed)).filter(|knob| *knob != STUCK).map(|knob| vec![knob])
    }
    fn failed(&self) -> bool {
        KNOB.load(Ordering::Relaxed) == STUCK
    }
}

struct Loads;

impl Loader for Loads {
    fn load(&self, plugin: &Hosted, state: &[u8], _: f32, _: usize) -> Result<Box<dyn hosted::Plugin>, String> {
        Ok(if plugin.id == "other" { Box::new(Other(state.to_vec())) } else { Box::new(Synth) })
    }
}

#[test]
fn what_a_plugins_own_editor_changed_is_unsaved_work_and_in_the_recovery_copy() {
    let root = std::env::temp_dir().join(format!("loopcraft-recovery-plugin-state-{}", std::process::id()));
    std::fs::create_dir_all(&root).unwrap();
    autosave::set_data_dir(root.clone());
    hosted::set_loader(Box::new(Loads));

    let mut project = Project::default();
    project.channels[0].plugin = Plugin::of_hosted(Hosted { id: "synth".into(), name: "Synth".into(), ..Hosted::default() }, true);
    let mut s = Session::new(project);
    load(&mut s);
    let kept = || autosave::recovery().unwrap().hosted().next().map(Hosted::state_bytes);

    let saved = root.join("saved.loopproj");
    let path = json!({"path": saved.to_str().unwrap()});
    s.execute("file.save", &path).unwrap();
    assert!(!s.dirty && s.history().0.is_empty(), "the save took in the state, and is no edit");

    // Automation moves a plugin's state while the song only plays: no work of the user's.
    KNOB.store(2, Ordering::Relaxed);
    s.take_in_plugin_edits();
    assert!(!s.dirty && !s.autosave().unwrap() && autosave::recovery().is_none());
    // What its own editor changes is, though nothing else is unsaved.
    s.plugin_editor_shown(uid(&s, 0));
    assert_eq!(s.project.hosted().next().map(Hosted::state_bytes), Some(vec![2]));
    s.take_in_plugin_edits();
    assert!(!s.dirty, "shown, and nothing changed in it");
    KNOB.store(3, Ordering::Relaxed);
    let revision = s.revision;
    s.take_in_plugin_edits();
    assert!(s.dirty && s.revision > revision && s.autosave().unwrap());
    assert_eq!(kept(), Some(vec![3]));

    // With other work unsaved too, the copy of before is behind.
    s.execute("file.save", &path).unwrap();
    assert!(!s.dirty && autosave::recovery().is_none());
    s.execute("transport.tempo", &json!({"bpm": 99})).unwrap();
    assert!(s.autosave().unwrap());
    KNOB.store(4, Ordering::Relaxed);
    assert!(!s.autosave().unwrap(), "no command changed the project");
    assert_eq!(kept(), Some(vec![3]));
    s.take_in_plugin_edits();
    assert!(s.autosave().unwrap());
    assert_eq!(kept(), Some(vec![4]));
    s.take_in_plugin_edits();
    assert!(!s.autosave().unwrap(), "nothing changed since");
    // The timed copy after a command takes such a change in too: it is still to count as one.
    s.execute("transport.tempo", &json!({"bpm": 96})).unwrap();
    KNOB.store(10, Ordering::Relaxed);
    let revision = s.revision;
    assert!(s.autosave().unwrap() && s.revision == revision);
    assert_eq!(kept(), Some(vec![10]));
    s.take_in_plugin_edits();
    assert!(s.revision > revision);
    let revision = s.revision;
    s.take_in_plugin_edits();
    assert!(s.revision == revision, "counted once");

    // Opened again, the song loads a plugin of its own, whose editor was not shown.
    s.execute("file.save", &path).unwrap();
    s.execute("file.open", &path).unwrap();
    load(&mut s);
    KNOB.store(5, Ordering::Relaxed);
    s.take_in_plugin_edits();
    assert!(!s.dirty, "not shown since");
    s.plugin_editor_shown(uid(&s, 0));
    KNOB.store(9, Ordering::Relaxed);
    s.take_in_plugin_edits();
    assert!(s.dirty, "changed in the editor shown now");
    a_second_editor_shown_loses_no_edit_of_the_first(&mut s, &path);
    settings_a_plugin_fails_to_give_are_unsaved_work_once(&mut s, &path);
    recovered_settings_play_though_the_saved_song_is_open(&mut s, &root);
    let _ = std::fs::remove_dir_all(&root);
}

/// The uid the session gave the open project's plugin at `i`.
fn uid(s: &Session, i: usize) -> u64 {
    s.project.hosted().nth(i).unwrap().uid
}

/// Waits until the plugins of the open project are loaded.
fn load(s: &mut Session) {
    let uids: Vec<u64> = s.project.hosted().map(|h| h.uid).collect();
    let loaded = (0..500).any(|_| {
        std::thread::sleep(std::time::Duration::from_millis(10));
        s.with_renderer(|r| uids.iter().all(|uid| r.hosts().get(*uid).is_some()))
    });
    assert!(loaded, "the plugins load");
}

fn with_other() -> Plugin {
    Plugin::of_hosted(Hosted { id: "other".into(), name: "Other".into(), ..Hosted::default() }, true)
}

fn a_second_editor_shown_loses_no_edit_of_the_first(s: &mut Session, path: &Value) {
    let mut project = (*s.project).clone();
    project.channels[1].plugin = with_other();
    *s = Session::new(project);
    load(s);
    s.execute("file.save", path).unwrap();
    s.plugin_editor_shown(uid(s, 0));
    KNOB.store(6, Ordering::Relaxed);
    let revision = s.revision;
    s.plugin_editor_shown(uid(s, 1));
    assert!(s.dirty && s.autosave().unwrap(), "the first plugin's edit is unsaved work");
    KNOB.store(7, Ordering::Relaxed);
    s.execute("transport.tempo", &json!({"bpm": 98})).unwrap();
    assert!(s.autosave().unwrap());
    assert_eq!(s.revision, revision + 1, "of the tempo: a drag under way goes by it");
    // A save takes both in, and nothing is unsaved.
    s.execute("file.save", path).unwrap();
    s.take_in_plugin_edits();
    assert!(!s.dirty && autosave::recovery().is_none());
}

/// Both plugins are loaded, and saved with their editors shown.
fn settings_a_plugin_fails_to_give_are_unsaved_work_once(s: &mut Session, path: &Value) {
    KNOB.store(STUCK, Ordering::Relaxed);
    let revision = s.revision;
    let warnings = s.take_in_plugin_edits();
    assert!(warnings.len() == 1 && warnings[0].starts_with("Synth: it failed to give"), "{warnings:?}");
    assert!(s.dirty && s.revision == revision + 1);
    s.take_in_plugin_edits();
    assert_eq!(s.revision, revision + 1, "an answer to the question is still about the same work");
    let saved = s.execute("file.save", path).unwrap();
    assert!(saved["warnings"][0].as_str().unwrap().starts_with("Synth: it failed to give"), "{saved}");
    assert!(!s.dirty);
    assert_eq!(s.take_in_plugin_edits().len(), 1);
    assert!(!s.dirty, "the save said it");
    // Another editor shown finds it out too.
    s.plugin_editor_shown(uid(s, 0));
    s.plugin_editor_shown(uid(s, 1));
    s.execute("transport.tempo", &json!({"bpm": 97})).unwrap();
    assert!(s.autosave().unwrap());
    s.execute("file.save", path).unwrap();
    // Once it gave its settings, the next time it fails counts again.
    KNOB.store(8, Ordering::Relaxed);
    s.take_in_plugin_edits();
    assert!(s.dirty);
    s.execute("file.save", path).unwrap();
    KNOB.store(STUCK, Ordering::Relaxed);
    s.take_in_plugin_edits();
    assert!(s.dirty);
    KNOB.store(8, Ordering::Relaxed);
    s.execute("file.save", path).unwrap();
}

/// As at a start that opens the last project first, and then offers the unsaved work on it.
fn recovered_settings_play_though_the_saved_song_is_open(s: &mut Session, root: &std::path::Path) {
    let mut project = Project::default();
    project.channels[0].plugin = with_other();
    let path = json!({"path": root.join("song.loopproj").to_str().unwrap()});
    *s = Session::new(project);
    load(s);
    OTHER_KNOB.store(2, Ordering::Relaxed);
    s.execute("file.save", &path).unwrap();
    s.plugin_editor_shown(uid(s, 0));
    OTHER_KNOB.store(3, Ordering::Relaxed);
    s.take_in_plugin_edits();
    assert!(s.autosave().unwrap());
    // The session crashes, and each plugin loaded from here on has what it was loaded with.
    OTHER_KNOB.store(0, Ordering::Relaxed);
    *s = Session::default();
    s.execute("file.open", &path).unwrap();
    load(s);
    let state = |s: &Session| s.project.hosted().next().map(Hosted::state_bytes);
    assert_eq!(state(s), Some(vec![2]));
    assert!(s.offer_recovery().is_some());
    s.execute("file.recover", &json!({})).unwrap();
    load(s);
    s.execute("transport.tempo", &json!({"bpm": 99})).unwrap();
    assert!(s.autosave().unwrap());
    assert_eq!(state(s), Some(vec![3]), "the plugin plays what was recovered");
    s.execute("file.save", &path).unwrap();
    assert_eq!(state(s), Some(vec![3]));
}
