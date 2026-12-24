//! An installed plugin plays the settings of the project (or the state file) that was opened, and
//! Save keeps those: not the ones of the project open before it. Its own process: the plugin
//! loader is set once for the process.

use std::path::PathBuf;
use std::sync::Arc;

use loopcraft_audio::hosted::{self, Change, Loader, Note, Transport};
use loopcraft_engine::hosting::{self, Found};
use loopcraft_engine::{Session, autosave};
use loopcraft_project::{EffectSlot, Hosted, Plugin, Project};
use serde_json::{Value, json};

/// A plugin whose whole state is the bytes it was loaded with, or the one [`turn`] gave it.
struct Knob(Vec<u8>);

impl hosted::Plugin for Knob {
    fn process(&mut self, _: &[Note], _: &Transport, _: &mut [f32], _: &mut [f32]) {}
    fn save(&mut self) -> Option<Vec<u8>> {
        Some(self.0.clone())
    }
    fn automate(&mut self, changes: &[Change]) {
        self.0 = changes.iter().map(|change| change.id as u8).collect();
    }
}

struct Loads;

impl Loader for Loads {
    fn load(&self, _: &Hosted, state: &[u8], _: f32, _: usize) -> Result<Box<dyn hosted::Plugin>, String> {
        Ok(Box::new(Knob(state.to_vec())))
    }
}

/// A folder of the test's own, its plugins named by it: the tests share the process's live copies.
fn folder(name: &str) -> PathBuf {
    hosted::set_loader(Box::new(Loads));
    let root = std::env::temp_dir().join(format!("loopcraft-project-plugin-state-{}", std::process::id()));
    autosave::set_data_dir(root.join("data"));
    let dir = root.join(name);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// A project with an installed instrument on its first channel and an effect on its master, both
/// kept with the settings `state`.
fn project(test: &str, state: &[u8]) -> Project {
    let plugin = |id: &str, uid| {
        let mut hosted = Hosted { id: format!("{test}-{id}"), name: id.into(), uid, ..Hosted::default() };
        hosted.set_state(state);
        hosted
    };
    let mut project = Project::default();
    project.channels[0].plugin = Plugin::of_hosted(plugin("synth", 1), true);
    project.mixer[0].effects.push(EffectSlot { plugin: Plugin::of_hosted(plugin("verb", 2), false), ..EffectSlot::default() });
    project
}

fn run(s: &mut Session, id: &str, p: Value) -> Value {
    s.execute(id, &p).unwrap_or_else(|e| panic!("{id} {p}: {e}"))
}

/// The running copies of the project's plugins, once they are loaded.
fn running(s: &Session) -> Vec<hosted::Shared> {
    for _ in 0..1000 {
        let hosts = s.with_renderer(|r| r.hosts());
        if hosts.fits(&s.project, hosts.rate()) {
            return s.project.hosted().filter_map(|h| hosts.get(h.uid).cloned()).collect();
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    panic!("the plugins load");
}

/// What each of the project's plugins plays with.
fn heard(s: &Session) -> Vec<Vec<u8>> {
    running(s).iter().map(|copy| copy.lock().unwrap().save().unwrap()).collect()
}

/// Turns every plugin to `state` in its own editor.
fn turn(s: &Session, state: &[u8]) {
    let changes: Vec<Change> = state.iter().map(|b| Change { id: u32::from(*b), at: 0, value: 0.0 }).collect();
    running(s).iter().for_each(|copy| copy.lock().unwrap().automate(&changes));
}

fn on_disk(path: &str) -> Vec<Vec<u8>> {
    let project: Project = serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
    project.hosted().map(Hosted::state_bytes).collect()
}

fn both(state: &[u8]) -> Vec<Vec<u8>> {
    vec![state.to_vec(); 2]
}

#[test]
fn a_project_opened_after_another_plays_and_saves_its_own_plugin_settings() {
    let dir = folder("open");
    let file = |name: &str, state: &[u8]| {
        let path = dir.join(name).to_str().unwrap().to_string();
        std::fs::write(&path, serde_json::to_vec(&project("open", state)).unwrap()).unwrap();
        path
    };
    let (a, b) = (file("a.loopproj", b"a"), file("b.loopproj", b"b"));
    let mut s = Session::default();
    run(&mut s, "file.open", json!({"path": a}));
    assert_eq!(heard(&s), both(b"a"));
    turn(&s, b"turned");

    run(&mut s, "file.open", json!({"path": b}));
    // At once, while its plugins may still be loading, and once they are there.
    run(&mut s, "file.save", json!({}));
    assert_eq!(on_disk(&b), both(b"b"), "saved as soon as it is open");
    assert_eq!(heard(&s), both(b"b"));
    run(&mut s, "file.save", json!({}));
    assert_eq!(on_disk(&b), both(b"b"), "saved once its plugins play");

    // Reverted: opened again from its file, without what was turned since.
    turn(&s, b"turned");
    run(&mut s, "file.open", json!({"path": b}));
    assert_eq!(heard(&s), both(b"b"), "as the file has it");

    // By way of a project without plugins, before what it replaced is let go of.
    turn(&s, b"turned");
    run(&mut s, "file.new", json!({}));
    run(&mut s, "file.open", json!({"path": a}));
    assert_eq!(heard(&s), both(b"a"));
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn undo_and_redo_keep_the_running_plugins_and_what_was_turned() {
    folder("undo");
    let mut s = Session::new(project("undo", b"kept"));
    let before = running(&s);
    run(&mut s, "transport.tempo", json!({"bpm": 99}));
    turn(&s, b"turned");
    for step in ["edit.undo", "edit.redo"] {
        run(&mut s, step, json!({}));
        let now = running(&s);
        assert!(before.len() == 2 && now.iter().zip(&before).all(|(now, before)| Arc::ptr_eq(now, before)), "{step} loads nothing again");
    }
    assert_eq!(heard(&s), both(b"turned"));
}

#[test]
fn a_plugin_added_in_place_of_a_deleted_one_is_not_taken_for_it() {
    folder("again");
    let mut s = Session::new(project("again", b"kept"));
    turn(&s, b"turned");
    let deleted = s.project.mixer[0].effects[0].plugin.hosted.clone().unwrap();
    hosting::set_installed(vec![Found { id: deleted.id, name: deleted.name, ..Found::default() }]);
    run(&mut s, "mixer.removeEffect", json!({"insert": 0, "slot": 0}));
    let added = run(&mut s, "plugin.addInstalled", json!({"plugin": 0, "insert": 0}));
    assert_ne!(added["uid"], deleted.uid);
    assert_eq!(heard(&s), [b"turned".to_vec(), Vec::new()], "at its defaults");
}

#[test]
fn a_state_file_loaded_where_it_was_saved_brings_its_plugin_settings_back() {
    let dir = folder("state");
    let mut s = Session::new(project("state", b"kept"));
    running(&s);
    let path = |name: &str| dir.join(name).to_str().unwrap().to_string();
    let (channel, mixer) = (json!({"channel": 0, "path": path("synth.loopchan")}), json!({"insert": 0, "path": path("verb.loopmix")}));
    run(&mut s, "channel.saveState", channel.clone());
    run(&mut s, "mixer.saveState", mixer.clone());
    turn(&s, b"turned");
    run(&mut s, "channel.loadState", channel.clone());
    assert_eq!(heard(&s), [b"kept".to_vec(), b"turned".to_vec()], "the channel's, and the effect plays on");
    run(&mut s, "mixer.loadState", mixer);
    assert_eq!(heard(&s), both(b"kept"));

    // Onto a channel before the one it was saved from, which plays on as it was turned.
    turn(&s, b"turned");
    run(&mut s, "channel.move", json!({"channel": 0, "to": 1}));
    run(&mut s, "channel.loadState", channel);
    assert_eq!(heard(&s), [b"kept".to_vec(), b"turned".to_vec(), b"turned".to_vec()]);
    std::fs::remove_dir_all(&dir).unwrap();
}
