//! Check explicit file requests before either the local session or the UI bridge sees them.
use craft_mcp::roots::{Access, Roots};
use loopcraft_automation::Backend;
use serde_json::{Value, json};
use std::path::{Path, PathBuf};

pub(crate) struct Scoped {
    pub(crate) backend: Box<dyn Backend>,
    pub(crate) roots: Roots,
    /// The read roots as they were given, made absolute: a path may name one through a link.
    pub(crate) read: Vec<PathBuf>,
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
        // A preset is named, not given as a path, and the running app looks it up in a data folder of
        // its own: the app holds the files it reads to the read roots, which go with the request.
        if method == "engine.execute" && (id == "preset.apply" || params["preset"].is_string()) {
            let roots: Option<Vec<&str>> = self.read.iter().map(|root| root.to_str()).collect();
            let mut held = request.clone();
            held["read_roots"] = json!(roots.ok_or("A read root that is not valid Unicode cannot be sent to the running app.")?);
            return self.backend.call("engine.executeWithin", &held);
        }
        self.backend.call(method, request)
    }
}

pub(crate) fn check(roots: &Roots, id: &str, params: &Value) -> Result<(), String> {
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
    for (key, access) in [
        ("path", if write { Access::Write } else { Access::Read }),
        ("soundfont", Access::Read),
        ("sample", Access::Read),
        ("folder", Access::Read),
        ("out", Access::Write),
    ] {
        if let Some(path) = params[key].as_str() {
            roots.check(Path::new(path), access).map_err(|e| e.to_string())?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use loopcraft_automation::Headless;
    use loopcraft_engine::Session;

    #[test]
    fn a_preset_is_held_to_the_read_roots() {
        loopcraft_engine::scope::isolate();
        let dir = std::env::temp_dir().join(format!("loopcraft-cli-{}-preset-grants", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let (read, other) = (dir.join("read"), dir.join("other"));
        std::fs::create_dir_all(&read).unwrap();
        std::fs::create_dir_all(&other).unwrap();
        loopcraft_engine::autosave::set_data_dir(read.join("data"));
        // A short silent 16-bit mono WAV, for the sample editor to work on.
        let mut wav = b"RIFF".to_vec();
        wav.extend(236u32.to_le_bytes());
        wav.extend(b"WAVEfmt ");
        for n in [16u32, 0x0001_0001, 44_100, 88_200, 0x0010_0002] {
            wav.extend(n.to_le_bytes());
        }
        wav.extend(b"data");
        wav.extend(200u32.to_le_bytes());
        wav.resize(244, 0);
        std::fs::write(read.join("a.wav"), &wav).unwrap();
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
            Scoped { backend: Box::new(Headless(app)), roots: grants(folder), read: vec![folder.clone()] }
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
        let mut headless = Session::default().with_read_roots(grants(&other));
        assert!(headless.execute("mixer.addEffect", &json!({"insert": 1, "kind": "reverb", "preset": "Mine"})).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
