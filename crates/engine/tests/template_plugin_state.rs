//! A template keeps what an installed plugin's own editor changed, as a saved project does. Its
//! own test binary: the plugin loader is set once for the process.
use loopcraft_audio::hosted::{self, Loader, Note, Transport};
use loopcraft_engine::Session;
use loopcraft_project::{Hosted, Plugin, Project, hosted::decode};
use serde_json::json;

/// A plugin whose editor has been turned since it was loaded: it saves `tweaked`.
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
fn save_as_template_keeps_the_state_an_installed_plugin_has_now() {
    loopcraft_engine::scope::isolate();
    hosted::set_loader(Box::new(Loads));
    let dir = std::env::temp_dir().join(format!("loopcraft-template-state-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let mut project = Project::default();
    project.channels[0].plugin = Plugin::of_hosted(Hosted { id: "tweaked".into(), name: "Tweaked".into(), uid: 9401, ..Hosted::default() }, true);
    let file = dir.join("hosted.loopproj");
    std::fs::write(&file, serde_json::to_vec(&project).unwrap()).unwrap();
    let mut s = Session::default();
    s.execute("file.open", &json!({"path": file.to_str().unwrap()})).unwrap();
    for _ in 0..500 {
        if s.with_renderer(|r| r.hosts().get(9401).is_some()) {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    assert!(s.with_renderer(|r| r.hosts().get(9401).is_some()), "the plugin loads");

    let state = |s: &Session| s.project.channels[0].plugin.hosted.as_ref().and_then(|h| decode(&h.state));
    s.execute("file.saveAsTemplate", &json!({"name": "With a plugin"})).unwrap();
    let mut fresh = Session::default();
    fresh.execute("file.newFromTemplate", &json!({"template": "With a plugin", "own": true})).unwrap();
    assert_eq!(state(&fresh).as_deref(), Some(&b"tweaked"[..]), "the template keeps what is heard, as Save does");
    let saved = dir.join("saved.loopproj");
    s.execute("file.save", &json!({"path": saved.to_str().unwrap()})).unwrap();
    fresh.execute("file.open", &json!({"path": saved.to_str().unwrap()})).unwrap();
    assert_eq!(state(&fresh).as_deref(), Some(&b"tweaked"[..]), "Save keeps it");
    std::fs::remove_dir_all(dir).unwrap();
}
