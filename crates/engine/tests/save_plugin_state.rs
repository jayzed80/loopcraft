//! Save keeps what an installed plugin's own editor changed since it loaded without making that an
//! edit: no undo step, the redo kept, the project saved. Its own process: the plugin loader is set
//! once for the process.

use loopcraft_audio::hosted::{self, Loader, Note, Transport};
use loopcraft_engine::Session;
use loopcraft_project::{Hosted, Plugin, Project};
use serde_json::json;

/// A plugin whose state, once changed in its editor, is `tweaked`.
struct Tweaked;

impl hosted::Plugin for Tweaked {
    fn process(&mut self, _: &[Note], _: &Transport, _: &mut [f32], _: &mut [f32]) {}
    fn save(&mut self) -> Option<Vec<u8>> {
        Some(b"tweaked".to_vec())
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

    for (id, name) in [("file.save", "saved"), ("file.saveAs", "saved as"), ("file.saveNewVersion", "")] {
        let params = if name.is_empty() { json!({}) } else { json!({"path": dir.join(format!("{name}.loopcraft")).to_str().unwrap()}) };
        s.execute(id, &params).unwrap();
        assert!(!s.dirty, "{id} leaves the project saved");
        assert_eq!(s.history(), history, "{id} is no edit: no undo step, the redo kept");
        let on_disk: Project = serde_json::from_slice(&std::fs::read(s.path.as_deref().unwrap()).unwrap()).unwrap();
        assert_eq!(on_disk.hosted().next().map(Hosted::state_bytes), Some(b"tweaked".to_vec()), "{id} keeps what is heard");
    }
    let _ = std::fs::remove_dir_all(&dir);
}
