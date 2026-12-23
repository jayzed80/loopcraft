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
    cmd("file.discardRecovery", "Discard recovered work", "", "", "", |s, _| {
        discard(s);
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
    s.recovery_offered = None;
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

/// Declines the recovery copy: the one [`Session::offer_recovery`] offered, not one another session
/// published since. With no offer (a script), whatever copy is there.
fn discard(s: &mut Session) {
    match (s.recovery_offered.take(), path()) {
        (Some(mark), Some(path)) => clear_if_mine(&path, mark, || {}),
        _ => clear(),
    }
}

/// Holds the lock that publishing and clearing the recovery copy at `path` take, so the check of
/// whose copy it is and the removal that follows see the same copy. The system lets go of it when
/// the process ends, however it ends. `Ok(None)` where the folder's file system has no locks. Any
/// other failure (out of lock records, say) is an error even where locks work: nothing is published
/// past a removal under way.
fn lock(path: &std::path::Path) -> std::io::Result<Option<std::fs::File>> {
    #[cfg(test)]
    if REFUSE_LOCK.get() {
        return Err(std::io::Error::other("lock refused (test)"));
    }
    let file = std::fs::OpenOptions::new().create(true).truncate(false).write(true).open(path.with_extension("lock"))?;
    match file.lock() {
        Ok(()) => Ok(Some(file)),
        Err(e) if e.kind() == std::io::ErrorKind::Unsupported => Ok(None),
        Err(e) => Err(e),
    }
}

#[cfg(test)]
thread_local! {
    /// Makes [`lock`] fail as a lock can fail on a file system that has them (tests).
    static REFUSE_LOCK: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Removes the recovery copy at `path` if it is the one fingerprinted `mark`. Nothing is moved, so
/// a session stopped at any point leaves the copy where the next start looks for it. `checked`
/// runs between the check and the removal (tests).
fn clear_if_mine(path: &std::path::Path, mark: u64, checked: impl FnOnce()) {
    // Without the lock another session could publish between the check and the removal: leave the
    // copy, as a start offering discarded work loses less than one missing work nobody discarded.
    let Ok(Some(_lock)) = lock(path) else { return };
    let mine = crate::read_file(path).ok().map(|b| fingerprint(&b)) == Some(mark);
    checked();
    if mine {
        // Already gone is fine.
        let _ = std::fs::remove_file(path);
    }
}

/// Tells this published copy from every other, even one of the same project: two sessions that
/// make the same edit must not take each other's copy for their own.
fn copy_id() -> String {
    use std::hash::{BuildHasher, RandomState};
    use std::sync::atomic::{AtomicU64, Ordering};
    static NEXT: AtomicU64 = AtomicU64::new(0);
    // Seeded at random per process; the count tells this process's copies apart.
    format!("{:016x}-{}", RandomState::new().hash_one(0u8), NEXT.fetch_add(1, Ordering::Relaxed))
}

/// The recovery copy as written: the project and its [`copy_id`], which loading ignores.
#[derive(serde::Serialize)]
struct Published<'a> {
    #[serde(flatten)]
    project: &'a Project,
    recovery_copy: String,
}

impl Session {
    /// The work left behind by a session that did not end cleanly, if any, remembered as the copy
    /// `file.discardRecovery` may remove. Hosts call this to offer recovery at start-up.
    pub fn offer_recovery(&mut self) -> Option<Project> {
        let bytes = crate::read_file(path()?).ok()?;
        let project = serde_json::from_slice(&bytes).ok()?;
        self.recovery_offered = Some(fingerprint(&bytes));
        Some(project)
    }

    /// Removes this session's recovery copy, if it wrote or adopted one and the shared file still
    /// holds it rather than another session's later copy (a new project, a save, a clean exit).
    pub fn clear_autosave(&mut self) {
        self.clear_autosave_then(|| {});
    }

    /// [`Self::clear_autosave`]; `checked` runs between the check and the removal (tests).
    fn clear_autosave_then(&mut self, checked: impl FnOnce()) {
        let mark = self.autosave_mark.take();
        if let (Some(_), Some(mark), Some(path)) = (self.autosaved.take(), mark, path()) {
            clear_if_mine(&path, mark, checked);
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
        let copy = Published { project: &self.project, recovery_copy: copy_id() };
        let json = serde_json::to_vec(&copy).map_err(|e| Error::Io(e.to_string()))?;
        {
            // Not while another session checks whose copy is there. Where the file system has no
            // locks, publish anyway: a missing copy loses more than a stale one. A lock that fails
            // where locks work publishes nothing: the next interval tries again.
            let _lock = lock(&path).map_err(io)?;
            craft_atomic::atomic_write(&path, &json).map_err(io)?;
        }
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

        // Concurrent: nothing is published between A's check of whose copy is there and the removal,
        // and A stopped at that point leaves the copy where a fresh start looks for it.
        let lock_file = dir.join("autosave.lock");
        let (mut a, mut b) = (Session::default(), Session::default());
        a.execute("transport.tempo", &json!({"bpm": 93})).unwrap();
        assert!(a.autosave().unwrap());
        a.clear_autosave_then(|| {
            assert!(std::fs::File::open(&lock_file).unwrap().try_lock().is_err(), "another session could publish into the removal");
            assert_eq!(recovery().unwrap().tempo, 93.0);
        });
        assert!(recovery().is_none());
        a.execute("transport.tempo", &json!({"bpm": 92})).unwrap();
        assert!(a.autosave().unwrap());
        b.execute("transport.tempo", &json!({"bpm": 91})).unwrap();
        assert!(b.autosave().unwrap());
        a.clear_autosave_then(|| assert_eq!(recovery().unwrap().tempo, 91.0, "a stopped clear hid another session's copy"));
        assert_eq!(recovery().unwrap().tempo, 91.0);
        // Two sessions that adopted one copy and clear it in turn leave a newer copy alone.
        let (mut c, mut d) = (Session::default(), Session::default());
        c.execute("file.recover", &json!({})).unwrap();
        d.execute("file.recover", &json!({})).unwrap();
        c.execute("file.new", &json!({})).unwrap();
        assert!(recovery().is_none());
        b.execute("transport.tempo", &json!({"bpm": 90})).unwrap();
        assert!(b.autosave().unwrap());
        d.execute("file.new", &json!({})).unwrap();
        assert_eq!(recovery().unwrap().tempo, 90.0, "a stale claim removed a newer copy");
        // The same edit made in two sessions still makes two copies, each its session's own.
        clear();
        let (mut a, mut b) = (Session::default(), Session::default());
        a.execute("transport.tempo", &json!({"bpm": 89})).unwrap();
        assert!(a.autosave().unwrap());
        b.execute("transport.tempo", &json!({"bpm": 89})).unwrap();
        assert!(b.autosave().unwrap());
        a.execute("file.new", &json!({})).unwrap();
        assert!(recovery().is_some(), "an identical copy published by another session was removed");
        // A recovering session holds the copy it read, not one published after.
        clear();
        let (mut a, mut b) = (Session::default(), Session::default());
        a.execute("transport.tempo", &json!({"bpm": 91})).unwrap();
        assert!(a.autosave().unwrap());
        b.execute("transport.tempo", &json!({"bpm": 90})).unwrap();
        recover(&mut a, || assert!(b.autosave().unwrap())).unwrap();
        assert_eq!(a.project.tempo, 91.0);
        a.execute("file.new", &json!({})).unwrap();
        assert_eq!(recovery().unwrap().tempo, 90.0, "recovering took another session's copy for its own");
        clear();

        // A clean exit after a new project leaves the later copy of a session that crashed.
        let (mut a, mut b) = (Session::default(), Session::default());
        a.execute("transport.tempo", &json!({"bpm": 88})).unwrap();
        assert!(a.autosave().unwrap());
        b.execute("transport.tempo", &json!({"bpm": 87})).unwrap();
        assert!(b.autosave().unwrap());
        a.execute("file.new", &json!({})).unwrap();
        a.clear_autosave();
        let mut fresh = Session::default();
        fresh.execute("file.recover", &json!({})).unwrap();
        assert_eq!(fresh.project.tempo, 87.0, "a clean exit removed another session's copy");
        // Discarding at start-up removes the copy offered, not one published while the prompt was up.
        let mut c = Session::default();
        assert_eq!(c.offer_recovery().unwrap().tempo, 87.0);
        b.execute("transport.tempo", &json!({"bpm": 86})).unwrap();
        assert!(b.autosave().unwrap());
        c.execute("file.discardRecovery", &json!({})).unwrap();
        assert_eq!(recovery().unwrap().tempo, 86.0, "discarding removed a copy it never offered");
        let mut d = Session::default();
        assert!(d.offer_recovery().is_some());
        d.execute("file.discardRecovery", &json!({})).unwrap();
        assert!(recovery().is_none(), "discarding left the copy it offered");

        // A session that fails to take the lock while another clears its own copy publishes
        // nothing, so it never reports a copy that the removal under way then takes.
        let (mut a, mut b) = (Session::default(), Session::default());
        a.execute("transport.tempo", &json!({"bpm": 85})).unwrap();
        assert!(a.autosave().unwrap());
        b.execute("transport.tempo", &json!({"bpm": 84})).unwrap();
        a.clear_autosave_then(|| {
            REFUSE_LOCK.set(true);
            let published = b.autosave();
            REFUSE_LOCK.set(false);
            assert!(published.is_err(), "published without the lock: {published:?}");
        });
        assert!(recovery().is_none());
        assert!(b.autosave().unwrap(), "the next interval did not publish");
        assert_eq!(recovery().unwrap().tempo, 84.0);
        clear();

        std::fs::write(dir.join("autosave.loopproj"), b"{ damaged").unwrap();
        assert!(recovery().is_none(), "a damaged copy is ignored, not fatal");
        clear();
        std::fs::remove_file(saved.with_extension("loopproj")).unwrap();
    }
}
