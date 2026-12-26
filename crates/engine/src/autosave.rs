//! Crash recovery. While a project has unsaved changes, the session keeps a copy in the user's
//! data folder; a clean save, a clean exit or a new project removes it. If the copy is still there
//! at start-up, the last session did not end cleanly and its work can be recovered. Each session
//! writes a copy of its own and removes no other, so work that was offered and not answered, or that
//! another window has open, stays. Each changed copy of a project that has a file is also kept among
//! its backups (see [`crate::workspace`]).

use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use loopcraft_project::Project;
use serde_json::{Value, json};

use crate::commands::{Command, cmd, no_history};
use crate::scope::{self, Scoped};
use crate::{Error, Result, Session};

pub const COMMANDS: &[Command] = &[
    no_history(cmd("file.recover", "Recover unsaved work", "", "", "", |s, _| {
        let path = s.recovery_copy();
        let project = path.as_deref().and_then(read).ok_or_else(|| Error::NotFound("nothing to recover".into()))?;
        // The copy being recovered stays on disk, even when this session wrote it.
        (s.autosaved, s.copy) = (None, None);
        let warnings = s.replace_project(project, None);
        // Recovered work has never been saved anywhere the user chose, and its copy is still on disk.
        s.dirty = true;
        (s.autosaved, s.copy) = (Some(s.revision), path);
        Ok(json!({"warnings": warnings}))
    })),
    cmd("file.discardRecovery", "Discard recovered work", "", "", "", |s, _| {
        if let Some(path) = s.recovery_copy() {
            // This session's next copy finds itself a name again: another may have taken this one.
            s.copy.take_if(|copy| *copy == path);
            remove(&path);
        }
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

/// The name of the `n`th recovery copy: `autosave.loopproj`, `autosave-2.loopproj` and so on.
fn name(n: u32) -> String {
    if n < 2 { "autosave.loopproj".into() } else { format!("autosave-{n}.loopproj") }
}

/// Whether [`name`] gives this name.
fn is_copy(file: &str) -> bool {
    let number = file.strip_prefix("autosave").and_then(|rest| rest.strip_suffix(".loopproj"));
    number.is_some_and(|n| n.is_empty() || n.strip_prefix('-').is_some_and(|n| n.parse::<u32>().is_ok()))
}

fn read(path: &Path) -> Option<Project> {
    Project::from_json(&crate::read_file(path).ok()?).ok()
}

/// The newest recovery copy that can be read.
fn newest() -> Option<(PathBuf, Project)> {
    let files = std::fs::read_dir(data_dir()?).ok()?.flatten().filter(|file| file.file_name().to_str().is_some_and(is_copy));
    let mut copies: Vec<_> = files.map(|file| (file.metadata().and_then(|m| m.modified()).ok(), file.path())).collect();
    copies.sort();
    copies.into_iter().rev().find_map(|(_, path)| read(&path).map(|project| (path, project)))
}

/// The project left behind by a session that did not end cleanly, if any: the newest.
pub fn recovery() -> Option<Project> {
    Some(newest()?.1)
}

fn remove(path: &Path) {
    // Already gone is fine; anything else leaves a stale copy the next start will offer.
    let _ = std::fs::remove_file(path);
}

/// Takes the first free name in `dir` for a copy, so that no other session writes over it.
fn claim(dir: &Path) -> std::io::Result<PathBuf> {
    let mut n = 1;
    loop {
        let path = dir.join(name(n));
        match std::fs::File::create_new(&path) {
            Ok(_) => return Ok(path),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => n += 1,
            Err(e) => return Err(e),
        }
    }
}

impl Session {
    /// The work to offer at start-up, and how long ago its copy was written: zero when the file
    /// system keeps no time for it, or the clock is behind that time. `file.recover` and
    /// `file.discardRecovery` go on to act on this copy, whatever other sessions write meanwhile.
    pub fn offer_recovery(&mut self) -> Option<(Project, Duration)> {
        let (path, project) = newest()?;
        let written = std::fs::metadata(&path).and_then(|m| m.modified()).ok();
        self.offered = Some(path);
        // The clock is read only once the file has a time, so a target without files never reads it.
        Some((project, written.and_then(|at| SystemTime::now().duration_since(at).ok()).unwrap_or_default()))
    }

    /// The copy a recovery command is about: the one offered, then this session's own, then the newest.
    fn recovery_copy(&mut self) -> Option<PathBuf> {
        self.offered.take().or_else(|| self.copy.clone()).or_else(|| Some(newest()?.0))
    }

    /// Removes this session's recovery copy, if it wrote or adopted one (after a save, on a clean
    /// exit). A copy that was offered and not answered stays for the next start.
    pub fn clear_autosave(&mut self) {
        self.autosaved = None;
        if let Some(path) = self.copy.take() {
            remove(&path);
        }
    }

    /// Writes the recovery copy if the project has unsaved changes it doesn't hold yet. Hosts
    /// call this every few seconds; it returns whether it wrote.
    pub fn autosave(&mut self) -> Result<bool> {
        if !self.dirty || self.autosaved == Some(self.revision) {
            return Ok(false);
        }
        let dir = data_dir().ok_or_else(|| Error::Io("no user data folder for the recovery copy".into()))?;
        let io = |e: std::io::Error| Error::Io(format!("{}: {e}", dir.display()));
        std::fs::create_dir_all(&dir).map_err(io)?;
        let path = match &self.copy {
            Some(path) => path.clone(),
            None => self.copy.insert(claim(&dir).map_err(io)?).clone(),
        };
        let io = |e: std::io::Error| Error::Io(format!("{}: {e}", path.display()));
        crate::hosting::store_states(self);
        let json = serde_json::to_vec(&*self.project).map_err(|e| Error::Io(e.to_string()))?;
        craft_atomic::atomic_write(&path, &json).map_err(io)?;
        self.autosaved = Some(self.revision);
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
        s.execute("transport.tempo", &json!({"bpm": 97})).unwrap();
        assert!(s.autosave().unwrap());
        s.execute("file.new", &json!({})).unwrap();
        assert!(recovery().is_none() && s.autosaved.is_none());
        // Recovering this session's own copy keeps it on disk until the work is saved.
        s.execute("transport.tempo", &json!({"bpm": 96})).unwrap();
        assert!(s.autosave().unwrap());
        s.execute("file.recover", &json!({})).unwrap();
        assert_eq!(recovery().unwrap().tempo, 96.0);
        s.clear_autosave();

        std::fs::write(dir.join("autosave.loopproj"), b"{ damaged").unwrap();
        assert!(recovery().is_none(), "a damaged copy is ignored, not fatal");
        // A copy a newer LoopCraft left, with an instrument this one does not know, is still offered.
        let mut newer = serde_json::to_value(Project::default()).unwrap();
        newer["version"] = json!(loopcraft_project::VERSION + 1);
        newer["channels"][0]["plugin"]["kind"] = json!("future-synth");
        newer["tempo"] = json!(95.0);
        std::fs::write(dir.join("autosave.loopproj"), serde_json::to_vec(&newer).unwrap()).unwrap();
        assert_eq!(recovery().map(|project| project.tempo), Some(95.0), "the copy of a newer version is offered");
        std::fs::remove_file(dir.join("autosave.loopproj")).unwrap();
        std::fs::remove_file(saved.with_extension("loopproj")).unwrap();
    }

    #[test]
    fn a_session_removes_and_replaces_no_copy_but_its_own() {
        let working = |bpm: f64| {
            let mut s = Session::default();
            s.execute("transport.tempo", &json!({"bpm": bpm})).unwrap();
            assert!(s.autosave().unwrap());
            s
        };
        // Two windows at once: each saves its own work, and the other's copy stays.
        let (mut first, mut second) = (working(91.0), working(92.0));
        first.clear_autosave();
        assert_eq!(recovery().unwrap().tempo, 92.0);
        second.clear_autosave();
        assert!(recovery().is_none());

        // Work left behind is offered and not answered; the session goes on to other work and crashes.
        drop(working(93.0));
        let left = data_dir().unwrap().join("autosave.loopproj");
        let hour_ago = SystemTime::now() - Duration::from_secs(3600);
        std::fs::File::options().write(true).open(&left).unwrap().set_modified(hour_ago).unwrap();
        let mut dismissed = Session::default();
        let (project, age) = dismissed.offer_recovery().unwrap();
        assert!(project.tempo == 93.0 && age >= Duration::from_secs(3600));
        dismissed.execute("transport.tempo", &json!({"bpm": 94})).unwrap();
        assert!(dismissed.autosave().unwrap());
        drop(dismissed);

        // The newer work is offered first. The answer is about what was offered, though another window
        // has written since, and the older work is there for the start after.
        let mut next = Session::default();
        assert_eq!(next.offer_recovery().unwrap().0.tempo, 94.0);
        let mut other = working(95.0);
        next.execute("file.recover", &json!({})).unwrap();
        assert_eq!(next.project.tempo, 94.0);
        next.clear_autosave();
        other.clear_autosave();
        let mut last = Session::default();
        assert_eq!(last.offer_recovery().unwrap().0.tempo, 93.0);
        last.execute("file.discardRecovery", &json!({})).unwrap();
        assert!(recovery().is_none());
    }
}
