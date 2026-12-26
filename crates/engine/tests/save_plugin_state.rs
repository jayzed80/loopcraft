//! Save keeps what an installed plugin's own editor changed since it loaded without making that an
//! edit: no undo step, the redo kept, the project saved. Its own process: the plugin loader is set
//! once for the process.

use loopcraft_audio::hosted::{self, Loader, Note, Transport};
use loopcraft_engine::Session;
use loopcraft_project::{Hosted, Plugin, Project};
use serde_json::json;
use std::sync::atomic::{AtomicBool, Ordering};

/// A plugin whose state, once changed in its editor, is `tweaked`, until it stops giving one.
struct Tweaked;

/// Whether the plugin has stopped giving its state.
static SILENT: AtomicBool = AtomicBool::new(false);

/// Whether the plugin has been asked for its state.
static ASKED: AtomicBool = AtomicBool::new(false);

impl hosted::Plugin for Tweaked {
    fn process(&mut self, _: &[Note], _: &Transport, _: &mut [f32], _: &mut [f32]) {}
    fn save(&mut self) -> Option<Vec<u8>> {
        ASKED.store(true, Ordering::SeqCst);
        (!SILENT.load(Ordering::SeqCst)).then(|| b"tweaked".to_vec())
    }
}

struct Loads;

impl Loader for Loads {
    fn load(&self, _: &Hosted, _: &[u8], _: f32, _: usize) -> Result<Box<dyn hosted::Plugin>, String> {
        Ok(Box::new(Tweaked))
    }
}

#[test]
fn saving_an_installed_plugins_changed_state_is_no_edit() {
    let dir = std::env::temp_dir().join(format!("loopcraft-save-plugin-state-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    hosted::set_loader(Box::new(Loads));

    let mut project = Project::default();
    project.channels[0].plugin = Plugin::of_hosted(Hosted { id: "synth".into(), name: "Synth".into(), uid: 7, ..Hosted::default() }, true);
    let mut s = Session::new(project);
    s.execute("channel.select", &json!({"channel": 0})).unwrap();
    let loaded = (0..500).any(|_| {
        let loaded = s.with_renderer(|r| r.hosts().get(7).is_some());
        if !loaded {
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        loaded
    });
    assert!(loaded, "the plugin loads");

    // Something to undo and something to redo, unsaved.
    for bpm in [99, 100] {
        s.execute("transport.tempo", &json!({"bpm": bpm})).unwrap();
    }
    s.execute("edit.undo", &json!({})).unwrap();
    let history = s.history();
    assert!(!history.0.is_empty() && !history.1.is_empty() && s.dirty);

    // A save that fails leaves everything as it was: the project, its file, its history.
    let blocked = dir.join("blocked.loopcraft");
    std::fs::create_dir_all(&blocked).unwrap();
    let unsaved = s.project.clone();
    let blocked = json!({"path": blocked.to_str().unwrap()});
    for (id, params) in
        [("file.save", &json!({})), ("file.saveAs", &json!({})), ("file.saveNewVersion", &json!({})), ("file.save", &blocked), ("file.saveAs", &blocked)]
    {
        ASKED.store(false, Ordering::SeqCst);
        assert!(s.execute(id, params).is_err(), "{id} {params} fails");
        assert_eq!(ASKED.load(Ordering::SeqCst), params == &blocked, "{id} {params} asks the plugin for its state only with a file to write to");
        assert!(std::sync::Arc::ptr_eq(&s.project, &unsaved), "{id} {params} leaves the project untouched");
        assert!(s.dirty && s.path.is_none(), "{id} {params} leaves it unsaved");
        assert_eq!(s.history(), history, "{id} {params} leaves the history");
    }

    for (id, name) in [("file.save", "saved"), ("file.saveAs", "saved as"), ("file.saveNewVersion", "")] {
        let params = if name.is_empty() { json!({}) } else { json!({"path": dir.join(format!("{name}.loopcraft")).to_str().unwrap()}) };
        s.execute(id, &params).unwrap();
        assert!(!s.dirty, "{id} leaves the project saved");
        assert_eq!(s.history(), history, "{id} is no edit: no undo step, the redo kept");
        let on_disk: Project = serde_json::from_slice(&std::fs::read(s.path.as_deref().unwrap()).unwrap()).unwrap();
        assert_eq!(on_disk.hosted().next().map(Hosted::state_bytes), Some(b"tweaked".to_vec()), "{id} keeps what is heard");
    }

    // What was saved stays with the open project: a save the plugin gives no state for, a copy
    // and an undo step made after the save all start from it.
    SILENT.store(true, Ordering::SeqCst);
    let states = |s: &Session| s.project.hosted().map(Hosted::state_bytes).collect::<Vec<_>>();
    s.execute("file.save", &json!({})).unwrap();
    let on_disk: Project = serde_json::from_slice(&std::fs::read(s.path.as_deref().unwrap()).unwrap()).unwrap();
    assert_eq!(on_disk.hosted().next().map(Hosted::state_bytes), Some(b"tweaked".to_vec()), "a save without a state keeps the last one");
    s.execute("channel.clone", &json!({"channel": 0})).unwrap();
    assert_eq!(states(&s), [b"tweaked".to_vec(), b"tweaked".to_vec()], "a clone made after the save copies what was saved");
    s.execute("edit.undo", &json!({})).unwrap();
    s.execute("channel.remove", &json!({"channel": 0})).unwrap();
    s.execute("edit.undo", &json!({})).unwrap();
    assert_eq!(states(&s), [b"tweaked".to_vec()], "an undo step made after the save brings back what was saved");
    let _ = std::fs::remove_dir_all(&dir);
}
