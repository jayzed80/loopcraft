//! The plugin-scanner fixture of the snapshot example: scanner state, the found and skipped list,
//! a loader per entry (live, failed or stopped) and the answer of `open_editor`. Selected by
//! `--plugin-fixture <json>` and attached with `attach_plugin_host`.

use loopcraft_audio::hosted::{self, Hosts, Loader, Note, Plugin, Transport};
use loopcraft_engine::hosting::{self, Found};
use loopcraft_project::{Format, Hosted};
use loopcraft_ui_egui::{LoopcraftApp, PluginHost};
use serde_json::Value;

/// What loading one found plugin answers.
#[derive(Clone)]
enum Load {
    Live,
    Failed(String),
    Stopped(String),
}

impl Load {
    fn parse(text: &str) -> Load {
        match text.split_once(':') {
            Some(("failed", why)) => Load::Failed(why.to_string()),
            Some(("stopped", why)) => Load::Stopped(why.to_string()),
            _ => Load::Live,
        }
    }
}

/// A loaded copy that plays nothing; its handle is what the editor answers are keyed by.
struct Silent(u64);

impl Plugin for Silent {
    fn process(&mut self, _: &[Note], _: &Transport, _: &mut [f32], _: &mut [f32]) {}

    fn handle(&self) -> u64 {
        self.0
    }
}

/// Loads the fixture's entries by their ids; the handle of entry `n` is `n + 1`.
struct FixtureLoader {
    loads: Vec<(String, Load)>,
}

impl Loader for FixtureLoader {
    fn load(&self, entry: &Hosted, _: &[u8], _: f32, _: usize) -> Result<Box<dyn Plugin>, String> {
        let at = self.loads.iter().position(|(id, _)| *id == entry.id).ok_or_else(|| format!("{} is not in the fixture", entry.id))?;
        match &self.loads[at].1 {
            Load::Failed(why) => Err(why.clone()),
            Load::Live | Load::Stopped(_) => Ok(Box::new(Silent(at as u64 + 1))),
        }
    }
}

/// The host the fixture describes: editors open as `open` says, copies stop as their `load` says.
struct FixtureHost {
    loads: Vec<Load>,
    open: Result<(), String>,
    opened: Vec<u64>,
}

impl PluginHost for FixtureHost {
    fn idle(&mut self) {}

    fn open_editor(&mut self, handle: u64, _: &str) -> Result<(), String> {
        self.open.clone()?;
        self.opened.push(handle);
        Ok(())
    }

    fn editor_open(&self, handle: u64) -> bool {
        self.opened.contains(&handle)
    }

    fn stopped(&self, handle: u64) -> Option<String> {
        match self.loads.get(usize::try_from(handle).ok()?.checked_sub(1)?)? {
            Load::Stopped(why) => Some(why.clone()),
            _ => None,
        }
    }
}

fn text<'a>(entry: &'a Value, field: &str) -> &'a str {
    entry.get(field).and_then(Value::as_str).unwrap_or_default()
}

/// Drive the demo's installed instrument through the same host and renderer as a real load.
/// Each snapshot process gets one loader. No installed plugin is opened.
pub fn native_instance(app: &mut LoopcraftApp, mode: &str) -> Result<(), String> {
    let project = app.session.project.clone();
    let mut entries = project.hosted();
    let entry = entries.next().filter(|_| entries.next().is_none()).ok_or("expected one hosted instrument")?;
    let load = match mode {
        "loading" | "ready" | "open-error" => Load::Live,
        "load-error" => Load::Failed("The instrument could not be loaded".into()),
        "stopped" => Load::Stopped("The instrument stopped responding".into()),
        _ => return Err("unknown instrument state".into()),
    };
    if !hosted::set_loader(Box::new(FixtureLoader { loads: vec![(entry.id.clone(), load.clone())] })) {
        return Err("a plugin loader is already installed".into());
    }
    let open = if mode == "open-error" { Err("The editor could not open".into()) } else { Ok(()) };
    app.attach_plugin_host(Box::new(FixtureHost { loads: vec![load], open, opened: Vec::new() }));
    let mut hosts = Hosts::default();
    if mode != "loading" {
        let rate = app.session.with_renderer(|r| r.sample_rate());
        hosts = Hosts::build(&project, rate, &hosts);
    }
    drop(app.session.with_renderer(|r| r.set_hosts(std::sync::Arc::new(hosts))));
    Ok(())
}

/// The host the fixture describes, or `None` for a `null` spec.
pub fn install(spec: &serde_json::Value) -> Option<Box<dyn PluginHost>> {
    if spec.is_null() {
        return None;
    }
    let entries = spec.get("found").and_then(Value::as_array).cloned().unwrap_or_default();
    let found: Vec<Found> = entries
        .iter()
        .enumerate()
        .map(|(n, entry)| {
            let format = if text(entry, "format").eq_ignore_ascii_case("vst3") { Format::Vst3 } else { Format::Clap };
            let name = text(entry, "name").to_string();
            Found {
                format,
                path: format!("/fixture/{name}.{}", if format == Format::Vst3 { "vst3" } else { "clap" }),
                id: format!("fixture-{n}"),
                name,
                vendor: text(entry, "vendor").to_string(),
                instrument: entry.get("instrument").and_then(Value::as_bool).unwrap_or(false),
            }
        })
        .collect();
    let answers: Vec<Load> =
        spec.get("load").and_then(Value::as_array).map(|loads| loads.iter().map(|l| Load::parse(l.as_str().unwrap_or("live"))).collect()).unwrap_or_default();
    let loads: Vec<Load> = (0..found.len()).map(|n| answers.get(n).cloned().unwrap_or(Load::Live)).collect();
    let skipped: Vec<String> =
        spec.get("skipped").and_then(Value::as_array).map(|list| list.iter().filter_map(|s| s.as_str().map(str::to_string)).collect()).unwrap_or_default();

    // The scanner does nothing, so a scan that began stays busy.
    hosting::set_scanner(Box::new(|_| {}));
    match spec.get("scan").and_then(Value::as_str).unwrap_or("idle") {
        "done" => hosting::finish_scan(found.clone(), skipped),
        "busy" => {
            hosting::set_installed(found.clone());
            hosting::start_scan(Vec::new());
        }
        _ => hosting::set_installed(found.clone()),
    }
    let ids: Vec<(String, Load)> = found.iter().map(|f| f.id.clone()).zip(loads.iter().cloned()).collect();
    hosted::set_loader(Box::new(FixtureLoader { loads: ids }));

    let open = match spec.get("open").and_then(Value::as_str) {
        Some(answer) => match answer.split_once(':') {
            Some(("err", why)) => Err(why.to_string()),
            _ => Ok(()),
        },
        None => Ok(()),
    };
    Some(Box::new(FixtureHost { loads, open, opened: Vec::new() }))
}
