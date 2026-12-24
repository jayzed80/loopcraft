//! Developer tasks: `cargo xtask <ci | layers | assets | wasm | parity [--check] | manual [--check] | version [x.y.z] | ico | icns>`.

mod icons;

use std::path::{Path, PathBuf};
use std::process::Command;

type Outcome = Result<(), String>;

/// Dependency layers: a crate may depend only on crates in lower layers, and nothing below the UI
/// layer may touch a windowing, dialog or audio-device crate.
const LAYERS: &[(&str, u8)] =
    &[("dsp", 0), ("midi", 0), ("project", 1), ("audio", 2), ("audiofile", 2), ("engine", 3), ("automation", 4), ("plugins", 4), ("ui-egui", 5)];
const UI_ONLY: &[&str] = &["egui", "eframe", "winit", "cpal", "wgpu"];
const UI_LAYER: u8 = 5;
/// Crates that must build for the web.
const WASM_CRATES: &[&str] = &["dsp", "midi", "project", "audio", "audiofile", "engine", "ui-egui", "web"];
/// Directories holding bundled or published assets; each asset needs a `.attribution` sidecar and
/// a line in ATTRIBUTION.md.
const ASSET_DIRS: &[&str] = &["assets", "docs/brand", "docs/images", "docs/manual/images", "packaging/macos/dmg"];
const NOT_ASSETS: &[&str] = &["attribution", "md", "txt", "sh", "py"];

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).parent().map(Path::to_path_buf).unwrap_or_default()
}

fn run(program: &str, args: &[&str]) -> Outcome {
    println!("> {program} {}", args.join(" "));
    let status = Command::new(program).args(args).current_dir(root()).status().map_err(|e| format!("{program}: {e}"))?;
    if status.success() { Ok(()) } else { Err(format!("`{program} {}` failed", args.join(" "))) }
}

fn read(path: &Path) -> Result<String, String> {
    std::fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))
}

/// Dependency names in a manifest's `[dependencies]` (not dev- or build-dependencies).
fn dependencies(manifest: &str) -> Vec<String> {
    let mut deps = Vec::new();
    let mut in_deps = false;
    for line in manifest.lines().map(str::trim) {
        if line.starts_with('[') {
            in_deps = line == "[dependencies]" || (line.starts_with("[target.") && line.ends_with(".dependencies]"));
        } else if in_deps && let Some((name, _)) = line.split_once('=') {
            deps.push(name.trim().to_string());
        }
    }
    deps
}

fn layers() -> Outcome {
    let mut problems = Vec::new();
    for (name, layer) in LAYERS {
        for dep in dependencies(&read(&root().join("crates").join(name).join("Cargo.toml"))?) {
            if let Some(other) = dep.strip_prefix("loopcraft-") {
                match LAYERS.iter().find(|(n, _)| *n == other) {
                    Some((_, l)) if l < layer => {}
                    Some((_, l)) => problems.push(format!("{name} (layer {layer}) depends on {other} (layer {l})")),
                    None => problems.push(format!("{name} depends on {dep}, which has no layer in xtask")),
                }
            } else if *layer < UI_LAYER && UI_ONLY.contains(&dep.as_str()) {
                problems.push(format!("{name} (layer {layer}) depends on the UI-only crate {dep}"));
            }
        }
    }
    for entry in std::fs::read_dir(root().join("crates")).map_err(|e| e.to_string())?.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if !LAYERS.iter().any(|(n, _)| *n == name) {
            problems.push(format!("crates/{name} has no layer in xtask"));
        }
    }
    if !problems.is_empty() {
        return Err(problems.join("\n"));
    }
    println!("layers: ok");
    Ok(())
}

fn files_under(dir: &Path, out: &mut Vec<PathBuf>) {
    for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let path = entry.path();
        if path.is_dir() { files_under(&path, out) } else { out.push(path) }
    }
}

fn assets() -> Outcome {
    let index = read(&root().join("ATTRIBUTION.md"))?;
    let mut problems = Vec::new();
    let mut count = 0;
    for dir in ASSET_DIRS {
        let mut files = Vec::new();
        files_under(&root().join(dir), &mut files);
        for file in files.iter().filter(|f| !NOT_ASSETS.contains(&f.extension().and_then(|e| e.to_str()).unwrap_or(""))) {
            count += 1;
            let rel = file.strip_prefix(root()).unwrap_or(file).to_string_lossy().replace('\\', "/");
            let sidecar = PathBuf::from(format!("{}.attribution", file.display()));
            match read(&sidecar) {
                Err(_) => problems.push(format!("{rel}: no .attribution sidecar")),
                Ok(text) => {
                    for field in ["asset:", "author:", "source:", "license:"] {
                        if !text.lines().any(|l| l.starts_with(field) && l.len() > field.len() + 1) {
                            problems.push(format!("{rel}.attribution: missing '{field}'"));
                        }
                    }
                }
            }
            if !index.contains(&rel) {
                problems.push(format!("{rel}: not listed in ATTRIBUTION.md"));
            }
        }
    }
    if !problems.is_empty() {
        return Err(problems.join("\n"));
    }
    println!("assets: {count} assets, all attributed");
    Ok(())
}

fn wasm() -> Outcome {
    let mut args = vec!["check", "--target", "wasm32-unknown-unknown"];
    let packages: Vec<String> = WASM_CRATES.iter().map(|c| format!("loopcraft-{c}")).collect();
    for p in &packages {
        args.extend(["-p", p]);
    }
    run("cargo", &args)
}

fn parity(check: bool) -> Outcome {
    let path = root().join("docs/parity.md");
    let report = loopcraft_engine::catalog::report();
    let (live, total) = loopcraft_engine::catalog::parity();
    if check {
        // Line endings differ by checkout; the content must not.
        let on_disk = read(&path)?.replace("\r\n", "\n");
        if on_disk != report {
            return Err("docs/parity.md is stale: run `cargo xtask parity`".into());
        }
    } else {
        std::fs::write(&path, &report).map_err(|e| format!("{}: {e}", path.display()))?;
    }
    println!("parity: {live}/{total} menu actions live");
    Ok(())
}

/// A number as the tables show it: no trailing zeros.
fn num(v: f32) -> String {
    let text = format!("{v:.3}");
    text.trim_end_matches('0').trim_end_matches('.').to_string()
}

/// One section per plugin kind: its parameter table, straight from `PluginKind::params`, and its
/// factory presets.
fn plugin_tables(title: &str, generators: bool) -> String {
    use loopcraft_project::PluginKind;
    let mut out = format!("# {title}\n\nGenerated by `cargo xtask manual` from the parameter tables in `crates/project/src/plugins.rs`. Do not edit.\n");
    for kind in PluginKind::ALL.iter().filter(|k| k.is_generator() == generators) {
        out += &format!("\n## {}\n\nPlugin id `{}`.\n\n| Parameter | Id | Range | Unit | Default |\n|---|---|---|---|---|\n", kind.label(), kind.id());
        // A kit's sixteen pads have the same settings: the first stands for them all.
        let pads = *kind == PluginKind::DrumPads;
        for p in kind.params().iter().filter(|p| !pads || !p.id.starts_with("pad") || p.id.starts_with("pad1_")) {
            // A unit, where the table gives one, is in brackets at the end of the name.
            let (name, unit) = p.name.strip_suffix(')').and_then(|n| n.rsplit_once(" (")).unwrap_or((p.name, ""));
            let (range, default) = if p.choices.is_empty() {
                (format!("{} to {}", num(p.min), num(p.max)), num(p.default))
            } else {
                (p.choices.join(", "), p.choices.get(p.default as usize).copied().unwrap_or_default().to_string())
            };
            out += &format!("| {name} | `{}` | {range} | {unit} | {default} |\n", p.id);
        }
        if pads {
            out += "\nPads 2 to 16 have the settings of pad 1, under `pad2_` to `pad16_`.\n";
        }
        let presets: Vec<&str> = loopcraft_engine::presets::of(*kind).map(|p| p.name).collect();
        if !presets.is_empty() {
            out += &format!("\nFactory presets: {}.\n", presets.join(", "));
        }
    }
    out
}

/// Every command with its default shortcut, in the order of the command table.
fn shortcut_table() -> String {
    let mut out = String::from(
        "# Commands and default shortcuts\n\nGenerated by `cargo xtask manual` from the command table. Do not edit.\n\n| Command id | Label | Menu | Default shortcut |\n|---|---|---|---|\n",
    );
    for c in loopcraft_engine::COMMANDS.iter() {
        out += &format!("| `{}` | {} | {} | {} |\n", c.id, c.label, c.menu.replace('/', " ▸ "), c.shortcut);
    }
    out
}

/// The generated tables of the user manual (`docs/manual/_generated`), written or, with `check`,
/// compared with what is on disk.
fn manual(check: bool) -> Outcome {
    let dir = root().join("docs/manual/_generated");
    let pages = [
        ("instruments.md", plugin_tables("Instrument parameters", true)),
        ("effects.md", plugin_tables("Effect parameters", false)),
        ("shortcuts.md", shortcut_table()),
    ];
    for (name, page) in &pages {
        let path = dir.join(name);
        if check {
            if read(&path)?.replace("\r\n", "\n") != *page {
                return Err(format!("docs/manual/_generated/{name} is stale: run `cargo xtask manual`"));
            }
        } else {
            std::fs::create_dir_all(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
            std::fs::write(&path, page).map_err(|e| format!("{}: {e}", path.display()))?;
        }
    }
    println!("manual: {} generated pages {}", pages.len(), if check { "up to date" } else { "written" });
    Ok(())
}

/// Prints the workspace version, or sets it (the release name and the in-app version follow it).
fn version(new: Option<&str>) -> Outcome {
    let path = root().join("Cargo.toml");
    let manifest = read(&path)?;
    let start = manifest.find("[workspace.package]").ok_or("no [workspace.package] in Cargo.toml")?;
    let line_start = manifest[start..].find("version = \"").map(|i| start + i).ok_or("no workspace version")?;
    let value_start = line_start + "version = \"".len();
    let value_end = manifest[value_start..].find('"').map(|i| value_start + i).ok_or("unterminated version")?;
    match new {
        None => println!("{}", &manifest[value_start..value_end]),
        Some(v) => {
            let v = v.trim_start_matches('v');
            // MAJOR.MINOR.PATCH plus an optional pre-release tag (0.2.0-rc.1), as the release workflow passes.
            let (core, pre) = v.split_once('-').map_or((v, None), |(core, pre)| (core, Some(pre)));
            let core_ok = core.split('.').count() == 3 && core.split('.').all(|n| n.parse::<u32>().is_ok());
            let pre_ok = pre.is_none_or(|p| p.split('.').all(|id| !id.is_empty() && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')));
            if !(core_ok && pre_ok) {
                return Err(format!("'{v}' is not a version like 0.2.0 or 0.2.0-rc.1"));
            }
            std::fs::write(&path, format!("{}{v}{}", &manifest[..value_start], &manifest[value_end..])).map_err(|e| e.to_string())?;
            // Offline first (no dependency upgrades, no network); a fresh CI checkout has no registry cache.
            run("cargo", &["update", "--workspace", "--offline"]).or_else(|_| run("cargo", &["update", "--workspace"]))?;
            println!("version set to {v}");
        }
    }
    Ok(())
}

fn ci() -> Outcome {
    run("cargo", &["fmt", "--all", "--check"])?;
    run("cargo", &["clippy", "--workspace", "--all-targets", "--", "-D", "warnings"])?;
    run("cargo", &["test", "--workspace"])?;
    layers()?;
    assets()?;
    wasm()?;
    parity(true)?;
    manual(true)
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let result = match args.first().map(String::as_str) {
        Some("ci") => ci(),
        Some("layers") => layers(),
        Some("assets") => assets(),
        Some("wasm") => wasm(),
        Some("parity") => parity(args.get(1).is_some_and(|a| a == "--check")),
        Some("manual") => manual(args.get(1).is_some_and(|a| a == "--check")),
        Some("version") => version(args.get(1).map(String::as_str)),
        Some(format @ ("ico" | "icns")) => icons::run(format, args.get(1..).unwrap_or_default()),
        _ => Err("usage: cargo xtask <ci | layers | assets | wasm | parity [--check] | manual [--check] | version [x.y.z] | ico|icns <out> <in.png>…>".into()),
    };
    if let Err(e) = result {
        eprintln!("{e}");
        std::process::exit(1);
    }
}
