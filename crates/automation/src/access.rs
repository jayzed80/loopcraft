//! Check explicit file requests before either the local session or the UI bridge sees them.
use crate::Backend;
use craft_mcp::roots::{Access, Roots};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};

pub struct Scoped {
    backend: Box<dyn Backend>,
    roots: Roots,
    /// The roots as they were given, made absolute: a path may name one through a link.
    read: Vec<PathBuf>,
    write: Vec<PathBuf>,
}

impl Scoped {
    /// `backend` held to `roots`, which were made from the folders `read` and `write`.
    pub fn new(backend: Box<dyn Backend>, roots: Roots, read: &[PathBuf], write: &[PathBuf]) -> std::io::Result<Self> {
        let absolute = |folders: &[PathBuf]| folders.iter().map(std::path::absolute).collect::<std::io::Result<_>>();
        Ok(Scoped { backend, roots, read: absolute(read)?, write: absolute(write)? })
    }
}

/// The parameters that [`check`] takes for the paths of files or folders.
const PATHS: [(&str, Access); 5] =
    [("path", Access::Read), ("soundfont", Access::Read), ("sample", Access::Read), ("folder", Access::Read), ("out", Access::Write)];

/// `params` with their relative paths made absolute.
fn absolute(params: &Value) -> Value {
    let mut params = if params.is_null() { json!({}) } else { params.clone() };
    for (key, _) in PATHS {
        let path = params[key].as_str().and_then(|path| std::path::absolute(path).ok());
        if let Some(path) = path.as_deref().and_then(Path::to_str) {
            params[key] = json!(path);
        }
    }
    params
}

/// `folders` as a request to the running app gives them.
fn listed(folders: &[PathBuf]) -> Result<Value, String> {
    let folders: Option<Vec<&str>> = folders.iter().map(|folder| folder.to_str()).collect();
    Ok(json!(folders.ok_or("A root that is not valid Unicode cannot be sent to the running app.")?))
}

impl Backend for Scoped {
    fn call(&mut self, method: &str, request: &Value) -> Result<Value, String> {
        let (id, params) = match method {
            "engine.execute" => (request["command"].as_str().unwrap_or_default(), &request["params"]),
            _ => (method, request),
        };
        if id == "script.run" {
            return Err("Use the headless server for scripts. The running app cannot check each nested command against the bridge's file grants.".into());
        }
        check(&self.roots, id, params)?;
        // The app runs in a folder of its own: it is given each path as it was checked here.
        let params = &absolute(params);
        // Commands find and name files that are not in the request (a preset, a new WAV beside the
        // project), and what a click or a key does is known only to the running app. So the roots go
        // with the request, and the app checks each file where it opens it (a screenshot's too, which
        // can be of a name that is kept for a recovery copy).
        if method == "engine.execute" {
            let held = json!({"command": id, "params": params, "read_roots": listed(&self.read)?, "write_roots": listed(&self.write)?});
            return self.backend.call("engine.actWithin", &held);
        }
        if method.starts_with("ui.") && method != "ui.widgets" {
            let held = json!({"method": method, "params": params, "read_roots": listed(&self.read)?, "write_roots": listed(&self.write)?});
            return self.backend.call("ui.actWithin", &held);
        }
        self.backend.call(method, params)
    }
}

/// Whether an agent held to `roots` may run command `id` with `params`.
pub fn check(roots: &Roots, id: &str, params: &Value) -> Result<(), String> {
    let write =
        id.starts_with("file.export") || matches!(id, "file.save" | "file.saveAs" | "ui.screenshot" | "preset.save" | "channel.saveState" | "mixer.saveState");
    if matches!(id, "file.save" | "file.saveAs") && !params["path"].is_string() {
        return Err("An agent must specify a destination inside its write root.".into());
    }
    if matches!(
        id,
        "file.saveNewVersion"
            | "file.revert"
            | "file.saveAsTemplate"
            | "file.recover"
            | "file.discardRecovery"
            | "file.backups"
            | "browser.search"
            | "preset.save"
            | "script.save"
            | "script.list"
    ) || (id.starts_with("script.") && params["name"].is_string())
    {
        return Err(format!("{id} uses implicit paths outside the agent's file grants"));
    }
    if id == "audio.batch" && !(params["folder"].is_string() && params["out"].is_string()) {
        return Err("Specify both the input folder and the output folder for a batch.".into());
    }
    for (key, access) in PATHS {
        let access = if key == "path" && write { Access::Write } else { access };
        if let Some(path) = params[key].as_str() {
            roots.check(Path::new(path), access).map_err(|e| e.to_string())?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Headless;
    use loopcraft_engine::Session;

    /// They act on files in the user's data folder, for which there is no grant.
    #[test]
    fn work_to_recover_is_left_to_the_user() {
        loopcraft_engine::scope::isolate();
        let dir = std::env::temp_dir().join(format!("loopcraft-automation-{}-recovery-grants", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let (granted, data) = (dir.join("granted"), dir.join("data"));
        std::fs::create_dir_all(&granted).unwrap();
        std::fs::create_dir_all(&data).unwrap();
        loopcraft_engine::autosave::set_data_dir(data.clone());
        // One that an earlier LoopCraft left would be moved as well.
        let copy = data.join("autosave.loopproj");
        std::fs::write(&copy, serde_json::to_vec(&*Session::default().project).unwrap()).unwrap();
        let roots = Roots::required(std::slice::from_ref(&granted), std::slice::from_ref(&granted)).unwrap();
        let guard = roots.clone();
        let mut backends: [Box<dyn Backend>; 2] = [
            Box::new(Scoped::new(Box::new(Headless(Session::default())), roots, &[granted], &[]).unwrap()),
            Box::new(Headless(Session::default().with_command_guard(move |id, params| check(&guard, id, params).map_err(loopcraft_engine::Error::BadParam)))),
        ];
        for backend in &mut backends {
            for command in ["file.recover", "file.discardRecovery"] {
                let refused = backend.call("engine.execute", &json!({"command": command, "params": {}})).unwrap_err();
                assert!(refused.contains("grants"), "{command}: {refused}");
            }
        }
        let left: Vec<_> = std::fs::read_dir(&data).unwrap().map(|file| file.unwrap().path()).collect();
        assert!(left == [copy] && loopcraft_engine::autosave::recovery().is_some(), "{left:?}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The running app, which answers with what it was sent.
    struct App;

    impl Backend for App {
        fn call(&mut self, method: &str, params: &Value) -> Result<Value, String> {
            Ok(json!([method, params]))
        }
    }

    /// Every file in `dir`, with what is in it.
    fn contents(dir: &Path) -> Vec<(PathBuf, Vec<u8>)> {
        let paths = std::fs::read_dir(dir).unwrap().map(|file| file.unwrap().path());
        let mut files: Vec<_> =
            paths.flat_map(|path| if path.is_dir() { contents(&path) } else { vec![(path.clone(), std::fs::read(path).unwrap())] }).collect();
        files.sort();
        files
    }

    /// With a project in it whose sample was edited, or one in the folder that may be written to.
    #[test]
    fn a_folder_that_may_only_be_read_stays_as_it_is() {
        loopcraft_engine::scope::isolate();
        let dir = std::env::temp_dir().join(format!("loopcraft-automation-{}-write-grants", std::process::id()));
        // (Opened: a recovery copy, which is in the user's data folder.)
        for (command, params) in
            [("audio.commit", json!({})), ("audio.apply", json!({"op": "reverse"})), ("audio.edit", json!({"open": false})), ("file.open", json!({}))]
        {
            for bridged in [true, false] {
                for project_in in ["read", "write"] {
                    let case = format!("{command}, bridged: {bridged}, project in: {project_in}");
                    let _ = std::fs::remove_dir_all(&dir);
                    let (read, write) = (dir.join("read"), dir.join("write"));
                    std::fs::create_dir_all(read.join("data")).unwrap();
                    std::fs::create_dir_all(&write).unwrap();
                    loopcraft_engine::autosave::set_data_dir(read.join("data"));
                    std::fs::write(read.join("a.wav"), silent_wav()).unwrap();
                    let song = dir.join(project_in).join("song.loopproj");
                    let mut user = Session::default();
                    user.execute("channel.add", &json!({"kind": "sampler", "sample": read.join("a.wav")})).unwrap();
                    user.execute("file.save", &json!({"path": song})).unwrap();
                    user.execute("transport.tempo", &json!({"bpm": 133})).unwrap();
                    assert!(user.autosave().unwrap());
                    let copy = std::fs::read_dir(read.join("data")).unwrap().map(|file| file.unwrap().path()).find(|path| path.is_file()).unwrap();

                    let (from, to) = ([read.clone(), write.clone()], [write.clone()]);
                    let roots = Roots::required(&from, &to).unwrap();
                    let guard = roots.clone();
                    let mut agent: Box<dyn Backend> = if bridged {
                        Box::new(Scoped::new(Box::new(Headless(Session::default())), roots, &from, &to).unwrap())
                    } else {
                        let session = Session::held(roots);
                        Box::new(Headless(session.with_command_guard(move |id, params| check(&guard, id, params).map_err(loopcraft_engine::Error::BadParam))))
                    };
                    let mut run = |command: &str, params: Value| agent.call("engine.execute", &json!({"command": command, "params": params}));
                    run("file.open", json!({"path": song})).unwrap();
                    let channel = user.project.channels.len() - 1;
                    run("audio.edit", json!({"channel": channel})).unwrap();
                    run("audio.op", json!({"op": "reverse"})).unwrap();
                    let before = (contents(&read), contents(&write));
                    let recovery = command == "file.open";
                    let answer = run(command, if recovery { json!({"path": copy}) } else { params.clone() });
                    let allowed = project_in == "write" && !recovery;
                    assert_eq!(answer.is_ok(), allowed, "{case}: {answer:?}");
                    assert!(contents(&read) == before.0, "{case}");
                    assert_eq!(contents(&write) != before.1, allowed, "{case}");
                }
            }
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A short silent 16-bit mono WAV, for the sample editor to work on.
    fn silent_wav() -> Vec<u8> {
        let mut wav = b"RIFF".to_vec();
        wav.extend(236u32.to_le_bytes());
        wav.extend(b"WAVEfmt ");
        for n in [16u32, 0x0001_0001, 44_100, 88_200, 0x0010_0002] {
            wav.extend(n.to_le_bytes());
        }
        wav.extend(b"data");
        wav.extend(200u32.to_le_bytes());
        wav.resize(244, 0);
        wav
    }

    /// An app too old to hold what it runs to the write roots would run it unchecked: it must
    /// be sent nothing that it knows.
    #[test]
    fn commands_clicks_keys_and_screenshots_go_with_the_write_roots() {
        let folder = [std::env::temp_dir()];
        let mut scoped = Scoped::new(Box::new(App), Roots::required(&folder, &folder).unwrap(), &folder, &folder).unwrap();
        let params = json!({"id": "confirm.save"});
        for tool in crate::tools().iter().filter(|tool| tool.method.starts_with("ui.")) {
            let sent = scoped.call(tool.method, &params).unwrap();
            let held = json!(["ui.actWithin", {"method": tool.method, "params": params, "read_roots": folder, "write_roots": folder}]);
            assert_eq!(sent, if tool.name == "ui_widgets" { json!([tool.method, params]) } else { held }, "{}", tool.name);
        }
        for request in [json!({"command": "audio.commit", "params": {}}), json!({"command": "audio.commit"})] {
            let sent = scoped.call("engine.execute", &request).unwrap();
            assert_eq!(sent, json!(["engine.actWithin", {"command": "audio.commit", "params": {}, "read_roots": folder, "write_roots": folder}]));
        }
    }

    /// The bridge and the app each have a working directory.
    #[test]
    fn a_relative_path_is_sent_as_it_was_checked() {
        let folder = [std::env::current_dir().unwrap()];
        let mut scoped = Scoped::new(Box::new(App), Roots::required(&folder, &folder).unwrap(), &folder, &folder).unwrap();
        let sent = scoped.call("ui.screenshot", &json!({"path": "shot.png"})).unwrap();
        assert_eq!((&sent[0], &sent[1]["params"]), (&json!("ui.actWithin"), &json!({"path": folder[0].join("shot.png")})));
        let sent = scoped.call("engine.execute", &json!({"command": "audio.batch", "params": {"folder": "a", "out": "b", "ops": ["mono"]}})).unwrap();
        assert_eq!(sent[1]["params"], json!({"folder": folder[0].join("a"), "out": folder[0].join("b"), "ops": ["mono"]}));
    }

    /// A project in the read root can name files anywhere: they do not get into what is written.
    #[test]
    fn a_project_brings_in_no_file_from_outside_the_read_root() {
        loopcraft_engine::scope::isolate();
        let dir = std::env::temp_dir().join(format!("loopcraft-automation-{}-read-grants", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let (read, write, other) = (dir.join("read"), dir.join("write"), dir.join("other"));
        let mut user = Session::default();
        for folder in [&read, &write, &other] {
            std::fs::create_dir_all(folder).unwrap();
        }
        for (folder, name) in [(&read, "near.wav"), (&other, "far.wav")] {
            std::fs::write(folder.join(name), silent_wav()).unwrap();
            user.execute("channel.add", &json!({"kind": "sampler", "sample": folder.join(name)})).unwrap();
        }
        let song = read.join("song.loopproj");
        user.execute("file.save", &json!({"path": song})).unwrap();
        let (from, to) = ([read.clone()], [write.clone()]);
        let roots = Roots::required(&from, &to).unwrap();
        let guard = roots.clone();
        let headless = Session::held(roots.clone());
        let headless = headless.with_command_guard(move |id, params| check(&guard, id, params).map_err(loopcraft_engine::Error::BadParam));
        // Over the bridge, once in the project the agent opens, and once in the one the user has open.
        let bridge = |app: Session| Scoped::new(Box::new(Headless(app)), roots.clone(), &from, &to).unwrap();
        let backends: [(&str, Box<dyn Backend>); 3] =
            [("headless", Box::new(Headless(headless))), ("bridge", Box::new(bridge(Session::default()))), ("open", Box::new(bridge(user)))];
        for (name, mut agent) in backends {
            let mut run = |command: &str, params: Value| agent.call("engine.execute", &json!({"command": command, "params": params})).unwrap();
            if name != "open" {
                let opened = run("file.open", json!({"path": song}));
                assert!(opened["warnings"].to_string().contains("far.wav is outside the read roots"), "{name}: {opened}");
            }
            let data = write.join(name);
            let copied = run("file.exportData", json!({"path": data}));
            assert_eq!(copied, json!({"copied": [data.join("near.wav")], "missing": [other.join("far.wav")]}), "{name}");
            let zipped = run("file.exportZip", json!({"path": write.join(format!("{name}.zip"))}));
            assert!(zipped["samples"] == 1 && zipped["warnings"].to_string().contains("far.wav is outside the read roots"), "{name}: {zipped}");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_preset_is_held_to_the_read_roots() {
        loopcraft_engine::scope::isolate();
        let dir = std::env::temp_dir().join(format!("loopcraft-automation-{}-preset-grants", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let (read, other) = (dir.join("read"), dir.join("other"));
        std::fs::create_dir_all(&read).unwrap();
        std::fs::create_dir_all(&other).unwrap();
        loopcraft_engine::autosave::set_data_dir(read.join("data"));
        std::fs::write(read.join("a.wav"), silent_wav()).unwrap();
        let mut session = Session::default();
        for (name, sample) in [("Near", read.join("a.wav")), ("Far", other.join("a.wav")), ("Shared", other.join("a.wav"))] {
            session.execute("channel.add", &json!({"kind": "sampler", "sample": sample})).unwrap();
            session.execute("preset.save", &json!({"name": name})).unwrap();
        }
        session.execute("mixer.addEffect", &json!({"insert": 1, "kind": "reverb"})).unwrap();
        for name in ["Mine", "Shared"] {
            session.execute("preset.save", &json!({"insert": 1, "slot": 0, "name": name})).unwrap();
        }
        let grants = |folder: &PathBuf| Roots::required(std::slice::from_ref(folder), std::slice::from_ref(folder)).unwrap();
        // The running app has no grants of its own: the bridge's go with what it is asked.
        let bridge = |folder: &PathBuf| {
            let mut app = Session::default();
            app.execute("channel.add", &json!({"kind": "sampler", "sample": read.join("a.wav")})).unwrap();
            Scoped::new(Box::new(Headless(app)), grants(folder), std::slice::from_ref(folder), std::slice::from_ref(folder)).unwrap()
        };
        let run = |backend: &mut Scoped, command: &str, params: Value| backend.call("engine.execute", &json!({"command": command, "params": params}));
        let (mut near, mut elsewhere) = (bridge(&read), bridge(&other));

        for (command, key) in [("channel.add", "preset"), ("preset.apply", "name")] {
            run(&mut near, command, json!({key: "near"})).unwrap();
            let refused = run(&mut near, command, json!({key: "Far"})).unwrap_err();
            assert!(refused.contains("outside"), "{command}, its sample: {refused}");
        }
        // The sampler's preset of the same name plays a file outside; only the reverb's is loaded.
        run(&mut near, "mixer.addEffect", json!({"insert": 1, "kind": "reverb", "preset": "Shared"})).unwrap();
        run(&mut near, "preset.apply", json!({"insert": 1, "slot": 0, "name": "Shared"})).unwrap();
        for (command, params) in [
            ("mixer.addEffect", json!({"insert": 1, "kind": "reverb", "preset": "Mine"})),
            ("audio.op", json!({"op": "effect", "kind": "reverb", "preset": "Mine"})),
            ("audio.apply", json!({"op": "effect", "kind": "reverb", "preset": "Mine"})),
        ] {
            let refused = run(&mut elsewhere, command, params).unwrap_err();
            assert!(refused.contains("outside"), "{command}, the preset file: {refused}");
        }
        run(&mut elsewhere, "mixer.addEffect", json!({"insert": 1, "kind": "delay", "preset": "Slapback"})).unwrap();

        // A headless session holds the same commands to its own grants.
        let mut headless = Session::held(grants(&other));
        assert!(headless.execute("mixer.addEffect", &json!({"insert": 1, "kind": "reverb", "preset": "Mine"})).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
