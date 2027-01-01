//! An installed plugin is native code in a file: for an agent it is loaded only from the folders the
//! agent may read, and only the user has plugins looked for. Its own process: the plugin loader is set once for the process.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, PoisonError};

use craft_mcp::roots::Roots;
use loopcraft_audio::hosted::{self, Loader, Note, Transport};
use loopcraft_engine::{Session, hosting, prefs, scope};
use loopcraft_project::{Format, Hosted, LEFT_OUT};
use serde_json::{Value, json};

struct Silent;

impl hosted::Plugin for Silent {
    fn process(&mut self, _: &[Note], _: &Transport, _: &mut [f32], _: &mut [f32]) {}
    fn save(&mut self) -> Option<Vec<u8>> {
        Some(vec![1])
    }
}

/// The plugin files loaded, in turn.
static LOADED: Mutex<Vec<String>> = Mutex::new(Vec::new());

/// Whether the plugins loaded now fail to start.
static BROKEN: AtomicBool = AtomicBool::new(false);

struct Loads;

impl Loader for Loads {
    fn load(&self, plugin: &Hosted, _: &[u8], _: f32, _: usize) -> Result<Box<dyn hosted::Plugin>, String> {
        LOADED.lock().unwrap_or_else(PoisonError::into_inner).push(plugin.path.clone());
        if BROKEN.load(Ordering::Relaxed) { Err("it would not start".into()) } else { Ok(Box::new(Silent)) }
    }

    fn file(&self, plugin: &Hosted) -> PathBuf {
        let path = PathBuf::from(&plugin.path);
        if path.is_dir() { path.join("Contents").join("code") } else { path }
    }
}

fn run(s: &mut Session, id: &str, p: Value) -> Value {
    s.execute(id, &p).unwrap_or_else(|e| panic!("{id} {p}: {e}"))
}

/// Waits until what the project plays is loaded, or was refused.
fn settle(s: &Session) {
    let done = (0..500).any(|_| {
        std::thread::sleep(std::time::Duration::from_millis(5));
        s.with_renderer(|r| r.hosts().fits(&s.project, r.sample_rate()))
    });
    assert!(done, "the plugins are loaded");
}

/// How often the plugin at `path` was loaded since this was last asked.
fn loads(s: &Session, path: &Path) -> usize {
    settle(s);
    let loaded = std::mem::take(&mut *LOADED.lock().unwrap_or_else(PoisonError::into_inner));
    loaded.iter().filter(|loaded| Path::new(loaded) == path).count()
}

fn found(path: &Path, instrument: bool) -> hosting::Found {
    let id = if instrument { "synth" } else { "verb" };
    serde_json::from_value(json!({"name": id, "vendor": "", "format": Format::Clap, "path": path, "id": id, "instrument": instrument})).unwrap()
}

/// A folder the agent may read and one it may not, with a plugin in each.
struct Folders {
    dir: PathBuf,
    read: PathBuf,
    near: PathBuf,
    far: PathBuf,
}

impl Folders {
    fn new() -> Self {
        let dir = std::env::temp_dir().join(format!("loopcraft-plugin-grants-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let (read, other) = (dir.join("read"), dir.join("other"));
        let (near, far) = (read.join("near.clap"), other.join("far.clap"));
        for file in [&near, &far] {
            std::fs::create_dir_all(file.parent().unwrap()).unwrap();
            std::fs::write(file, "").unwrap();
        }
        Folders { dir, read, near, far }
    }

    fn agent(&self) -> Option<Roots> {
        Some(Roots::new(std::slice::from_ref(&self.read), std::slice::from_ref(&self.read)).unwrap())
    }

    /// The song `song.loopproj` with both plugins, each as an instrument and as an effect, and the
    /// saved states of the one outside.
    fn save(&self) -> Value {
        hosting::set_installed([&self.near, &self.far].into_iter().flat_map(|file| [found(file, true), found(file, false)]).collect());
        let mut user = Session::default();
        (0..4).for_each(|plugin| _ = run(&mut user, "plugin.addInstalled", json!({"plugin": plugin, "insert": 1})));
        run(&mut user, "channel.saveState", json!({"path": self.read.join("far.loopchan")}));
        run(&mut user, "mixer.saveState", json!({"insert": 1, "path": self.read.join("far.loopmix")}));
        let song = json!({"path": self.read.join("song.loopproj")});
        run(&mut user, "file.save", song.clone());
        assert_eq!(loads(&user, &self.far), 2);
        song
    }
}

#[test]
fn an_installed_plugin_is_loaded_for_an_agent_only_from_the_read_roots() {
    scope::isolate();
    hosted::set_loader(Box::new(Loads));
    let folders = Folders::new();
    let (song, far) = (folders.save(), &folders.far);

    // Left out of the project that the agent opens, for whoever acts next, until the user opens it.
    let row = Session::default().project.channels.len() + 1;
    let next: [(&str, Value); 9] = [
        ("transport.tempo", json!({"bpm": 99})),
        ("channel.clone", json!({"channel": row})),
        ("channel.remove", json!({"channel": row})),
        ("edit.undo", json!({})),
        ("mixer.copyEffect", json!({"insert": 1, "slot": 1})),
        ("mixer.pasteEffect", json!({"insert": 2})),
        ("mixer.addEffect", json!({"insert": 1, "kind": "delay"})),
        ("edit.undo", json!({})),
        ("file.export", json!({"path": folders.read.join("song.wav")})),
    ];
    for held in [true, false] {
        let mut s = Session::default();
        s.hold_to(folders.agent());
        let opened = run(&mut s, "file.open", song.clone());
        assert_eq!(opened["warnings"].to_string().matches("far.clap is outside the read root").count(), 1, "{opened}");
        s.hold_to(if held { folders.agent() } else { None });
        assert!(Path::new(&s.project.channels[row].plugin.hosted.as_ref().unwrap().path) == far);
        assert_eq!(loads(&s, &folders.near), 2, "the one in the read root plays");
        for (command, params) in &next {
            run(&mut s, command, params.clone());
            assert_eq!(loads(&s, far), 0, "held: {held}, {command}");
        }
        s.with_renderer(|r| r.set_sample_rate(32000.0));
        run(&mut s, "transport.tempo", json!({"bpm": 100}));
        assert_eq!(loads(&s, far), 0, "held: {held}, at another rate");
        let refused = s.project.hosted().filter(|hosted| Path::new(&hosted.path) == far);
        assert!(refused.map(|hosted| s.with_renderer(|r| r.hosts()).failure(hosted.uid).map(str::to_string)).all(|why| why.as_deref() == Some(LEFT_OUT)));
        // Saved, it still names them.
        run(&mut s, "file.save", json!({"path": folders.read.join("again.loopproj")}));
        s.hold_to(None);
        run(&mut s, "file.open", json!({"path": folders.read.join("again.loopproj")}));
        assert!(loads(&s, far) >= 2, "held: {held}");
        run(&mut s, "file.new", json!({}));
        run(&mut s, "mixer.pasteEffect", json!({"insert": 2}));
        assert_eq!(loads(&s, far), usize::from(!held), "held: {held}, pasted by the user into another project");
    }

    // Without its folder it would be looked for where the system keeps its libraries.
    let mut named = std::fs::read_to_string(folders.read.join("song.loopproj")).unwrap();
    named = named.replace(&json!(far).to_string(), "\"far.clap\"");
    std::fs::write(folders.read.join("named.loopproj"), named).unwrap();
    let mut s = Session::default();
    s.hold_to(Some(Roots::new(&[std::env::current_dir().unwrap(), folders.read.clone()], &[]).unwrap()));
    let opened = run(&mut s, "file.open", json!({"path": folders.read.join("named.loopproj")}));
    assert_eq!(opened["warnings"].to_string().matches("far.clap is outside the read roots").count(), 1, "{opened}");
    assert_eq!((loads(&s, Path::new("far.clap")), s.project.hosted().filter(|hosted| hosted.path == "far.clap").count()), (0, 2));

    no_other_copy_of_it_is_loaded(&folders, &song);
    nothing_loads_it_again(&folders, &song);
    a_bundle_is_loaded_with_the_file_inside_it(&folders);
    only_the_user_looks_for_plugins(&folders);
    std::fs::remove_dir_all(&folders.dir).unwrap();
}

/// By other commands, also where the project of the user plays it: what plays there goes on.
fn no_other_copy_of_it_is_loaded(folders: &Folders, song: &Value) {
    let far = &folders.far;
    let row = Session::default().project.channels.len() + 1;
    let state = |name: &str| folders.read.join(name);
    // (A state can name the copy that plays.)
    let mut user = Session::default();
    run(&mut user, "file.open", song.clone());
    let uid = user.project.channels[row].plugin.hosted.as_ref().unwrap().uid;
    let mut named: Value = serde_json::from_slice(&std::fs::read(state("far.loopchan")).unwrap()).unwrap();
    named["plugin"]["hosted"]["uid"] = json!(uid);
    std::fs::write(state("named.loopchan"), named.to_string()).unwrap();
    let commands = [
        (false, "plugin.addInstalled", json!({"plugin": 2})),
        (false, "plugin.addInstalled", json!({"plugin": 3, "insert": 2})),
        (false, "channel.loadState", json!({"channel": 0, "path": state("far.loopchan")})),
        (false, "channel.loadState", json!({"channel": 0, "path": state("named.loopchan")})),
        (false, "mixer.loadState", json!({"insert": 2, "path": state("far.loopmix")})),
        (true, "channel.clone", json!({"channel": row})),
        (true, "playlist.makeUnique", json!({"clip": 0})),
        (true, "mixer.pasteEffect", json!({"insert": 2})),
        (true, "mixer.duplicate", json!({"insert": 1, "to": 2})),
        (true, "script.run", json!({"text": format!("channel.clone {{\"channel\": {row}}}")})),
    ];
    for (needs_it, command, params) in commands {
        for (held, open) in [(true, false), (true, true), (false, false), (false, true)] {
            if needs_it && !open {
                continue;
            }
            let case = format!("{command} {params}, held: {held}, open: {open}");
            let mut s = Session::default();
            if open {
                s = std::mem::take(&mut user);
                run(&mut s, "file.open", song.clone());
                run(&mut s, "mixer.copyEffect", json!({"insert": 1, "slot": 1}));
                if command == "playlist.makeUnique" {
                    // An audio clip keeps its channel when another instrument is loaded into that.
                    s.add_sample("pad.wav", loopcraft_dsp::AudioBuffer { sample_rate: 8000, channels: vec![vec![0.5; 800]] });
                    let channel = run(&mut s, "channel.add", json!({"kind": "sampler", "sample": "pad.wav"}))["channel"].clone();
                    run(&mut s, "playlist.addClip", json!({"audio": channel, "track": 0, "start": 0}));
                    run(&mut s, "channel.loadState", json!({"channel": channel, "path": state("far.loopchan")}));
                }
            }
            loads(&s, far);
            s.hold_to(if held { folders.agent() } else { None });
            let before = s.project.clone();
            let result = s.execute(command, &params);
            if held {
                assert!(result.unwrap_err().to_string().contains("outside the read root") && s.project == before, "{case}");
            } else {
                assert!(result.is_ok(), "{case}: {result:?}");
            }
            assert_eq!(loads(&s, far) > 0, !held, "{case}");
            if open {
                // The user's own can still be worked with.
                run(&mut s, "transport.tempo", json!({"bpm": 99}));
                run(&mut s, "channel.remove", json!({"channel": row}));
                assert_eq!(loads(&s, far), 0, "{case}");
                s.hold_to(None);
                user = s;
            }
        }
    }
}

/// Where the user's project has it, playing or not: what an agent would have loaded anew is refused.
fn nothing_loads_it_again(folders: &Folders, song: &Value) {
    let far = &folders.far;
    let row = Session::default().project.channels.len() + 1;
    let at = |name: &str| json!(folders.read.join(name));
    let removed = ("channel.remove", json!({"channel": row}));
    let undone = ("edit.undo", json!({}));
    let mut state: Value = serde_json::from_slice(&std::fs::read(folders.read.join("named.loopchan")).unwrap()).unwrap();
    state["plugin"]["hosted"]["id"] = json!("another in the same file");
    let script = |lines: &str| json!({"text": format!("channel.remove {{\"channel\": {row}}}\n{lines}")});
    let take = [
        ("transport.record", json!({})),
        ("transport.play", json!({})),
        ("record.pass", json!({"from": 0, "drag": "take"})),
        ("record.pass", json!({"key": 60, "start": 0, "drag": "take"})),
        removed.clone(),
    ];
    // Each after what the user did, and with what the user's own has loaded, if it is known here.
    let commands: [(&[(&str, Value)], &str, Value, Option<usize>); 22] = [
        (std::slice::from_ref(&removed), "edit.undo", json!({}), Some(1)),
        (std::slice::from_ref(&removed), "edit.step", json!({"steps": -1}), Some(1)),
        (&[removed.clone(), ("channel.add", json!({}))], "edit.step", json!({"steps": -2}), Some(1)),
        (&take, "transport.cancelRecording", json!({}), Some(1)),
        (&[("plugin.addInstalled", json!({"plugin": 2})), undone.clone()], "edit.redo", json!({}), Some(1)),
        (&[("plugin.addInstalled", json!({"plugin": 2})), undone.clone()], "edit.step", json!({"steps": 1}), Some(1)),
        (&[], "file.export", json!({"path": at("song.wav")}), Some(2)),
        (&[], "file.export", json!({"path": at("stems"), "split": "channels"}), None),
        (&[], "file.export", json!({"path": at("later.wav"), "background": true}), None),
        (&[], "pattern.quickRender", json!({}), Some(2)),
        (&[], "pattern.renderAndReplace", json!({}), Some(2)),
        (&[], "playlist.consolidate", json!({"clips": [0]}), Some(2)),
        (&[], "mixer.renderTracks", json!({"inserts": [0]}), Some(2)),
        (&[], "audio.op", json!({"channel": row + 1, "op": "effect", "insert": 1, "slot": 1}), Some(1)),
        (&[], "options.set", json!({"output_device": "Another"}), None),
        (&[], "options.set", json!({"input_device": "Another"}), None),
        (&[], "options.set", json!({"buffer_size": 16}), None),
        (&[], "options.set", json!({"sample_rate": 96000}), None),
        (&[("options.set", json!({"sample_rate": 44100}))], "options.reset", json!({}), None),
        (&[], "script.run", script("channel.select {\"channel\": 999}"), None),
        (&[], "script.run", json!({"text": "file.new\nchannel.select {\"channel\": 999}"}), None),
        (&[], "channel.loadState", json!({"channel": row, "path": at("own.loopchan")}), Some(1)),
    ];
    for (did, command, params, expected) in commands {
        for (held, broken) in [(true, false), (true, true), (false, false)] {
            let case = format!("{command} {params}, held: {held}, broken: {broken}");
            BROKEN.store(broken, Ordering::Relaxed);
            let mut s = Session::default();
            run(&mut s, "file.open", song.clone());
            s.add_sample("pad.wav", loopcraft_dsp::AudioBuffer { sample_rate: 8000, channels: vec![vec![0.5; 800]] });
            let pad = run(&mut s, "channel.add", json!({"kind": "sampler", "sample": "pad.wav"}))["channel"].clone();
            assert_eq!(pad, json!(row + 1));
            run(&mut s, "note.add", json!({"channel": pad, "key": 60, "start": 0, "len": 96}));
            run(&mut s, "playlist.addClip", json!({"pattern": 0, "track": 0, "start": 0}));
            run(&mut s, "file.save", json!({"path": folders.read.join("work.loopproj")}));
            did.iter().for_each(|(command, params)| _ = run(&mut s, command, params.clone()));
            state["plugin"]["hosted"]["uid"] = json!(s.project.channels.get(row).and_then(|c| c.plugin.hosted.as_ref()).map_or(0, |hosted| hosted.uid));
            std::fs::write(folders.read.join("own.loopchan"), state.to_string()).unwrap();
            run(&mut s, "transport.play", json!({}));
            loads(&s, far);
            BROKEN.store(false, Ordering::Relaxed);
            let (before, steps, options) = (s.project.clone(), s.history(), s.inspect()["options"].clone());
            s.hold_to(if held { folders.agent() } else { None });
            let result = s.execute(command, &params);
            if held {
                assert!(result.unwrap_err().to_string().contains("outside the read root"), "{case}");
                assert!(s.project == before && s.history() == steps && s.inspect()["options"] == options, "{case}");
                assert!(loads(&s, far) == 0 && s.with_renderer(|r| r.playing), "{case}");
                run(&mut s, "transport.tempo", json!({"bpm": 99}));
                assert_eq!(loads(&s, far), 0, "{case}, and after it");
                let playing = |hosted: &Hosted| s.with_renderer(|r| r.hosts()).plays(hosted);
                assert!(s.project.hosted().filter(|hosted| Path::new(&hosted.path) == far).all(|hosted| playing(hosted) != broken), "{case}");
            } else {
                assert_eq!(result.is_ok(), command != "script.run", "{case}: {result:?}");
                if let Some(expected) = expected {
                    assert_eq!(loads(&s, far), expected, "{case}");
                }
            }
            s.hold_to(None);
            run(&mut s, "options.reset", json!({}));
            drop(s);
        }
    }

    // One in the read root is loaded again for an agent.
    let near = json!({"path": folders.read.join("near.loopproj")});
    let mut s = Session::default();
    run(&mut s, "plugin.addInstalled", json!({"plugin": 0}));
    run(&mut s, "file.save", near);
    s.hold_to(folders.agent());
    loads(&s, &folders.near);
    run(&mut s, "file.export", json!({"path": at("near.wav")}));
    run(&mut s, "options.set", json!({"sample_rate": 96000}));
    run(&mut s, "script.run", json!({"text": format!("channel.remove {{\"channel\": {}}}\nedit.undo", row - 1)}));
    assert!(loads(&s, &folders.near) >= 1);
    // Nor is one asked about that a render leaves out.
    s.hold_to(None);
    run(&mut s, "plugin.addInstalled", json!({"plugin": 3, "insert": 0}));
    s.hold_to(folders.agent());
    run(&mut s, "file.export", json!({"path": at("dry.wav"), "master_fx": false}));
    assert_eq!(loads(&s, far), 1, "only where it plays");
}

/// The folder being in the read root says nothing of a link inside it.
fn a_bundle_is_loaded_with_the_file_inside_it(folders: &Folders) {
    let bundle = |name: &str| folders.read.join(name);
    for name in ["own.vst3", "led.vst3"] {
        std::fs::create_dir_all(bundle(name).join("Contents")).unwrap();
    }
    std::fs::write(bundle("own.vst3").join("Contents/code"), "").unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink(&folders.far, bundle("led.vst3").join("Contents/code")).unwrap();
    hosting::set_installed(["own.vst3", "led.vst3"].map(|name| found(&bundle(name), true)).to_vec());
    let mut user = Session::default();
    (0..2).for_each(|plugin| _ = run(&mut user, "plugin.addInstalled", json!({"plugin": plugin})));
    let song = json!({"path": folders.read.join("bundles.loopproj")});
    run(&mut user, "file.save", song.clone());
    for (plugin, name) in ["own.vst3", "led.vst3"].into_iter().enumerate() {
        loads(&user, &bundle(name));
        let refused = cfg!(unix) && name == "led.vst3";
        let mut s = Session::default();
        s.hold_to(folders.agent());
        let added = s.execute("plugin.addInstalled", &json!({"plugin": plugin}));
        assert_eq!(added.is_err_and(|e| e.to_string().contains("outside the read root")), refused, "{name}");
        assert_eq!(loads(&s, &bundle(name)), usize::from(!refused), "{name}");
        let opened = run(&mut s, "file.open", song.clone());
        assert_eq!(opened["warnings"].to_string().contains(name), refused, "{opened}");
        assert_eq!(loads(&s, &bundle(name)), usize::from(!refused), "{name}");
    }
}

/// The folders each look for installed plugins was given.
static LOOKED: Mutex<Vec<Vec<String>>> = Mutex::new(Vec::new());

fn only_the_user_looks_for_plugins(folders: &Folders) {
    hosting::set_scanner(Box::new(|folders| LOOKED.lock().unwrap_or_else(PoisonError::into_inner).push(folders)));
    let looks = || std::mem::take(&mut *LOOKED.lock().unwrap_or_else(PoisonError::into_inner));
    let set = || prefs::stored().workspace.plugin_folders;
    let (inside, outside) = (folders.read.to_str().unwrap(), folders.dir.join("other"));
    let outside = outside.to_str().unwrap();
    let mut s = Session::default();
    for (command, name) in [("plugin.folders", "add"), ("plugin.addFolder", "path"), ("options.set", "plugin_folders")] {
        let params = |folder: &str| if command == "options.set" { json!({name: [outside, folder]}) } else { json!({name: folder}) };
        s.hold_to(None);
        run(&mut s, "options.set", json!({"plugin_folders": [outside]}));
        s.hold_to(folders.agent());
        let missing = folders.dir.join("missing");
        for folder in [inside, folders.dir.to_str().unwrap(), missing.to_str().unwrap()] {
            let refused = s.execute(command, &params(folder)).unwrap_err().to_string();
            assert!(refused.contains("only the user can"), "{command}: {refused}");
        }
        assert_eq!(set(), [outside], "{command}");
        run(&mut s, "options.set", json!({"plugin_folders": [outside]}));
        let removed = s.execute("plugin.folders", &json!({"remove": outside})).unwrap_err().to_string();
        assert!(removed.contains("only the user can") && s.execute("options.set", &json!({"plugin_folders": []})).is_err(), "{command}: {removed}");
        assert!(s.execute("plugin.rescan", &json!({})).is_err() && looks().is_empty(), "{command}");
        s.hold_to(None);
        run(&mut s, "plugin.folders", json!({"add": inside, "remove": outside}));
        run(&mut s, "plugin.rescan", json!({}));
        assert_eq!(looks(), [[inside]], "{command}");
    }
}
