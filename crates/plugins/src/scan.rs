//! Looking for installed plugins without risking the app: each plugin file is opened by a short
//! process of its own (the app started again with `--scan-plugin <file>`, [`answer`]), so that a
//! file whose code crashes, hangs or calls `abort` as it loads is left out and the app carries on.
//! What each file held is kept in a cache by its path, size and time of change, so that a file
//! looked at before is not opened again until it changes.

use std::collections::HashMap;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::time::{Duration, Instant, UNIX_EPOCH};

use loopcraft_engine::hosting::Found;
use loopcraft_project::Format;
use serde::{Deserialize, Serialize};

use crate::{clap, vst3};

/// How long one file may take to be looked at before it is given up on.
const PATIENCE: Duration = Duration::from_secs(30);
/// The cache's own version: a cache of another is started again. 2: builds before it cached VST3
/// bundles as crashed that only crashed as they were let go.
const VERSION: u32 = 2;

/// What one file held when it was last looked at.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Entry {
    pub path: String,
    pub size: u64,
    pub modified: u64,
    pub found: Vec<Found>,
    /// Why it was left out, if it was.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

#[derive(Default, Serialize, Deserialize)]
struct Cache {
    version: u32,
    entries: Vec<Entry>,
}

/// The size and time of change that tell whether a file changed since it was looked at.
fn stamp(path: &Path) -> Option<(u64, u64)> {
    // A bundle (a folder) changes with the binary inside; its own times say little, so its biggest
    // file is taken for it.
    let meta = std::fs::metadata(path).ok()?;
    let modified = |m: &std::fs::Metadata| m.modified().ok().and_then(|t| t.duration_since(UNIX_EPOCH).ok()).map_or(0, |d| d.as_secs());
    if meta.is_file() {
        return Some((meta.len(), modified(&meta)));
    }
    let mut newest = (0, modified(&meta));
    let mut open = vec![(path.to_path_buf(), 0)];
    while let Some((dir, depth)) = open.pop() {
        for item in std::fs::read_dir(&dir).into_iter().flatten().flatten() {
            let Ok(m) = item.metadata() else { continue };
            if m.is_dir() && depth < 6 {
                open.push((item.path(), depth + 1));
            } else if m.is_file() {
                newest = (newest.0.max(m.len()), newest.1.max(modified(&m)));
            }
        }
    }
    Some(newest)
}

/// The plugins one file offers, opened in this process. What the scanning process runs.
pub fn look_inside(path: &Path) -> Result<Vec<Found>, String> {
    let is_vst3 = path.extension().is_some_and(|ext| ext.eq_ignore_ascii_case("vst3"));
    let text = path.to_string_lossy().into_owned();
    if is_vst3 {
        return vst3_found(vst3::Module::open(path)?, &text);
    }
    let lib = clap::Library::open(path)?;
    Ok(lib
        .plugins
        .iter()
        .map(|d| Found { format: Format::Clap, path: text.clone(), id: d.id.clone(), name: d.name.clone(), vendor: d.vendor.clone(), instrument: d.instrument })
        .collect())
}

/// The classes `module`, the bundle at `path`, offers, once it is let go. One that crashes as it is
/// let go is left out, as one that crashes this process is.
pub(crate) fn vst3_found(module: Arc<vst3::Module>, path: &str) -> Result<Vec<Found>, String> {
    let found = module
        .plugins
        .iter()
        .map(|d| Found {
            format: Format::Vst3,
            path: path.to_string(),
            id: d.id.clone(),
            name: d.name.clone(),
            vendor: d.vendor.clone(),
            instrument: d.instrument,
        })
        .collect();
    vst3::Module::close(module)?;
    Ok(found)
}

/// What the scanning process prints for `path`: one line of JSON, the plugins or why there are none.
pub fn answer(path: &Path) -> String {
    reply(look_inside(path))
}

/// The line of JSON that says what a file was found to offer.
pub(crate) fn reply(looked: Result<Vec<Found>, String>) -> String {
    let answer = match looked {
        Ok(found) => serde_json::json!({"found": found}),
        Err(why) => serde_json::json!({"error": why}),
    };
    answer.to_string()
}

/// Reads what a scanning process printed: its last line of JSON.
pub(crate) fn read_answer(out: &str) -> Result<Vec<Found>, String> {
    let line = out.lines().rev().find(|l| l.trim_start().starts_with('{')).ok_or("the plugin file gave no answer")?;
    let value: serde_json::Value = serde_json::from_str(line).map_err(|e| format!("the answer could not be read: {e}"))?;
    if let Some(why) = value.get("error").and_then(serde_json::Value::as_str) {
        return Err(why.to_string());
    }
    serde_json::from_value(value.get("found").cloned().unwrap_or_default()).map_err(|e| format!("the answer could not be read: {e}"))
}

/// Looks inside `path` with `exe --scan-plugin <path>`, giving up after [`PATIENCE`].
fn ask(exe: &Path, path: &Path) -> Result<Vec<Found>, String> {
    let name = path.display();
    let mut child = Command::new(exe)
        .arg("--scan-plugin")
        .arg(path)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| format!("{name}: could not be looked at ({e})"))?;
    let mut out = child.stdout.take();
    // Read on a thread of its own, so that a plugin that prints a lot cannot fill the pipe and stall.
    let reader = std::thread::spawn(move || {
        let mut text = String::new();
        if let Some(out) = out.as_mut() {
            let _ = out.take(1 << 20).read_to_string(&mut text);
        }
        text
    });
    let began = Instant::now();
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if began.elapsed() > PATIENCE => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(format!("{name} took too long to load and was left out"));
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(25)),
            Err(e) => return Err(format!("{name}: {e}")),
        }
    };
    let text = reader.join().unwrap_or_default();
    match read_answer(&text) {
        Ok(found) => Ok(found),
        Err(_) if !status.success() => Err(format!("{name} crashed as it loaded and was left out")),
        Err(why) => Err(format!("{name}: {why}")),
    }
}

/// Every plugin file in the standard folders and `more`.
pub fn candidates(more: &[PathBuf]) -> Vec<PathBuf> {
    let mut clap_dirs = clap::folders();
    clap_dirs.extend(more.iter().cloned());
    let mut vst3_dirs = vst3::folders();
    vst3_dirs.extend(more.iter().cloned());
    let mut all = clap::files(&clap_dirs);
    all.extend(vst3::files(&vst3_dirs));
    all.sort();
    all.dedup();
    all
}

/// Looks for the installed plugins in the standard folders and `more`, each file in a process of
/// its own (`exe`), and those unchanged since `cache` last saw them not again. Answers what was
/// found, sorted by name, and why the files left out were.
pub fn scan(exe: &Path, more: &[PathBuf], cache: Option<&Path>) -> (Vec<Found>, Vec<String>) {
    scan_files(|path| ask(exe, path), candidates(more), cache)
}

/// [`scan`] of exactly `files`, without the standard folders, each looked at by `look`.
pub(crate) fn scan_files(look: impl Fn(&Path) -> Result<Vec<Found>, String>, files: Vec<PathBuf>, cache: Option<&Path>) -> (Vec<Found>, Vec<String>) {
    let kept: HashMap<String, Entry> = cache
        .and_then(|path| std::fs::read(path).ok())
        .and_then(|bytes| serde_json::from_slice::<Cache>(&bytes).ok())
        .filter(|c| c.version == VERSION)
        .map(|c| c.entries.into_iter().map(|e| (e.path.clone(), e)).collect())
        .unwrap_or_default();
    let mut entries = Vec::new();
    for path in files {
        let Some((size, modified)) = stamp(&path) else { continue };
        let text = path.to_string_lossy().into_owned();
        let entry = match kept.get(&text).filter(|e| e.size == size && e.modified == modified) {
            Some(entry) => entry.clone(),
            None => match look(&path) {
                Ok(found) => Entry { path: text, size, modified, found, error: None },
                Err(why) => Entry { path: text, size, modified, found: Vec::new(), error: Some(why) },
            },
        };
        entries.push(entry);
    }
    if let Some(path) = cache {
        let cache = Cache { version: VERSION, entries: entries.clone() };
        if let Ok(bytes) = serde_json::to_vec(&cache) {
            let tmp = path.with_extension("tmp");
            if let Some(dir) = path.parent() {
                let _ = std::fs::create_dir_all(dir);
            }
            let _ = std::fs::write(&tmp, bytes).and_then(|()| std::fs::rename(&tmp, path));
        }
    }
    let mut found: Vec<Found> = entries.iter().flat_map(|e| e.found.iter().cloned()).collect();
    found.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()).then(a.vendor.cmp(&b.vendor)));
    let skipped = entries.into_iter().filter_map(|e| e.error).collect();
    (found, skipped)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn found(name: &str) -> Found {
        Found { format: Format::Clap, path: format!("c:/p/{name}.clap"), id: name.into(), name: name.into(), vendor: "Maker".into(), instrument: true }
    }

    #[test]
    fn an_answer_is_read_from_the_last_line_of_json() {
        let printed = format!("some plugin's own chatter\n{}\n", serde_json::json!({"found": [found("keys")]}));
        assert_eq!(read_answer(&printed), Ok(vec![found("keys")]));
        assert_eq!(read_answer("{\"error\":\"no plugin\"}"), Err("no plugin".to_string()));
        assert!(read_answer("").is_err());
        assert!(read_answer("{not json").is_err());
    }

    #[test]
    fn a_file_the_cache_saw_unchanged_is_not_looked_at_again() {
        let dir = std::env::temp_dir().join(format!("loopcraft-scan-{}", std::process::id()));
        let plugins = dir.join("plugins");
        std::fs::create_dir_all(&plugins).unwrap();
        let file = plugins.join("keys.clap");
        std::fs::write(&file, b"not really a plugin").unwrap();
        let (size, modified) = stamp(&file).unwrap();
        let cache = dir.join("plugins.json");
        let text = file.to_string_lossy().into_owned();
        let kept = Cache { version: VERSION, entries: vec![Entry { path: text.clone(), size, modified, found: vec![found("keys")], error: None }] };
        std::fs::write(&cache, serde_json::to_vec(&kept).unwrap()).unwrap();
        // The executable named does not exist: any file looked at again would be left out. Only
        // this file is scanned, not the machine's standard folders and whatever they hold.
        let (got, skipped) = scan_files(|path| ask(&dir.join("no-such-exe"), path), vec![file.clone()], Some(&cache));
        assert!(got == [found("keys")] && skipped.is_empty(), "{got:?} {skipped:?}");
        // Once it changes it is looked at again, and here that fails and says why.
        std::fs::write(&file, b"a different file now").unwrap();
        let (got, skipped) = scan_files(|path| ask(&dir.join("no-such-exe"), path), vec![file.clone()], Some(&cache));
        assert!(!got.contains(&found("keys")) && skipped.iter().any(|why| why.contains("keys.clap")), "{got:?} {skipped:?}");
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
