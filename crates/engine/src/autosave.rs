//! Crash recovery. While a project has unsaved changes, the session keeps a copy in the user's
//! data folder; a clean save, a clean exit or a new project removes it. If the copy is still there
//! at start-up, the last session crashed or was closed without asking, and its work can be
//! recovered. Each session writes copies of its own, also of work it recovered, and removes another's
//! only once the work in it was recovered or discarded. So work that was offered and not answered
//! stays, and two windows that recover the same work each keep what they make of it. Each copy
//! is written once, to a file whose name no other copy ever had or will have ([`new_name`]): newer
//! work goes into a new file before the last is removed. A project is never saved to a copy
//! ([`is_recovery_file`]). Should another program have written to one all the same, an earlier
//! LoopCraft for instance, it is not removed ([`RecoveryCopy::remove`]). Only an earlier LoopCraft
//! uses a name again ([`take_newest`]).
//! Each changed copy of a project that has a file is also kept among its backups (see
//! [`crate::workspace`]).

use std::collections::hash_map::RandomState;
use std::fs::File;
use std::hash::{BuildHasher, DefaultHasher, Hasher};
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use craft_atomic::RenameRetry;
use loopcraft_audio::hosted::Unkept;
use loopcraft_project::{Project, VERSION};
use serde_json::{Value, json};

use crate::commands::{Command, cmd, no_history};
use crate::scope::{self, Scoped};
use crate::{Error, Result, Session};

pub const COMMANDS: &[Command] = &[
    no_history(cmd("file.recover", "Recover unsaved work", "", "", "", |s, _| {
        s.may_answer_recovery()?;
        let (copy, project) = s.recovery_copy().ok_or_else(|| Error::NotFound("nothing to recover".into()))?;
        // The copy being recovered stays on disk until the work has a new one, even when this session
        // wrote it, or was done with it and could not remove it.
        (s.autosaved, s.copy) = (None, None);
        s.stale_copies.retain(|stale| stale.path != copy.path);
        let mut warnings = s.replace_project(project, None)?;
        // Recovered work has never been saved anywhere the user chose.
        s.dirty = true;
        // It gets a copy of this session's own: another window may be recovering the same work.
        if let Err(e) = s.write_copy() {
            warnings.push(format!("The recovered work has no new recovery copy yet: {e}"));
        }
        if copy.whole {
            match s.copy {
                Some(_) => s.remove_copy(copy),
                // Until one can be written, the recovered copy is this session's.
                None => s.copy = Some(copy),
            }
        }
        Ok(json!({"warnings": warnings}))
    })),
    cmd("file.discardRecovery", "Discard recovered work", "", "", "", |s, _| {
        s.may_answer_recovery()?;
        if let Some((copy, _)) = s.recovery_copy() {
            s.copy.take_if(|own| own.path == copy.path);
            s.remove_copy(copy);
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

/// A path in `dir` for a new recovery copy, under a name that is never used again: 128 random bits,
/// as in a random UUID. Sessions need not agree on names, nor look whether one is taken.
fn new_name(dir: &Path) -> PathBuf {
    let random = || RandomState::new().build_hasher().finish();
    dir.join(format!("autosave-{:016x}{:016x}.loopproj", random(), random()))
}

/// Whether a file of this name is a recovery copy, and if so, whether the name is one of [`new_name`].
/// Earlier LoopCrafts use `autosave.loopproj`, `autosave-2.loopproj` and so on again and again.
fn is_copy(file: &str) -> Option<bool> {
    let id = file.strip_prefix("autosave")?.strip_suffix(".loopproj")?;
    let own = id.strip_prefix('-').is_some_and(|id| id.len() == 32 && id.bytes().all(|b| b.is_ascii_hexdigit()));
    let earlier = id.is_empty() || id.strip_prefix('-').is_some_and(|n| n.parse::<u32>().is_ok());
    (own || earlier).then_some(own)
}

/// Whether `path` leads to a recovery copy, or to where one would be: a project there is not the
/// user's, as it goes once its work is recovered or discarded.
pub(crate) fn is_recovery_file(path: &Path) -> bool {
    let file = crate::workspace::real(path);
    let copy = file.file_name().and_then(|name| is_copy(&name.to_str()?.to_ascii_lowercase())).is_some();
    copy && data_dir().and_then(|dir| dir.canonicalize().ok()).as_deref() == file.parent()
}

/// The folder `path` is in: the working directory for a bare name.
pub(crate) fn folder_of(path: &Path) -> Option<&Path> {
    path.parent().map(|dir| if dir.as_os_str().is_empty() { Path::new(".") } else { dir })
}

/// Tells the content of one file from another's: its length and a hash.
fn mark_of(bytes: &[u8]) -> (usize, u64) {
    let mut hash = DefaultHasher::new();
    hash.write(bytes);
    (bytes.len(), hash.finish())
}

/// A recovery copy of this session, or one it was offered.
#[derive(Clone)]
pub(crate) struct RecoveryCopy {
    /// Always one of [`new_name`]: LoopCraft writes this copy there, and nothing else.
    path: PathBuf,
    /// Of what was read from the file, or written to it.
    mark: (usize, u64),
    /// It goes once its work is recovered: the project a session makes of it has all that is in it.
    /// One of a later build may hold more, and then stays for that build.
    whole: bool,
}

impl RecoveryCopy {
    /// Whether the file is there and still has all of `project`.
    fn holds(&self, project: &Project) -> bool {
        serde_json::to_vec(project).is_ok_and(|json| has(&self.path, &json))
    }

    /// Whether the file still is what this session read or wrote. One that is gone is not.
    fn is_unchanged(&self) -> std::io::Result<bool> {
        match crate::read_file(&self.path) {
            Ok(bytes) => Ok(mark_of(&bytes) == self.mark),
            Err(e) if e.kind() == ErrorKind::NotFound => Ok(false),
            Err(e) => Err(e),
        }
    }

    /// Removes the file, unless this or another session has. One that was written to since is other
    /// work: it stays, and is offered at the next start.
    fn remove(&mut self) -> std::io::Result<()> {
        self.remove_by(|from, to| std::fs::rename(from, to))
    }

    fn remove_by(&mut self, rename: impl Fn(&Path, &Path) -> std::io::Result<()>) -> std::io::Result<()> {
        if !self.is_unchanged()? {
            return Ok(());
        }
        // Under a name that nobody else knows, nothing is written to it between a last look and the end.
        let aside = self.path.parent().map(new_name).unwrap_or_default();
        rename(&self.path, &aside)?;
        self.path = aside;
        if self.is_unchanged()? { std::fs::remove_file(&self.path) } else { Ok(()) }
    }
}

/// Whether the file at `path` is `json`, as far as it can be read.
fn has(path: &Path, json: &[u8]) -> bool {
    crate::read_file(path).is_ok_and(|there| there == json)
}

/// Reads a recovery copy. One that a newer LoopCraft wrote in a newer format, or with an instrument or
/// effect that this one does not know, is not offered: it may be the only copy, and stays for that one.
fn read(path: PathBuf) -> Option<(RecoveryCopy, Project)> {
    let bytes = crate::read_file(&path).ok()?;
    let project: Project = serde_json::from_slice(&bytes).ok()?;
    // All that an older format has is known.
    let whole = project.version < VERSION || keeps_all(&bytes, &project);
    (project.version <= VERSION).then_some((RecoveryCopy { path, mark: mark_of(&bytes), whole }, project))
}

/// Whether a session that opens `project`, read from `bytes`, has every value that is in them.
fn keeps_all(bytes: &[u8], project: &Project) -> bool {
    fn within(file: &Value, held: &Value) -> bool {
        match (file, held) {
            (Value::Object(file), Value::Object(held)) => file.iter().all(|(key, value)| held.get(key).is_some_and(|held| within(value, held))),
            (Value::Array(file), Value::Array(held)) => file.len() == held.len() && file.iter().zip(held).all(|(file, held)| within(file, held)),
            _ => file == held,
        }
    }
    let mut held = project.clone();
    held.sanitise();
    // Both from text: a number in it has fewer digits than the same one in memory.
    let held = serde_json::to_vec(&held).and_then(|held| serde_json::from_slice(&held));
    matches!((serde_json::from_slice(bytes), held), (Ok(file), Ok(held)) if within(&file, &held))
}

/// When the file at `path` was last written, if it is there and the file system can tell.
fn written(path: &Path) -> Option<SystemTime> {
    std::fs::metadata(path).and_then(|m| m.modified()).ok()
}

/// The newest recovery copy that can be read.
fn newest() -> Option<(RecoveryCopy, Project)> {
    let files = std::fs::read_dir(data_dir()?).ok()?.flatten().filter(|file| file.file_name().to_str().and_then(is_copy).is_some());
    let mut copies: Vec<_> = files.map(|file| (written(&file.path()), file.path())).collect();
    copies.sort();
    copies.into_iter().rev().find_map(|(_, path)| read(path))
}

/// The newest recovery copy that can be read, for this session to answer.
fn take_newest() -> Option<(RecoveryCopy, Project)> {
    take_newest_by(|from, to| std::fs::rename(from, to))
}

fn take_newest_by(rename: impl Fn(&Path, &Path) -> std::io::Result<()>) -> Option<(RecoveryCopy, Project)> {
    let is_own = |copy: &RecoveryCopy| copy.path.file_name().and_then(|name| is_copy(name.to_str()?)) == Some(true);
    let (copy, project) = newest()?;
    if is_own(&copy) {
        return Some((copy, project));
    }
    let taken = take_over(&copy.path, rename)
        // Another session that started at this moment was first.
        .or_else(|| newest().filter(|(copy, _)| is_own(copy)));
    // One that can't be moved is offered all the same. No file has the name it gets here, so an answer
    // removes nothing, and the next start asks again.
    taken.or_else(|| Some((RecoveryCopy { path: new_name(copy.path.parent()?), whole: false, ..copy }, project)))
}

/// Moves the copy of an earlier LoopCraft to a name of its own, then reads it. That one may still run
/// and write to `path` again: from here on that is another file, whatever is in it.
fn take_over(path: &Path, rename: impl Fn(&Path, &Path) -> std::io::Result<()>) -> Option<(RecoveryCopy, Project)> {
    let own = new_name(path.parent()?);
    craft_atomic::retry_rename(RenameRetry::platform(), || rename(path, &own)).ok()?;
    // The old name stays taken: a second earlier LoopCraft would else share it with the first.
    let _ = File::create_new(path);
    read(own)
}

/// The project left behind by a session that crashed or was closed without asking, if any: the newest.
pub fn recovery() -> Option<Project> {
    Some(newest()?.1)
}

impl Session {
    /// The work to offer at start-up, and how long ago its copy was written: zero when the file
    /// system keeps no time for it, the clock is behind that time, or the file could not be moved
    /// ([`take_newest`]). `file.recover` and `file.discardRecovery` go on to act on this copy, whatever
    /// other sessions do with the file meanwhile, and until then it is what is offered.
    pub fn offer_recovery(&mut self) -> Option<(Project, Duration)> {
        if self.offered.is_none() {
            self.offered = take_newest();
        }
        let (copy, project) = self.offered.clone()?;
        let written = written(&copy.path);
        // The clock is read only once the file has a time, so a target without files never reads it.
        Some((project, written.and_then(|at| SystemTime::now().duration_since(at).ok()).unwrap_or_default()))
    }

    /// The copy a recovery command is about, and the project in it: the one offered, then this
    /// session's own, then the newest. A file that another program wrote to since is not its own.
    fn recovery_copy(&mut self) -> Option<(RecoveryCopy, Project)> {
        self.offered.take().or_else(|| match self.copy.clone() {
            Some(own) => read(own.path).filter(|(there, _)| there.mark == own.mark),
            None => take_newest(),
        })
    }

    /// Removes this session's recovery copy, if it wrote one (after a save, on a clean
    /// exit). A copy that was offered and not answered stays for the next start.
    pub fn clear_autosave(&mut self) {
        self.autosaved = None;
        self.stale_copies.extend(self.copy.take());
        self.remove_stale_copies();
    }

    /// Opens the `project` of a recovery copy that the user chose as a file: untitled, and unsaved as
    /// once it is recovered. The copy can be this session's own, which so goes only after there is another.
    pub(crate) fn open_recovery_file(&mut self, project: Project) -> Result<Vec<String>> {
        let own = self.copy.take();
        let mut warnings = self.replace_project(project, None)?;
        self.dirty = true;
        match (self.write_copy(), own) {
            (Ok(_), own) => own.into_iter().for_each(|own| self.remove_copy(own)),
            (Err(e), own) => {
                self.copy = own;
                warnings.push(format!("The opened work has no new recovery copy yet: {e}"));
            }
        }
        Ok(warnings)
    }

    fn remove_copy(&mut self, copy: RecoveryCopy) {
        self.stale_copies.push(copy);
        self.remove_stale_copies();
    }

    /// Removes the copies this session is done with. One that another program (a virus scanner) holds
    /// on to is tried again with the next timed copy and at the exit; if it still can't go, the next
    /// start offers it.
    fn remove_stale_copies(&mut self) {
        self.stale_copies.retain_mut(|copy| copy.remove().is_err());
    }

    /// Writes the recovery copy if the project has unsaved changes it doesn't hold yet. Hosts
    /// call this every few seconds; it returns whether it wrote.
    pub fn autosave(&mut self) -> Result<bool> {
        self.remove_stale_copies();
        let held = || self.autosaved == Some(self.revision) && self.copy.as_ref().is_some_and(|copy| copy.holds(&self.project));
        if !self.dirty || held() {
            return Ok(false);
        }
        // (Save says which plugin's state is too large to keep: a copy made on a timer does not.)
        let _ = crate::hosting::store_states(self);
        self.write_copy()
    }

    /// The project could not take in work that was done: it counts as unsaved all the same.
    pub fn work_left_out(&mut self) {
        self.revision += 1;
        self.dirty = true;
    }

    /// The own editor of the installed plugin `uid` is shown: what it changes is unsaved work, though
    /// no command changed it ([`Self::take_in_plugin_edits`]). What automation changed before is not.
    pub fn plugin_editor_shown(&mut self, uid: u64) {
        // Shown again, it can have been changed since a save said that its settings are not in it.
        self.unkept_editors.remove(&uid);
        if !self.shown_editors.contains(&uid) {
            let _ = crate::hosting::store_states(self);
            self.shown_editors.insert(uid);
        }
    }

    /// Takes into the project what installed plugins hold by now, for a host about to ask whether to
    /// save or to close. A change made in a plugin's own editor makes a revision of its own. Answers a
    /// warning for each plugin whose editor was shown and whose settings the project could not take in.
    pub fn take_in_plugin_edits(&mut self) -> Vec<String> {
        if self.shown_editors.is_empty() {
            return Vec::new();
        }
        let mut unkept = crate::hosting::store_states(self);
        // The timed copy can have taken some in before.
        if std::mem::take(&mut self.uncounted_edits) {
            self.revision += 1;
        }
        unkept.retain(|(uid, _)| self.shown_editors.contains(uid));
        crate::hosting::too_large_warnings(&self.project, &unkept, "project")
    }

    /// The project took in the state of its plugins, which was that of `before`. No revision yet: a
    /// drag under way goes by that, and the timed copy takes them in too.
    pub(crate) fn plugin_states_changed(&mut self, before: &Project) {
        // The recovery copy has the states of before.
        self.autosaved = None;
        if self.edited_in_plugins(before) {
            self.edited_in_a_plugin();
        }
    }

    /// The plugins `unkept` did not give their settings. Of one whose editor was shown they may have
    /// changed, and count as unsaved work: once, since the save that follows says they are not in it.
    pub(crate) fn plugin_states_unkept(&mut self, unkept: &[(u64, Unkept)]) {
        let unkept = unkept.iter().map(|(uid, _)| *uid).filter(|uid| self.shown_editors.contains(uid)).collect();
        let counted = std::mem::replace(&mut self.unkept_editors, unkept);
        if !self.unkept_editors.is_subset(&counted) {
            self.edited_in_a_plugin();
        }
    }

    fn edited_in_a_plugin(&mut self) {
        (self.dirty, self.uncounted_edits) = (true, true);
    }

    /// Whether a plugin's state is another than in `before`, and its own editor was shown. The state
    /// of one whose editor was not is no work: automation moves it when the song only plays.
    fn edited_in_plugins(&self, before: &Project) -> bool {
        let mut states = before.hosted().zip(self.project.hosted());
        states.any(|(was, is)| was.state != is.state && self.shown_editors.contains(&is.uid))
    }

    fn write_copy(&mut self) -> Result<bool> {
        let dir = data_dir().ok_or_else(|| Error::Io("no user data folder for the recovery copy".into()))?;
        let io = |e: std::io::Error| Error::Io(format!("{}: {e}", dir.display()));
        std::fs::create_dir_all(&dir).map_err(io)?;
        let path = new_name(&dir);
        let json = serde_json::to_vec(&*self.project).map_err(|e| Error::Io(e.to_string()))?;
        let written = craft_atomic::write_new(&path, &json).map_err(io);
        let copy = RecoveryCopy { path, mark: mark_of(&json), whole: true };
        // The last copy goes only now that the work has another. (The file can be there though the
        // write failed: its folder could not be flushed.)
        if written.is_ok() || has(&copy.path, &json) {
            let last = self.copy.replace(copy);
            self.stale_copies.extend(last);
        } else {
            self.stale_copies.push(copy);
        }
        self.remove_stale_copies();
        written?;
        // A copy that was gone or damaged is written again, and is no other version for the backups.
        let changed = self.autosaved != Some(self.revision);
        self.autosaved = Some(self.revision);
        // A named project also keeps each changed copy among its backups, stamped with the time it
        // is written there. From the bytes in hand: another session may have removed the file.
        if changed
            && let Some(project) = &self.path
            && let Err(e) = crate::workspace::keep_backup(project, |part| std::fs::write(part, &json))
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
        // A copy a newer LoopCraft left, with an instrument this one does not know, is left for that
        // one: neither offered nor discarded, and an older copy that can be read whole is offered.
        let mut newer = serde_json::to_value(Project::default()).unwrap();
        newer["version"] = json!(loopcraft_project::VERSION + 1);
        newer["channels"][0]["plugin"]["kind"] = json!("future-synth");
        newer["tempo"] = json!(95.0);
        std::fs::write(dir.join("autosave.loopproj"), serde_json::to_vec(&newer).unwrap()).unwrap();
        assert!(Project::from_json(&std::fs::read(dir.join("autosave.loopproj")).unwrap()).is_ok(), "File, Open reads it in part");
        let mut s = Session::default();
        assert!(s.offer_recovery().is_none() && s.execute("file.recover", &json!({})).is_err(), "the copy of a newer version is not offered");
        s.execute("file.discardRecovery", &json!({})).unwrap();
        let older = Project { tempo: 97.0, ..Project::default() };
        let second = dir.join("autosave-2.loopproj");
        std::fs::write(&second, serde_json::to_vec(&older).unwrap()).unwrap();
        let hour_ago = SystemTime::now() - Duration::from_secs(3600);
        std::fs::File::options().write(true).open(&second).unwrap().set_modified(hour_ago).unwrap();
        assert_eq!(s.offer_recovery().map(|(project, _)| project.tempo), Some(97.0), "the older copy that reads whole is offered");
        s.execute("file.discardRecovery", &json!({})).unwrap();
        assert!(std::fs::read(&second).unwrap().is_empty(), "only its name stays taken");
        std::fs::remove_file(second).unwrap();
        assert_eq!(std::fs::read(dir.join("autosave.loopproj")).unwrap(), serde_json::to_vec(&newer).unwrap(), "the newer one's copy is untouched");
        std::fs::remove_file(dir.join("autosave.loopproj")).unwrap();
        std::fs::remove_file(saved.with_extension("loopproj")).unwrap();
    }

    /// How many recovery copies are in the data folder.
    fn copies() -> usize {
        contents().len()
    }

    /// A session with unsaved work, at a tempo of its own, that has a recovery copy.
    fn working(bpm: f64) -> Session {
        let mut s = Session::default();
        work_on(&mut s, bpm);
        s
    }

    fn work_on(s: &mut Session, bpm: f64) {
        s.execute("transport.tempo", &json!({"bpm": bpm})).unwrap();
        assert!(s.autosave().unwrap());
    }

    fn tempo_kept(s: &Session) -> Option<f32> {
        s.copy.as_ref().and_then(|copy| read(copy.path.clone())).map(|(_, project)| project.tempo)
    }

    /// What the recovery copies in the data folder hold.
    fn contents() -> Vec<Vec<u8>> {
        let files = std::fs::read_dir(data_dir().unwrap()).unwrap().flatten();
        let copies = files.filter(|file| file.file_name().to_str().and_then(is_copy).is_some()).map(|file| std::fs::read(file.path()).unwrap());
        // An empty one only keeps a name of an earlier LoopCraft taken.
        copies.filter(|bytes| !bytes.is_empty()).collect()
    }

    fn remove_all_copies() {
        let files = std::fs::read_dir(data_dir().unwrap()).unwrap().flatten();
        files.filter(|file| file.file_name().to_str().and_then(is_copy).is_some()).for_each(|file| std::fs::remove_file(file.path()).unwrap());
    }

    /// The rule that keeps the copies of two sessions apart.
    #[test]
    fn a_copy_has_a_name_that_is_never_used_again() {
        let names: std::collections::BTreeSet<_> = (0..1000).map(|_| new_name(Path::new(""))).collect();
        assert_eq!(names.len(), 1000);
        assert!(names.iter().all(|name| is_copy(name.to_str().unwrap()) == Some(true)), "{names:?}");
        for (name, own) in [
            ("autosave.loopproj", Some(false)),
            ("autosave-2.loopproj", Some(false)),
            ("autosave-song.loopproj", None),
            ("autosave-0123456789abcdef0123456789abcdeg.loopproj", None),
            ("song.loopproj", None),
        ] {
            assert_eq!(is_copy(name), own, "{name}");
        }
        // Each copy has one, and a file that is there is never written over.
        let mut s = working(91.0);
        let first = s.copy.clone().unwrap().path;
        assert_eq!(craft_atomic::write_new(&first, b"").unwrap_err().kind(), ErrorKind::AlreadyExists);
        work_on(&mut s, 92.0);
        assert!(s.copy.as_ref().unwrap().path != first && !first.exists());
        s.clear_autosave();
    }

    /// A project at a tempo of its own, as an earlier LoopCraft writes it.
    fn file_at(tempo: f32) -> Vec<u8> {
        serde_json::to_vec(&Project { tempo, ..Project::default() }).unwrap()
    }

    /// An earlier LoopCraft that still runs writes to the same file again and again.
    #[test]
    fn an_answer_leaves_what_an_earlier_loopcraft_wrote_since() {
        std::fs::create_dir_all(data_dir().unwrap()).unwrap();
        for name in ["autosave.loopproj", "autosave-2.loopproj"] {
            let path = data_dir().unwrap().join(name);
            for command in ["file.recover", "file.discardRecovery"] {
                for since in [None, Some(92.0), Some(91.0)] {
                    std::fs::write(&path, file_at(91.0)).unwrap();
                    let time = written(&path).unwrap();
                    let mut s = Session::default();
                    assert_eq!(s.offer_recovery().unwrap().0.tempo, 91.0);
                    assert!(std::fs::read(&path).unwrap().is_empty(), "no other earlier LoopCraft takes the name");
                    if let Some(tempo) = since {
                        // At the same time by the file system's clock, which can be coarse.
                        std::fs::write(&path, file_at(tempo)).unwrap();
                        File::options().write(true).open(&path).unwrap().set_modified(time).unwrap();
                    }
                    s.execute(command, &json!({})).unwrap();
                    s.clear_autosave();
                    let left: Vec<_> = since.map(file_at).into_iter().collect();
                    assert!(contents() == left, "{name}, {command}, {since:?}");
                    assert_eq!(recovery().map(|project| project.tempo), since, "{name}, {command}: offered at the next start");
                    remove_all_copies();
                }
            }
        }
    }

    #[test]
    fn work_that_an_earlier_loopcraft_writes_while_its_file_is_taken_over_is_kept() {
        let path = data_dir().unwrap().join("autosave.loopproj");
        std::fs::create_dir_all(data_dir().unwrap()).unwrap();
        let write = |tempo| std::fs::write(&path, file_at(tempo));
        type Rename<'a> = &'a dyn Fn(&Path, &Path) -> std::io::Result<()>;
        let first = |from: &Path| std::fs::rename(from, new_name(from.parent().unwrap())).and_then(|()| std::fs::write(from, b""));
        let moves: [(&str, Rename, f32, &[f32]); 4] = [
            ("written before the move", &|from, to| write(92.0).and_then(|()| std::fs::rename(from, to)), 92.0, &[]),
            ("written after the move", &|from, to| std::fs::rename(from, to).and_then(|()| write(92.0)), 91.0, &[92.0]),
            ("another window is first", &|from, to| first(from).and_then(|()| std::fs::rename(from, to)), 91.0, &[]),
            ("no move", &|_, _| Err(ErrorKind::PermissionDenied.into()), 91.0, &[91.0]),
        ];
        for (what, rename, offered, left) in moves {
            for command in ["file.recover", "file.discardRecovery"] {
                write(91.0).unwrap();
                let mut s = Session { offered: take_newest_by(rename), ..Session::default() };
                assert_eq!(s.offered.as_ref().unwrap().1.tempo, offered, "{what}");
                s.execute(command, &json!({})).unwrap();
                s.clear_autosave();
                assert!(contents() == left.iter().copied().map(file_at).collect::<Vec<_>>(), "{what}, {command}");
                remove_all_copies();
            }
        }
    }

    #[cfg(unix)]
    fn make_pipe(path: &Path) -> std::io::Result<()> {
        std::fs::remove_file(path)?;
        std::process::Command::new("mkfifo").arg(path).status().map(|made| assert!(made.success()))
    }

    #[test]
    fn a_copy_that_does_not_hold_the_work_is_written_again() {
        type Damage = fn(&Path) -> std::io::Result<()>;
        let damages: [(&str, Damage); 6] = [
            ("gone", |path| std::fs::remove_file(path)),
            ("too large", |path| File::create(path)?.set_len(crate::MAX_FILE_BYTES + 1)),
            ("a folder", |path| std::fs::remove_file(path).and_then(|()| std::fs::create_dir(path))),
            ("empty", |path| std::fs::write(path, b"")),
            ("cut off", |path| std::fs::read(path).and_then(|bytes| std::fs::write(path, &bytes[..bytes.len() / 2]))),
            ("other work", |path| std::fs::write(path, file_at(95.0))),
        ];
        #[cfg(unix)]
        let damages = damages.into_iter().chain([("a pipe", make_pipe as Damage)]);
        for (what, damage) in damages {
            let mut s = working(91.0);
            let path = s.copy.clone().unwrap().path;
            damage(&path).unwrap();
            assert!(s.autosave().unwrap() && !s.autosave().unwrap(), "{what}");
            assert_eq!(tempo_kept(&s), Some(91.0), "{what}");
            s.clear_autosave();
            // What is there now is not this session's to remove.
            assert_eq!(path.exists(), what != "gone", "{what}");
            let _ = std::fs::remove_dir(path);
            remove_all_copies();
        }
    }

    /// Another program, an earlier LoopCraft for instance, can save a project over a copy.
    #[test]
    fn work_that_was_saved_over_a_copy_is_not_removed() {
        type Step = fn(&mut Session);
        let recover: Step = |s| _ = s.execute("file.recover", &json!({})).unwrap();
        let discard: Step = |s| _ = s.execute("file.discardRecovery", &json!({})).unwrap();
        let steps: [(&str, Step); 7] = [
            ("Recover, at the start", recover),
            ("Discard, at the start", discard),
            ("Recover, of its own", |s| {
                assert!(s.execute("file.recover", &json!({})).is_err() && s.project.tempo == 91.0, "the open work stays");
            }),
            ("Discard, of its own", discard),
            ("Discard, twice", |s| (0..2).for_each(|_| _ = s.execute("file.discardRecovery", &json!({})).unwrap())),
            ("a newer copy", |s| work_on(s, 92.0)),
            ("a save", Session::clear_autosave),
        ];
        for (what, step) in steps {
            let mut s = working(91.0);
            let path = s.copy.clone().unwrap().path;
            if what.ends_with("at the start") {
                s = Session::default();
                s.offer_recovery().unwrap();
            }
            std::fs::write(&path, file_at(95.0)).unwrap();
            step(&mut s);
            s.clear_autosave();
            assert!(std::fs::read(&path).unwrap() == file_at(95.0) && copies() == 1, "{what}");
            assert_eq!(recovery().unwrap().tempo, 95.0, "{what}: offered at the next start");
            remove_all_copies();
        }
    }

    #[test]
    fn work_that_is_saved_over_a_copy_while_it_is_removed_is_kept() {
        type Rename = fn(&Path, &Path) -> std::io::Result<()>;
        let moves: [(&str, Rename, bool, &[f32]); 4] = [
            ("nothing is saved", |from, to| std::fs::rename(from, to), true, &[]),
            ("before the move", |from, to| std::fs::write(from, file_at(95.0)).and_then(|()| std::fs::rename(from, to)), true, &[95.0]),
            ("after the move", |from, to| std::fs::rename(from, to).and_then(|()| std::fs::write(from, file_at(95.0))), true, &[95.0]),
            ("no move", |_, _| Err(ErrorKind::PermissionDenied.into()), false, &[91.0]),
        ];
        for (what, rename, done, left) in moves {
            let mut copy = working(91.0).copy.unwrap();
            assert_eq!(copy.remove_by(rename).is_ok(), done, "{what}");
            let mut tempos: Vec<_> = contents().iter().map(|bytes| serde_json::from_slice::<Project>(bytes).unwrap().tempo).collect();
            tempos.sort_by(f32::total_cmp);
            assert_eq!(tempos, left, "{what}");
            remove_all_copies();
        }
    }

    /// A window that opens a copy as a project never saves to it: the copy goes once another window
    /// recovers or discards the work.
    #[test]
    fn a_copy_opens_untitled_and_no_project_is_saved_to_one() {
        let dir = data_dir().unwrap();
        let elsewhere = dir.join("elsewhere");
        std::fs::create_dir_all(&elsewhere).unwrap();
        let own = working(91.0).copy.unwrap().path;
        let earlier = dir.join("autosave-3.loopproj");
        std::fs::write(&earlier, file_at(91.0)).unwrap();
        #[cfg_attr(not(unix), expect(unused_mut))]
        let mut copies = vec![own.clone(), earlier.clone(), elsewhere.join("..").join(own.file_name().unwrap())];
        #[cfg(unix)]
        {
            let link = elsewhere.join("link.loopproj");
            std::os::unix::fs::symlink(&own, &link).unwrap();
            copies.push(link);
        }
        for path in &copies {
            let mut s = Session::default();
            let opened = s.execute("file.open", &json!({"path": path})).unwrap();
            assert!(s.project.tempo == 91.0 && s.path.is_none() && s.dirty, "{path:?}");
            assert!(opened["warnings"].to_string().contains("recovery copy"), "{path:?}: {opened}");
            assert!(s.execute("file.save", &json!({})).is_err());
            assert_eq!(tempo_kept(&s), Some(91.0), "{path:?}");
            s.clear_autosave();
            for command in ["file.save", "file.saveAs"] {
                let refused = s.execute(command, &json!({"path": path})).unwrap_err().to_string();
                assert!(refused.contains("recovery copy") && s.dirty, "{path:?}, {command}: {refused}");
            }
            assert!(std::fs::read(path).unwrap() == std::fs::read(&own).unwrap() || *path == earlier, "{path:?}");
        }
        assert!(std::fs::read(&earlier).unwrap() == file_at(91.0));
        // One that opens its own has another before that goes.
        let mut s = working(92.0);
        let own = s.copy.clone().unwrap().path;
        s.execute("file.open", &json!({"path": own})).unwrap();
        assert!(tempo_kept(&s) == Some(92.0) && s.copy.as_ref().unwrap().path != own && !own.exists());
        s.clear_autosave();
        // Nor to where one could be, in any case of letters; without an extension the name gets it.
        let mut s = Session::default();
        for name in ["autosave", "autosave-4.loopproj", "AUTOSAVE-0123456789ABCDEF0123456789ABCDEF.LOOPPROJ"] {
            assert!(s.execute("file.saveAs", &json!({"path": dir.join(name)})).is_err(), "{name}");
        }
        // Nor through a link to a copy that is gone, or to another such link.
        #[cfg(unix)]
        {
            let (gone, link, chain) = (new_name(&dir), elsewhere.join("gone.loopproj"), dir.join("chain.loopproj"));
            std::os::unix::fs::symlink(Path::new("..").join(gone.file_name().unwrap()), &link).unwrap();
            std::os::unix::fs::symlink(&link, &chain).unwrap();
            for link in [&chain, &link] {
                for command in ["file.save", "file.saveAs", "file.exportMidi", "file.exportZip"] {
                    let refused = s.execute(command, &json!({"path": link})).unwrap_err().to_string();
                    assert!(refused.contains("recovery copy") && !gone.exists(), "{link:?}, {command}: {refused}");
                }
                std::fs::remove_file(link).unwrap();
            }
            let (link, song) = (dir.join("link.loopproj"), elsewhere.join("song.loopproj"));
            std::os::unix::fs::symlink(&song, &link).unwrap();
            s.execute("file.saveAs", &json!({"path": link})).unwrap();
            assert!(song.is_file());
            std::fs::remove_file(link).unwrap();
        }
        // Another name, or another folder, is the user's.
        for path in [dir.join("autosave-song.loopproj"), elsewhere.join("autosave.loopproj")] {
            s.execute("file.saveAs", &json!({"path": path})).unwrap();
            s.execute("file.open", &json!({"path": path})).unwrap();
            assert!(s.path.is_some() && !s.dirty, "{path:?}");
            std::fs::remove_file(path).unwrap();
        }
        std::fs::remove_dir_all(elsewhere).unwrap();
        remove_all_copies();
    }

    #[test]
    fn a_copy_written_again_is_no_other_backup() {
        let mut s = Session::default();
        let saved = data_dir().unwrap().join("written-again");
        s.execute("file.save", &json!({"path": saved.to_str().unwrap()})).unwrap();
        work_on(&mut s, 91.0);
        let backups = || crate::workspace::backups().iter().filter(|backup| backup.project == "written-again").count();
        let before = backups();
        std::fs::remove_file(&s.copy.as_ref().unwrap().path).unwrap();
        assert!(s.autosave().unwrap());
        assert_eq!((before, backups()), (1, 1));
        work_on(&mut s, 92.0);
        assert_eq!(backups(), 2, "a change is one");
        s.clear_autosave();
    }

    #[test]
    fn a_copy_that_could_not_be_removed_goes_when_it_can_be() {
        type Step = fn(&mut Session);
        let removals: [(&str, Step); 2] = [("a newer copy", |s| work_on(s, 92.0)), ("a save", Session::clear_autosave)];
        let retries: [(&str, Step); 2] = [("the next interval", |s| _ = s.autosave().unwrap()), ("the exit", Session::clear_autosave)];
        for (removal, remove) in removals {
            for (retry, again) in retries {
                let mut s = working(91.0);
                // While a folder is in its place, there is no file to remove.
                let (held, away) = (s.copy.clone().unwrap().path, data_dir().unwrap().join("held"));
                std::fs::rename(&held, &away).unwrap();
                std::fs::create_dir(&held).unwrap();
                remove(&mut s);
                std::fs::remove_dir(&held).unwrap();
                std::fs::rename(&away, &held).unwrap();
                again(&mut s);
                assert!(!held.exists(), "{removal}, then {retry}");
                s.clear_autosave();
                assert_eq!(copies(), 0, "{removal}, then {retry}");
            }
        }
    }

    /// A copy of this version goes once its work is recovered only if nothing in it is lost. A build
    /// that is later than this one, of the same version, can write what this one leaves out.
    #[test]
    fn a_copy_stays_when_recovering_it_loses_anything() {
        // From text, like any copy: there a number has fewer digits than in memory.
        let project = serde_json::to_string(&Project { tempo: 95.0, ..Project::default() }).unwrap();
        let param = |params: &mut Value| params.as_array_mut().unwrap().extend(vec![json!(0.5); 200]);
        type Change<'a> = (&'a str, &'a dyn Fn(&mut Value));
        let changes: [Change; 5] = [
            ("nothing", &|_| {}),
            ("a field", &|file| file["channels"][0]["future"] = json!({"depth": 1})),
            ("an empty field", &|file| file["channels"][0]["future"] = Value::Null),
            ("more parameters", &|file| param(&mut file["channels"][0]["plugin"]["params"])),
            ("a value past its range", &|file| file["swing"] = json!(2.0)),
        ];
        let path = data_dir().unwrap().join("autosave.loopproj");
        std::fs::create_dir_all(data_dir().unwrap()).unwrap();
        for version in [VERSION, VERSION + 1] {
            for (what, change) in changes {
                let mut file: Value = serde_json::from_str(&project).unwrap();
                change(&mut file);
                file["version"] = json!(version);
                let bytes = serde_json::to_vec(&file).unwrap();
                std::fs::write(&path, &bytes).unwrap();
                let mut s = Session::default();
                assert_eq!(s.offer_recovery().is_some(), version == VERSION, "{what}, version {version}");
                assert_eq!(s.execute("file.recover", &json!({})).is_ok(), version == VERSION);
                s.clear_autosave();
                let left = if version == VERSION && what == "nothing" { vec![] } else { vec![bytes] };
                assert!(contents() == left, "{what}, version {version}");
                remove_all_copies();
            }
        }
        assert_eq!(copies(), 0);
    }

    /// What this LoopCraft writes itself is all kept, so that no recovered work is offered again.
    #[test]
    fn a_recovered_song_leaves_no_copy_behind() {
        let songs = crate::COMMANDS.iter().filter(|c| c.id.starts_with("file.openDemo") || c.id.starts_with("file.newFromTemplate."));
        for song in songs {
            let mut crashed = Session::default();
            crashed.execute(song.id, &json!({})).unwrap();
            work_on(&mut crashed, 99.0);
            let mut s = Session::default();
            s.offer_recovery().unwrap();
            s.execute("file.recover", &json!({})).unwrap();
            assert_eq!(copies(), 1, "{}", song.id);
            s.clear_autosave();
        }
    }

    #[test]
    fn a_late_answer_leaves_what_another_window_wrote_since() {
        for command in ["file.recover", "file.discardRecovery"] {
            for order in ["nothing written", "newer work of its window", "work of a third, once it was recovered"] {
                let mut open = working(91.0);
                let mut late = Session::default();
                assert_eq!(late.offer_recovery().unwrap().0.tempo, 91.0);
                let others: &mut [Session] = &mut match order {
                    "nothing written" => vec![],
                    "newer work of its window" => {
                        work_on(&mut open, 92.0);
                        vec![open]
                    }
                    _ => {
                        let mut second = Session::default();
                        second.offer_recovery().unwrap();
                        second.execute("file.recover", &json!({})).unwrap();
                        vec![second, working(93.0)]
                    }
                };
                late.execute(command, &json!({})).unwrap();
                assert!(others.iter().all(|s| s.copy.as_ref().is_some_and(|copy| copy.path.exists())), "{command}, {order}");
                let recovered = command == "file.recover";
                assert_eq!(tempo_kept(&late), recovered.then_some(91.0), "{command}, {order}");
                assert_eq!(copies(), others.len() + usize::from(recovered), "{command}, {order}");
                others.iter_mut().chain([&mut late]).for_each(Session::clear_autosave);
            }
        }
    }

    #[test]
    fn windows_that_recover_the_same_work_keep_a_copy_each() {
        // Another window still has the work open, and two more were offered it.
        let mut open = working(91.0);
        let left = open.copy.clone().unwrap();
        let mut windows = [Session::default(), Session::default()];
        for window in &mut windows {
            assert_eq!(window.offer_recovery().unwrap().0.tempo, 91.0);
        }
        let [first, second] = &mut windows;

        // Both recover what they were shown, and what they go on to change stays apart.
        first.execute("file.recover", &json!({})).unwrap();
        assert!(copies() == 1 && !left.path.exists(), "the work moved to the first window's copy");
        second.execute("file.recover", &json!({})).unwrap();
        assert!(first.project.tempo == 91.0 && second.project.tempo == 91.0 && copies() == 2);
        work_on(first, 92.0);
        work_on(second, 93.0);
        // The window that had the work open finds its copy gone, and writes another.
        assert!(open.autosave().unwrap() && !open.autosave().unwrap());
        assert_eq!(copies(), 3);

        // Each is recovered on its own, and goes with the window that keeps it.
        let mut tempos = Vec::new();
        for window in [first, second, &mut open] {
            tempos.push(tempo_kept(window).unwrap());
            window.clear_autosave();
        }
        assert_eq!(tempos, [92.0, 93.0, 91.0]);
        assert_eq!(copies(), 0);
    }

    #[test]
    fn recovered_work_that_gets_no_new_copy_keeps_the_one_it_came_from() {
        let mut crashed = Session::default();
        crashed.execute("transport.tempo", &json!({"bpm": 91})).unwrap();
        assert!(crashed.autosave().unwrap());
        let mut s = Session::default();
        s.offer_recovery().unwrap();
        // It was discarded before, and could not be removed then.
        s.stale_copies.extend(s.offered.clone().map(|(copy, _)| copy));
        // A folder that is a file: nothing can be written there.
        let (dir, blocked) = (data_dir().unwrap(), data_dir().unwrap().join("blocked"));
        std::fs::write(&blocked, b"").unwrap();
        set_data_dir(blocked);
        let warnings = s.execute("file.recover", &json!({})).unwrap()["warnings"].clone();
        set_data_dir(dir);
        assert!(s.project.tempo == 91.0 && warnings[0].as_str().unwrap().contains("no new recovery copy"), "{warnings}");
        assert_eq!(recovery().unwrap().tempo, 91.0);

        // The next one goes in its place, and it goes with the work once that is saved.
        s.execute("transport.tempo", &json!({"bpm": 92})).unwrap();
        assert!(s.autosave().unwrap());
        assert!(copies() == 1 && recovery().unwrap().tempo == 92.0);
        s.clear_autosave();
        assert_eq!(copies(), 0);
    }

    #[test]
    fn a_session_removes_and_replaces_no_copy_but_its_own() {
        // Two windows at once: each saves its own work, and the other's copy stays.
        let (mut first, mut second) = (working(91.0), working(92.0));
        first.clear_autosave();
        assert_eq!(recovery().unwrap().tempo, 92.0);
        second.clear_autosave();
        assert!(recovery().is_none());

        // Work left behind is offered and not answered; the session goes on to other work and crashes.
        let left = working(93.0).copy.unwrap().path;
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
