//! Crash recovery. While a project has unsaved changes, the session keeps a copy in the user's
//! data folder; a clean save, a clean exit or a new project removes it. If the copy is still there
//! at start-up, the last session did not end cleanly and its work can be recovered. Each changed
//! copy of a project that has a file is also kept among its backups (see [`crate::workspace`]).

use std::path::PathBuf;

use loopcraft_project::Project;
use serde_json::{Value, json};

use crate::commands::{Command, cmd, no_history};
use crate::scope::{self, Scoped};
use crate::{Error, Result, Session};

pub const COMMANDS: &[Command] = &[
    no_history(cmd("file.recover", "Recover unsaved work", "", "", "", |s, _| recover(s, || {}))),
    cmd("file.discardRecovery", "Discard recovered work", "", "", "", |_, _| {
        clear();
        Ok(Value::Null)
    }),
];

static DATA_DIR: Scoped<Option<PathBuf>> = Scoped::new();

/// Overrides the folder the recovery copy is kept in (portable installs, tests).
pub fn set_data_dir(dir: PathBuf) {
    DATA_DIR.with(|data| *data = Some(dir));
}

/// Where the recovery copy lives: the folder given to [`set_data_dir`], else the platform's
/// per-user data folder.
/// LoopCraft's per-user data folder.
pub(crate) fn data_dir() -> Option<PathBuf> {
    let var = |name: &str| std::env::var_os(name).filter(|v| !v.is_empty()).map(PathBuf::from);
    DATA_DIR
        .with(|data| data.clone())
        // A test never touches the real user folder, nor another test's.
        .or_else(scope::folder)
        .or_else(|| var("LOCALAPPDATA").map(|d| d.join("LoopCraft")))
        .or_else(|| var("XDG_DATA_HOME").map(|d| d.join("loopcraft")))
        .or_else(|| {
            var("HOME").map(|h| if cfg!(target_os = "macos") { h.join("Library/Application Support/LoopCraft") } else { h.join(".local/share/loopcraft") })
        })
}

fn path() -> Option<PathBuf> {
    Some(data_dir()?.join("autosave.loopproj"))
}

/// The project left behind by a session that did not end cleanly, if any.
pub fn recovery() -> Option<Project> {
    serde_json::from_slice(&crate::read_file(path()?).ok()?).ok()
}

/// Adopts the recovery copy as this session's project. `after_read` runs once the copy is read
/// (tests publish another session's copy there).
fn recover(s: &mut Session, after_read: impl FnOnce()) -> Result<Value> {
    let bytes = path().and_then(|p| crate::read_file(p).ok());
    let project: Project = bytes.as_deref().and_then(|b| serde_json::from_slice(b).ok()).ok_or_else(|| Error::NotFound("nothing to recover".into()))?;
    after_read();
    // The copy being recovered stays on disk, even when this session wrote it.
    s.autosaved = None;
    let warnings = s.replace_project(project, None);
    // Recovered work has never been saved anywhere the user chose, and its copy is still on disk.
    s.dirty = true;
    s.autosaved = Some(s.revision);
    // The copy it loaded, not whatever the shared file holds by now.
    s.autosave_mark = bytes.as_deref().map(fingerprint);
    Ok(json!({"warnings": warnings}))
}

/// Tells one recovery copy from another written to the same file.
fn fingerprint(bytes: &[u8]) -> u64 {
    use std::hash::{DefaultHasher, Hasher};
    let mut hasher = DefaultHasher::new();
    hasher.write(bytes);
    hasher.finish()
}

/// Removes the recovery copy (after a save, on a clean exit, or when the user declines it).
pub fn clear() {
    if let Some(path) = path() {
        // Already gone is fine; anything else leaves a stale copy the next start will offer.
        let _ = std::fs::remove_file(path);
    }
}

/// Removes the recovery copy at `path` if it is the one fingerprinted `mark`. The copy is moved
/// aside before it is checked, so another session's copy published meanwhile lands at `path` and is
/// never the one deleted.
fn clear_if_mine(path: &std::path::Path, mark: u64, taken: impl FnOnce()) {
    use std::sync::atomic::{AtomicU64, Ordering};
    static NEXT: AtomicU64 = AtomicU64::new(0);
    // Named by the copy sought: sessions that share a name hold the same copy.
    let aside = path.with_extension(format!("clearing-{mark:x}-{}", NEXT.fetch_add(1, Ordering::Relaxed)));
    if std::fs::rename(path, &aside).is_err() {
        return;
    }
    taken();
    if crate::read_file(&aside).ok().map(|b| fingerprint(&b)) != Some(mark) {
        // Another session's copy: put it back, unless a still later copy has taken its place.
        if std::fs::hard_link(&aside, path).is_err() && !path.exists() {
            let _ = std::fs::rename(&aside, path);
        }
    }
    // Already gone (put back by rename) is fine.
    let _ = std::fs::remove_file(&aside);
}

impl Session {
    /// Removes this session's recovery copy, if it wrote or adopted one and the shared file still
    /// holds it rather than another session's later copy.
    pub(crate) fn clear_autosave(&mut self) {
        self.clear_autosave_then(|| {});
    }

    /// [`Self::clear_autosave`]; `taken` runs once the copy is moved aside (tests publish another
    /// session's copy there).
    fn clear_autosave_then(&mut self, taken: impl FnOnce()) {
        let mark = self.autosave_mark.take();
        if let (Some(_), Some(mark), Some(path)) = (self.autosaved.take(), mark, path()) {
            clear_if_mine(&path, mark, taken);
        }
    }

    /// Writes the recovery copy if the project has unsaved changes it doesn't hold yet. Hosts
    /// call this every few seconds; it returns whether it wrote.
    pub fn autosave(&mut self) -> Result<bool> {
        if !self.dirty || self.autosaved == Some(self.revision) {
            return Ok(false);
        }
        let path = path().ok_or_else(|| Error::Io("no user data folder for the recovery copy".into()))?;
        let io = |e: std::io::Error| Error::Io(format!("{}: {e}", path.display()));
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir).map_err(io)?;
        }
        crate::hosting::store_states(self);
        let json = serde_json::to_vec(&*self.project).map_err(|e| Error::Io(e.to_string()))?;
        craft_atomic::atomic_write(&path, &json).map_err(io)?;
        self.autosaved = Some(self.revision);
        self.autosave_mark = Some(fingerprint(&json));
        // A named project also keeps each changed copy among its backups, stamped with the time it
        // is written there. From the bytes in hand: another session may replace the shared file.
        if let Some(project) = &self.path
            && let Err(e) = crate::workspace::keep_backup(project, None, |part| std::fs::write(part, &json))
        {
            // Any revision but this one: the next interval tries again, and a save still clears the copy.
            self.autosaved = Some(self.revision.wrapping_sub(1));
            return Err(Error::Io(format!("no backup: {e}")));
        }
        Ok(true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// One test: the data folder is process-global state.
    #[test]
    fn unsaved_work_survives_and_clean_ends_leave_nothing() {
        // The crate's tests share one per-process data folder; this test owns the recovery copy in it.
        let dir = data_dir().unwrap();
        std::fs::create_dir_all(&dir).unwrap();
        clear();
        let mut s = Session::default();
        assert!(!s.autosave().unwrap(), "nothing to save for a clean project");
        assert!(recovery().is_none() && s.execute("file.recover", &json!({})).is_err());

        s.execute("transport.tempo", &json!({"bpm": 99})).unwrap();
        assert!(s.autosave().unwrap());
        assert!(!s.autosave().unwrap(), "unchanged since the last copy");
        s.execute("channel.step", &json!({"step": 3})).unwrap();
        assert!(s.autosave().unwrap());

        // The process "crashes": a new session finds the copy.
        let mut next = Session::default();
        assert_eq!(recovery().unwrap().tempo, 99.0);
        next.execute("file.recover", &json!({})).unwrap();
        assert!(next.dirty && next.project.patterns[0].step_on(1, 3) && next.path.is_none());

        // Saving cleans up; so does declining.
        let saved = dir.join("kept");
        next.execute("file.save", &json!({"path": saved.to_str().unwrap()})).unwrap();
        assert!(recovery().is_none());
        s.execute("transport.tempo", &json!({"bpm": 98})).unwrap();
        s.autosave().unwrap();
        s.execute("file.discardRecovery", &json!({})).unwrap();
        assert!(recovery().is_none());

        // Replacing the project (new, template, demo, open, revert) drops the discarded work's copy.
        for (id, params) in [("file.new", json!({})), ("file.newFromTemplate", json!({"template": "empty"})), ("file.openDemo", json!({}))] {
            s.execute("transport.tempo", &json!({"bpm": 97})).unwrap();
            assert!(s.autosave().unwrap());
            s.execute(id, &params).unwrap();
            assert!(recovery().is_none() && s.autosaved.is_none(), "{id} left the recovery copy of the work it replaced");
        }
        // Recovering this session's own copy keeps it on disk until the work is saved.
        s.execute("transport.tempo", &json!({"bpm": 96})).unwrap();
        assert!(s.autosave().unwrap());
        s.execute("file.recover", &json!({})).unwrap();
        assert_eq!(recovery().unwrap().tempo, 96.0);
        clear();

        // Another session's later copy of the shared file outlives this session's new project.
        let (mut a, mut b) = (Session::default(), Session::default());
        a.execute("transport.tempo", &json!({"bpm": 95})).unwrap();
        assert!(a.autosave().unwrap());
        b.execute("transport.tempo", &json!({"bpm": 94})).unwrap();
        assert!(b.autosave().unwrap());
        a.execute("file.new", &json!({})).unwrap();
        assert_eq!(recovery().unwrap().tempo, 94.0, "another session's recovery copy was removed");
        clear();

        // Concurrent: B publishes while A is removing its own copy...
        let (mut a, mut b) = (Session::default(), Session::default());
        a.execute("transport.tempo", &json!({"bpm": 93})).unwrap();
        assert!(a.autosave().unwrap());
        b.execute("transport.tempo", &json!({"bpm": 92})).unwrap();
        a.clear_autosave_then(|| assert!(b.autosave().unwrap()));
        assert_eq!(recovery().unwrap().tempo, 92.0, "a copy published while another was cleared was removed");
        // ...or after A has read its copy to recover it: A holds its own copy, not B's.
        clear();
        let (mut a, mut b) = (Session::default(), Session::default());
        a.execute("transport.tempo", &json!({"bpm": 91})).unwrap();
        assert!(a.autosave().unwrap());
        b.execute("transport.tempo", &json!({"bpm": 90})).unwrap();
        recover(&mut a, || assert!(b.autosave().unwrap())).unwrap();
        assert_eq!(a.project.tempo, 91.0);
        a.execute("file.new", &json!({})).unwrap();
        assert_eq!(recovery().unwrap().tempo, 90.0, "recovering took another session's copy for its own");
        // A copy taken aside by mistake goes back.
        clear_if_mine(&dir.join("autosave.loopproj"), 0, || {});
        assert_eq!(recovery().unwrap().tempo, 90.0);
        assert_eq!(std::fs::read_dir(&dir).unwrap().filter_map(|e| e.ok()).filter(|e| e.file_name().to_string_lossy().contains("clearing")).count(), 0);
        clear();

        std::fs::write(dir.join("autosave.loopproj"), b"{ damaged").unwrap();
        assert!(recovery().is_none(), "a damaged copy is ignored, not fatal");
        clear();
        std::fs::remove_file(saved.with_extension("loopproj")).unwrap();
    }
}
