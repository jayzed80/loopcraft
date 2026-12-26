//! Save as template and Zipped loop package keep what an installed plugin's own editor changed
//! since it loaded, as Save does. Its own process: the plugin loader is set once for the process,
//! and the data folder the templates are kept in is one in the temp dir.

use loopcraft_audio::hosted::{self, Loader, Note, Transport};
use loopcraft_engine::{Session, autosave};
use loopcraft_project::{Hosted, Plugin, Project};
use serde_json::json;
use std::sync::atomic::{AtomicBool, Ordering};

/// A plugin whose state, once changed in its editor, is `tweaked`.
struct Tweaked;

/// Whether the plugin's state has grown past what a project keeps.
static LARGE: AtomicBool = AtomicBool::new(false);

/// Whether the plugin gives no state then, as one whose own calls overflow does.
static NONE: AtomicBool = AtomicBool::new(false);

impl hosted::Plugin for Tweaked {
    fn process(&mut self, _: &[Note], _: &Transport, _: &mut [f32], _: &mut [f32]) {}
    fn save(&mut self) -> Option<Vec<u8>> {
        if NONE.load(Ordering::SeqCst) {
            return None;
        }
        // One byte more than fits: the padding of its base64 takes it past the cap.
        Some(if LARGE.load(Ordering::SeqCst) { vec![0; loopcraft_project::hosted::MAX_STATE / 4 * 3 + 1] } else { b"tweaked".to_vec() })
    }
    fn too_large(&self) -> bool {
        NONE.load(Ordering::SeqCst)
    }
}

struct Loads;

impl Loader for Loads {
    fn load(&self, _: &Hosted, _: &[u8], _: f32, _: usize) -> Result<Box<dyn hosted::Plugin>, String> {
        Ok(Box::new(Tweaked))
    }
}

fn kept(project: &Project) -> Option<Vec<u8>> {
    project.hosted().next().map(Hosted::state_bytes)
}

#[test]
fn the_template_and_the_package_keep_an_installed_plugins_state_as_save_does() {
    let root = std::env::temp_dir().join(format!("loopcraft-template-plugin-state-{}", std::process::id()));
    autosave::set_data_dir(root.clone());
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
    assert_eq!(kept(&s.project), Some(Vec::new()), "nothing kept yet: its defaults");

    // Something to undo and something to redo, unsaved.
    for bpm in [99, 100] {
        s.execute("transport.tempo", &json!({"bpm": bpm})).unwrap();
    }
    s.execute("edit.undo", &json!({})).unwrap();
    let (history, project) = (s.history(), s.project.clone());
    assert!(!history.0.is_empty() && !history.1.is_empty() && s.dirty);

    let template = s.execute("file.saveAsTemplate", &json!({"name": "With a plugin"})).unwrap();
    assert_eq!(template.get("warnings"), None);
    let package = root.join("package.zip");
    let exported = s.execute("file.exportZip", &json!({"path": package.to_str().unwrap()})).unwrap();
    assert_eq!(exported["warnings"], json!([]));
    assert_eq!(s.history(), history, "neither is an edit: no undo step, the redo kept");
    assert!(s.dirty && std::sync::Arc::ptr_eq(&s.project, &project), "the open project as it was, still unsaved");
    let mut fresh = Session::default();
    fresh.execute("file.newFromTemplate", &json!({"template": "With a plugin", "own": true})).unwrap();
    let mut unzipped = Session::default();
    unzipped.execute("file.openZip", &json!({"path": package.to_str().unwrap()})).unwrap();
    let saved = root.join("saved.loopcraft");
    s.execute("file.save", &json!({"path": saved.to_str().unwrap()})).unwrap();
    let on_disk: Project = serde_json::from_slice(&std::fs::read(&saved).unwrap()).unwrap();
    // A state too large to keep: each file says so, and has the one the project kept.
    LARGE.store(true, Ordering::SeqCst);
    let large = root.join("large.zip");
    let exported = s.execute("file.exportZip", &json!({"path": large.to_str().unwrap()})).unwrap();
    let again = s.execute("file.save", &json!({})).unwrap();
    let version = s.execute("file.saveNewVersion", &json!({})).unwrap();
    let template = s.execute("file.saveAsTemplate", &json!({"name": "Too large"})).unwrap();
    NONE.store(true, Ordering::SeqCst);
    let none = s.execute("file.save", &json!({"path": saved.to_str().unwrap()})).unwrap();
    NONE.store(false, Ordering::SeqCst);
    let resaved: Project = serde_json::from_slice(&std::fs::read(&saved).unwrap()).unwrap();
    let mut reopened = Session::default();
    LARGE.store(false, Ordering::SeqCst);
    reopened.execute("file.openZip", &json!({"path": large.to_str().unwrap()})).unwrap();
    let _ = std::fs::remove_dir_all(&root);

    for answer in [exported, again, version, template, none] {
        let warnings = answer["warnings"].as_array().unwrap_or_else(|| panic!("no warning: {answer}"));
        assert!(warnings.len() == 1 && warnings[0].as_str().unwrap().starts_with("Synth: its settings are too large"), "{warnings:?}");
    }
    assert_eq!(kept(&resaved), kept(&on_disk), "Save keeps the settings it had");
    assert_eq!(kept(&reopened.project), kept(&on_disk), "the settings it was last saved with");
    assert_eq!(kept(&on_disk), Some(b"tweaked".to_vec()), "Save keeps what is heard");
    assert_eq!(kept(&fresh.project), kept(&on_disk), "the template keeps what is heard, as Save does");
    assert_eq!(kept(&unzipped.project), kept(&on_disk), "the package keeps what is heard, as Save does");
}
