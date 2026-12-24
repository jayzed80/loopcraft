//! Check explicit file requests before either the local session or the UI bridge sees them.
use craft_mcp::roots::{Access, Roots};
use loopcraft_automation::Backend;
use serde_json::Value;
use std::path::Path;

pub(crate) struct Scoped {
    pub(crate) backend: Box<dyn Backend>,
    pub(crate) roots: Roots,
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
