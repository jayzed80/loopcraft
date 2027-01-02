//! The workspace's own settings: where files are kept and how many backups of a project stay,
//! which plugins are offered (and which first), what the desk behind the windows looks like, and
//! playlist clips that are grouped to act as one. The settings are preferences (see [`prefs`]);
//! the windows that show them are one field of [`crate::View`].
//!
//! A backup is the project file as it was before a save replaced it, or a recovery copy autosave
//! wrote of a project that has a file, kept in the backup folder under the project's name and the
//! time that version was written. The engine has no clock: the time is the written file's own
//! modification time, as the file system reports it. Only the backups LoopCraft lists as made for a
//! project file ([`MADE`]) count against its limit, so nothing else is ever removed.

use std::cell::Cell;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use craft_atomic::{AtomicFs, NewFilePermissions, RealFs, RenameRetry};
use loopcraft_project::{Clip, PluginKind, Project};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::commands::{Command, cmd, flag, no_history, text};
use crate::userfolder::UserFolder;
use crate::{Error, PROJECT_EXTENSION, Result, Roots, Session, arrange, autosave, bounce, library, prefs};

pub const COMMANDS: &[Command] = &[
    cmd("options.files", "File settings", "Options/File settings", "", "open? (toggles when omitted)", files),
    cmd(
        "options.plugins",
        "Manage plugins",
        "Options/Manage plugins",
        "",
        "open? (toggles when omitted) | kind (plugin id) or installed (its place in plugin.installed), favorite?, hidden? (a hidden plugin is not offered; projects that use it still play)",
        plugins,
    ),
    cmd(
        "view.background",
        "Background",
        "View/Background",
        "",
        "open? (toggles when omitted) | style? (shade|solid|grid), tone? (desk|panel|well|deep|accent|mint)",
        background,
    ),
    cmd("options.groups", "Enable groups", "Options/Enable groups", "", "on? (toggles when omitted)", |s, p| {
        let on = flag(p, "on")?.unwrap_or(!groups_on());
        bounce::sub(s, "options.set", &json!({"groups": on}))?;
        Ok(json!({"on": on}))
    }),
    cmd("playlist.group", "Group clips", "", "", "clips (indexes, two or more; with groups enabled they then act as one)", |s, p| regroup(s, p, true)),
    cmd("playlist.ungroup", "Ungroup clips", "", "", "clips (indexes)", |s, p| regroup(s, p, false)),
    cmd("file.backups", "List backups", "", "", "", |s, _| Ok(json!({"folder": backup_folder(), "backups": backups_for(s.grants())?}))),
    no_history(cmd("file.restoreBackup", "Restore a backup", "", "", "name (a backup's file name: see file.backups)", restore)),
];

/// The window of this module that is open: one shows at a time.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Window {
    Files,
    Plugins,
    Background,
}

/// How the desk behind the windows is painted.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Backdrop {
    /// Lit from above: lighter at the top than at the bottom.
    #[default]
    Shade,
    Solid,
    /// Solid, with a faint grid.
    Grid,
}

impl Backdrop {
    pub const ALL: [Backdrop; 3] = [Backdrop::Shade, Backdrop::Solid, Backdrop::Grid];

    /// Its name in `view.background` and in ids.
    pub fn id(self) -> &'static str {
        match self {
            Backdrop::Shade => "shade",
            Backdrop::Solid => "solid",
            Backdrop::Grid => "grid",
        }
    }
}

/// The desk's colour, by the part of the theme it is taken from: every theme has its own.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Tone {
    #[default]
    Desk,
    Panel,
    Well,
    Deep,
    Accent,
    Mint,
}

impl Tone {
    pub const ALL: [Tone; 6] = [Tone::Desk, Tone::Panel, Tone::Well, Tone::Deep, Tone::Accent, Tone::Mint];

    /// Its name in `view.background` and in ids.
    pub fn id(self) -> &'static str {
        match self {
            Tone::Desk => "desk",
            Tone::Panel => "panel",
            Tone::Well => "well",
            Tone::Deep => "deep",
            Tone::Accent => "accent",
            Tone::Mint => "mint",
        }
    }
}

/// The preferences of this module, kept among the others (see [`prefs::Prefs`]).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Options {
    /// Backups kept of each project; 0 keeps none.
    pub backups_keep: u32,
    /// Where they go; empty is `backups` in the user data folder.
    pub backup_folder: String,
    /// Plugins listed first, by id.
    pub favorite_plugins: BTreeSet<String>,
    /// Plugins that are not offered, by id.
    pub hidden_plugins: BTreeSet<String>,
    /// Folders looked through for installed plugins, besides the standard ones.
    pub plugin_folders: Vec<String>,
    /// Installed plugins listed first, and those not offered, by key ([`crate::hosting::Found::key`]).
    pub favorite_installed: BTreeSet<String>,
    pub hidden_installed: BTreeSet<String>,
    pub background: Backdrop,
    pub background_tone: Tone,
    /// Grouped clips act as one (Options ▸ Enable groups).
    pub groups: bool,
}

impl Default for Options {
    fn default() -> Self {
        Options {
            backups_keep: 10,
            backup_folder: String::new(),
            favorite_plugins: BTreeSet::new(),
            hidden_plugins: BTreeSet::new(),
            plugin_folders: Vec::new(),
            favorite_installed: BTreeSet::new(),
            hidden_installed: BTreeSet::new(),
            background: Backdrop::default(),
            background_tone: Tone::default(),
            groups: true,
        }
    }
}

/// Most backups kept of one project.
pub const MAX_BACKUPS: u32 = 100;
/// Most folders of one's own looked through for plugins, and installed plugins marked.
const MAX_FOLDERS: usize = 64;
const MAX_KEYS: usize = 4096;
/// Longest folder path kept.
const MAX_PATH: usize = 1024;
/// Bytes of a project's name a backup carries: with the stamp, any number and the extension, every
/// name a backup or its part takes fits the 255 bytes a file name may have.
const MAX_STEM: usize = 200;
/// Files of the backup folder looked at.
const MAX_LISTED: usize = 10_000;
/// Length of a backup's time stamp: `YYYY-MM-DD HH-MM-SS`.
const STAMP: usize = 19;

impl Options {
    /// A hand-edited file cannot ask for a thousand backups or name plugins that do not exist.
    pub(crate) fn clamped(mut self) -> Self {
        self.backups_keep = self.backups_keep.min(MAX_BACKUPS);
        if self.backup_folder.chars().count() > MAX_PATH {
            self.backup_folder = self.backup_folder.chars().take(MAX_PATH).collect();
        }
        for kinds in [&mut self.favorite_plugins, &mut self.hidden_plugins] {
            kinds.retain(|id| PluginKind::from_id(id).is_some());
        }
        self.plugin_folders.retain(|folder| !folder.is_empty() && folder.chars().count() <= MAX_PATH);
        self.plugin_folders.dedup();
        self.plugin_folders.truncate(MAX_FOLDERS);
        for keys in [&mut self.favorite_installed, &mut self.hidden_installed] {
            keys.retain(|key| key.len() <= 2 * MAX_PATH);
            while keys.len() > MAX_KEYS {
                keys.pop_last();
            }
        }
        self
    }
}

fn window(s: &mut Session, p: &Value, window: Window) -> Result<Value> {
    let open = flag(p, "open")?.unwrap_or(s.view.workspace != Some(window));
    if open {
        s.view.workspace = Some(window);
    } else if s.view.workspace == Some(window) {
        s.view.workspace = None;
    }
    Ok(json!({"open": open}))
}

// ---- files and backups ----

/// LoopCraft's per-user data folder: preferences, the recovery copy, templates and backups.
pub fn data_folder() -> Option<PathBuf> {
    autosave::data_dir()
}

/// Where backups go: the folder the user chose, else `backups` in the data folder.
pub fn backup_folder() -> Option<PathBuf> {
    prefs::with(|p| Some(&p.workspace.backup_folder).filter(|f| !f.is_empty()).map(PathBuf::from)).or_else(|| Some(data_folder()?.join("backups")))
}

fn files(s: &mut Session, p: &Value) -> Result<Value> {
    let mut out = window(s, p, Window::Files)?;
    let prefs = s.prefs();
    for (key, value) in [
        ("data_folder", json!(data_folder())),
        ("backup_folder", json!(backup_folder())),
        ("backups_keep", json!(prefs.workspace.backups_keep)),
        ("autosave_secs", json!(prefs.autosave_secs)),
        ("search_folders", json!(library::folders())),
    ] {
        out[key] = value;
    }
    Ok(out)
}

/// A kept copy of a project file.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Backup {
    /// Its file name in the backup folder.
    pub name: String,
    /// The project it is a copy of, by file name.
    pub project: String,
    /// When that version was saved (UTC), as in the file name.
    pub saved: String,
    /// Which of the versions of the same second this is: later ones count up.
    #[serde(skip)]
    seq: u64,
}

/// A backup LoopCraft made, as listed in [`MADE`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct Made {
    /// The project file it is a copy of ([`identity`]).
    project: String,
    name: String,
    /// Its length and modification time (seconds and nanoseconds since 1970) when it was made.
    print: (u64, u64, u32),
    /// The save it was made for is not over: a save that fails takes it back, so until then it takes
    /// no other backup's place, and no other save drops it.
    /// shortcut: one left by a LoopCraft that stopped before it could say so stays until removed by
    /// hand.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pending: bool,
}

impl Made {
    /// The same backup, whether or not its save is over.
    fn is(&self, other: &Made) -> bool {
        (&self.project, &self.name, self.print) == (&other.project, &other.name, other.print)
    }
}

/// `secs` since 1970 as `YYYY-MM-DD HH-MM-SS` (UTC): sorts by time, and is a file name everywhere.
/// The date is the proleptic Gregorian one, counted in 400-year eras from 1 March.
fn stamp(secs: u64) -> String {
    // Year 9999 is the last that fits the stamp.
    let secs = secs.min(253_402_300_799);
    let (days, rest) = (secs / 86_400 + 719_468, secs % 86_400);
    let (era, day_of_era) = (days / 146_097, days % 146_097);
    let year_of_era = (day_of_era - day_of_era / 1460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let shifted = (5 * day_of_year + 2) / 153;
    let (day, month) = (day_of_year - (153 * shifted + 2) / 5 + 1, if shifted < 10 { shifted + 3 } else { shifted - 9 });
    let year = year_of_era + era * 400 + u64::from(month <= 2);
    format!("{year:04}-{month:02}-{day:02} {:02}-{:02}-{:02}", rest / 3600, rest % 3600 / 60, rest % 60)
}

/// The file name of the backup [`parse`] reads.
fn backup_name(project: &str, saved: &str, seq: u64) -> String {
    if seq == 0 { format!("{project} {saved}.{PROJECT_EXTENSION}") } else { format!("{project} {saved} {seq}.{PROJECT_EXTENSION}") }
}

/// The backup a file name stands for: `<project> <stamp>.loopproj`, or `<project> <stamp> <n>.loopproj`
/// for a later version of the same second.
fn parse(name: &str) -> Option<Backup> {
    let stem = name.strip_suffix(PROJECT_EXTENSION)?.strip_suffix('.')?;
    let (stem, seq) = match stem.rsplit_once(' ') {
        Some((rest, n)) if !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()) => (rest, n.parse().ok()?),
        _ => (stem, 0),
    };
    let at = stem.len().checked_sub(STAMP)?;
    let (project, saved) = (stem.get(..at)?.strip_suffix(' ')?, stem.get(at..)?);
    let stamped = saved.bytes().all(|b| b.is_ascii_digit() || b == b'-' || b == b' ');
    stamped.then(|| Backup { name: name.to_string(), project: project.to_string(), saved: saved.to_string(), seq })
}

/// A backup's name, and nothing that reaches outside the backup folder.
fn is_backup_name(name: &str) -> bool {
    parse(name).is_some() && Path::new(name).file_name().is_some_and(|file| file == name)
}

fn newest_first(a: &Backup, b: &Backup) -> std::cmp::Ordering {
    b.saved.cmp(&a.saved).then(b.seq.cmp(&a.seq)).then_with(|| a.project.cmp(&b.project))
}

/// The backups in `folder`, newest first.
fn backups_in(folder: &UserFolder) -> Vec<Backup> {
    let entries = folder.entries().into_iter().flatten().flatten().take(MAX_LISTED);
    let mut found: Vec<Backup> = entries.filter_map(|path| parse(&path.file_name()?.to_string_lossy())).collect();
    found.sort_by(newest_first);
    found
}

/// [`backups_for`] the user.
#[cfg(test)]
pub(crate) fn backups() -> Vec<Backup> {
    backups_for(None).unwrap_or_default()
}

/// The backups in the backup folder, newest first, where the `grants` let it be read.
pub fn backups_for(grants: Option<&Roots>) -> Result<Vec<Backup>> {
    backup_folder().map_or(Ok(Vec::new()), |folder| Ok(backups_in(&UserFolder::open(folder, grants)?)))
}

/// The list of the backups LoopCraft made, in the backup folder. Only those are ever removed, and
/// only while they are as they were made: a file saved there under the same name is someone's own.
const MADE: &str = "loopcraft-backups.json";

/// The file whose lock says who may change [`MADE`].
const TURN: &str = "loopcraft-backups.lock";

/// One project file, however its path is spelled: the name the file system gives it.
fn identity(path: &str) -> String {
    let full = std::fs::canonicalize(path).or_else(|_| std::path::absolute(path)).unwrap_or_else(|_| PathBuf::from(path));
    full.to_string_lossy().into_owned()
}

/// A file's length and modification time, which tell a backup from a file later saved over it.
fn print(path: &Path) -> Option<(u64, u64, u32)> {
    let meta = std::fs::metadata(path).ok()?;
    let since = meta.modified().ok()?.duration_since(std::time::UNIX_EPOCH).ok()?;
    Some((meta.len(), since.as_secs(), since.subsec_nanos()))
}

/// When the file at `path` was last written, in seconds since 1970 (0 if the file system cannot tell).
fn written(path: &Path) -> u64 {
    print(path).map_or(0, |(_, secs, _)| secs)
}

/// Keeps what autosave wrote of the project file at `path` in the backup folder, and drops that
/// file's oldest backups beyond the number kept. `write` puts the version in the file it is given.
pub(crate) fn keep_backup(path: &str, write: impl FnOnce(&Path) -> std::io::Result<()>) -> std::result::Result<(), String> {
    make_backup(path, None, write)?.map_or(Ok(()), |(kept, _)| drop_old_backups(&kept).map(drop))
}

/// The backups in `dir` that LoopCraft made. What is gone, or no longer as it was made, is not
/// LoopCraft's to remove.
fn made_in(dir: &Path) -> std::result::Result<Vec<Made>, String> {
    let list = dir.join(MADE);
    let mut made: Vec<Made> = match crate::read_file(&list) {
        Ok(bytes) => serde_json::from_slice(&bytes).map_err(|e| format!("{}: {e}", list.display()))?,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Vec::new(),
        Err(e) => return Err(format!("{}: {e}", list.display())),
    };
    made.retain(|m| is_backup_name(&m.name) && print(&dir.join(&m.name)) == Some(m.print));
    Ok(made)
}

fn list_made(dir: &Path, made: &[Made]) -> std::result::Result<(), String> {
    let json = serde_json::to_vec(made).map_err(|e| e.to_string())?;
    let written = craft_atomic::atomic_write(&dir.join(MADE), &json);
    // Tests fail the flush of the folder once, after the list took its place, and may then have it
    // unreadable.
    #[cfg(test)]
    let written = written.and_then(|()| tests::unflush(dir, &dir.join(MADE)));
    written.map_err(|e| format!("{}: {e}", dir.display()))
}

/// The lock on the list of the backups in `dir`, or why there is none; a file system without locks
/// goes without. Saves and autosaves wait for it, so not for long: another LoopCraft may have been
/// stopped while it held the lock.
fn take_turn(dir: &Path) -> std::io::Result<std::fs::File> {
    lock_in(dir, TURN, 25, "another LoopCraft is changing the list of backups")
}

/// The lock on the file `name` in `dir`, waited for `tries` times 20 ms; a file system without locks
/// goes without.
fn lock_in(dir: &Path, name: &str, tries: u32, busy: &str) -> std::io::Result<std::fs::File> {
    let file = open_lock(&dir.join(name))?;
    for _ in 0..tries {
        match file.try_lock() {
            Ok(()) => return Ok(file),
            Err(std::fs::TryLockError::Error(e)) if e.kind() == std::io::ErrorKind::Unsupported => return Ok(file),
            Err(std::fs::TryLockError::Error(e)) => return Err(e),
            Err(std::fs::TryLockError::WouldBlock) => std::thread::sleep(std::time::Duration::from_millis(20)),
        }
    }
    Err(std::io::Error::new(std::io::ErrorKind::TimedOut, busy.to_string()))
}

/// The lock file `at`, made when not there. Only a file is opened, in one step: not what a symbolic
/// link names (it may be outside the folder, and not there yet), and never waited on (a FIFO's opening
/// waits for a reader).
fn open_lock(at: &Path) -> std::io::Result<std::fs::File> {
    #[cfg(unix)]
    let file = {
        use rustix::fs::{Mode, OFlags};
        let flags = OFlags::WRONLY | OFlags::CREATE | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC;
        std::fs::File::from(rustix::fs::open(at, flags, Mode::RUSR | Mode::WUSR | Mode::RGRP | Mode::ROTH)?)
    };
    #[cfg(windows)]
    let file = {
        use std::os::windows::fs::OpenOptionsExt;
        // FILE_FLAG_OPEN_REPARSE_POINT: a link is opened itself, and refused below.
        std::fs::File::options().create(true).truncate(false).write(true).custom_flags(0x0020_0000).open(at)?
    };
    #[cfg(not(any(unix, windows)))]
    let file = std::fs::File::options().create(true).truncate(false).write(true).open(at)?;
    if !file.metadata()?.is_file() {
        return Err(std::io::Error::new(std::io::ErrorKind::InvalidInput, format!("{} is not a lock file", at.display())));
    }
    Ok(file)
}

/// The folder of the save locks: on Unix one of the user's own in the temporary folder, which others
/// share, so that no one else can make, take or hold a lock of the user's saves; on Windows the
/// temporary folder, already the user's own. A test keeps its locks in its own folder, never with the
/// user's. Elsewhere (the web) there is no temporary folder: the error is the save's.
fn saving_folder() -> std::io::Result<PathBuf> {
    if let Some(dir) = crate::scope::folder() {
        return Ok(dir.join("saving"));
    }
    #[cfg(unix)]
    let dir = Ok(std::env::temp_dir().join(format!("loopcraft-{}", rustix::process::getuid().as_raw())));
    #[cfg(windows)]
    let dir = Ok(std::env::temp_dir());
    #[cfg(not(any(unix, windows)))]
    let dir = Err(std::io::Error::new(std::io::ErrorKind::Unsupported, "no file system to save to"));
    dir
}

/// [`saving_folder`], made when not there, or why it is not the user's own.
fn own_saving_folder() -> std::io::Result<PathBuf> {
    let dir = saving_folder()?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::{DirBuilderExt, MetadataExt, PermissionsExt};
        std::fs::DirBuilder::new().mode(0o700).recursive(true).create(&dir)?;
        let meta = std::fs::symlink_metadata(&dir)?;
        if !meta.is_dir() || meta.uid() != rustix::process::getuid().as_raw() {
            return Err(std::io::Error::new(std::io::ErrorKind::PermissionDenied, format!("{} is not a folder of this user's", dir.display())));
        }
        if meta.mode() & 0o077 != 0 {
            std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700))?;
        }
    }
    #[cfg(not(unix))]
    std::fs::create_dir_all(&dir)?;
    Ok(dir)
}

/// How the files whose locks say who may save a project file begin ([`SAVING`] `<key>` [`LOCK`]): one
/// per project file, held from the look for the file a save replaces until its backups are settled,
/// so that two saves at once each keep the version they replace, not both the one before, and the
/// backups go in the order the files were written.
const SAVING: &str = "loopcraft-saving-";
const LOCK: &str = ".lock";

/// The name of the lock file of saves to `file` in [`saving_folder`]: every LoopCraft of the user shares it,
/// whatever data or backup folder each was set to. Keyed by the path as the file system names it,
/// case folded (FNV-1a, the same in every build).
fn saving_lock(file: &Path) -> String {
    let key = real(file).to_string_lossy().to_lowercase();
    let hash = key.bytes().fold(0xcbf2_9ce4_8422_2325_u64, |h, b| (h ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3));
    format!("{SAVING}{hash:016x}{LOCK}")
}

/// The turn to save a project over `file`, backups kept or not, or why there is none; waited for a few
/// seconds. When another LoopCraft holds it all that time, the error is
/// [`std::io::ErrorKind::TimedOut`].
fn take_save_turn(file: &Path) -> std::io::Result<std::fs::File> {
    lock_in(&own_saving_folder()?, &saving_lock(file), 150, "another LoopCraft is saving this project")
}

/// Backups whose save is over though the list could not be changed to say so: the next change to the
/// list does. Those of failed saves (`true`) are taken back then (tried again, still pending, while
/// they will not go), the others kept.
static OVER: Mutex<Vec<(Made, bool)>> = Mutex::new(Vec::new());

fn over() -> std::sync::MutexGuard<'static, Vec<(Made, bool)>> {
    OVER.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// `changed`, noting that the save `kept` was made for is over (`failed` or not) if the list could not
/// say so.
fn settle<T>(kept: &Made, failed: bool, changed: std::result::Result<T, String>) -> std::result::Result<T, String> {
    if changed.is_err() {
        over().push((kept.clone(), failed));
    }
    changed
}

/// Changes the list of the backups in `dir`. One LoopCraft at a time does so, or each would write
/// what it read before the other's change. With `anew` a list that cannot be read starts again (the
/// backups it named stay for good); without, it is left as it is and nothing is changed.
fn change_made<T>(dir: &Path, anew: bool, change: impl FnOnce(&mut Vec<Made>) -> std::result::Result<T, String>) -> std::result::Result<T, String> {
    // Held until the file is closed, also by a process that dies.
    let _turn = take_turn(dir).map_err(|e| format!("{}: {e}", dir.join(TURN).display()))?;
    let mut made = made_in(dir).or_else(|e| if anew { Ok(Vec::new()) } else { Err(e) })?;
    let settled = over().clone();
    let failed = |m: &Made| settled.iter().any(|(s, failed)| *failed && s.is(m));
    // A failed save's copy that will not go yet stays pending, out of the rotation, for the next try.
    let mut stuck = Vec::new();
    made.retain(|m| {
        let stays = !failed(m) || remove_backup(&dir.join(&m.name)).is_err();
        if stays && failed(m) {
            stuck.push(m.clone());
        }
        stays
    });
    made.iter_mut().filter(|m| !failed(m) && settled.iter().any(|(s, _)| s.is(m))).for_each(|m| m.pending = false);
    let done = change(&mut made)?;
    list_made(dir, &made)?;
    over().retain(|m| !settled.contains(m) || m.1 && stuck.iter().any(|s| s.is(&m.0)));
    Ok(done)
}

/// Removes a backup; tests refuse it for a while, as a file system may (a file open on Windows).
fn remove_backup(path: &Path) -> std::io::Result<()> {
    #[cfg(test)]
    if tests::unremovable().iter().any(|refused| refused == path) {
        return Err(std::io::Error::from(std::io::ErrorKind::PermissionDenied));
    }
    std::fs::remove_file(path)
}

/// `path` as the file system names it, as far as it is there: the rest, not there yet, as spelled. A
/// link to a file not there yet stands for that file, which a write through it creates.
pub(crate) fn real(path: &Path) -> PathBuf {
    let mut path = std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf());
    for _ in 0..40 {
        let Ok(to) = std::fs::read_link(&path) else { break };
        path = path.parent().map_or_else(|| to.clone(), |dir| dir.join(&to));
    }
    for there in path.ancestors() {
        if let (Ok(real), Ok(rest)) = (std::fs::canonicalize(there), path.strip_prefix(there)) {
            return if rest.as_os_str().is_empty() { real } else { real.join(rest) };
        }
    }
    path
}

/// Whether a write to `file` would replace a [`MADE`], [`TURN`] or save lock ([`saving_lock`]), there
/// already or not: in any folder, as any LoopCraft may keep its backups there, now or later. Also
/// through a symbolic link (a save keeps the link and replaces what it names).
fn is_list(file: &Path) -> bool {
    let kept = |file: &Path| {
        file.file_name().is_some_and(|name| {
            let name = name.to_string_lossy().to_lowercase();
            name == MADE || name == TURN || (name.starts_with(SAVING) && name.ends_with(LOCK))
        })
    };
    // A link to a file not there yet is followed by hand: the write would create what it names.
    let mut at = file.to_path_buf();
    for _ in 0..40 {
        if kept(&at) {
            return true;
        }
        let Ok(to) = std::fs::read_link(&at) else { break };
        at = at.parent().map_or_else(|| to.clone(), |dir| dir.join(&to));
    }
    std::fs::canonicalize(file).is_ok_and(|real| kept(&real))
}

/// The project name the backups of the file at `path` carry: its first [`MAX_STEM`] bytes, cut
/// between characters.
fn backup_stem(path: &str) -> String {
    let stem = Path::new(path).file_stem().map(|stem| stem.to_string_lossy()).unwrap_or_default();
    stem.char_indices().take_while(|(at, c)| at + c.len_utf8() <= MAX_STEM).map(|(_, c)| c).collect()
}

/// Puts a version of the project file at `path` in the backup folder, and returns its entry (`None`
/// when none are kept) with a warning when the list may not name it; no other backup goes. `write`
/// puts the version in the file it is given; `saved` is when the version was written (seconds since
/// 1970), or `None` for the time of this write.
fn make_backup(
    path: &str,
    saved: Option<u64>,
    write: impl FnOnce(&Path) -> std::io::Result<()>,
) -> std::result::Result<Option<(Made, Option<String>)>, String> {
    let keep = prefs::with(|p| p.workspace.backups_keep) as usize;
    if keep == 0 {
        return Ok(None);
    }
    let dir = backup_folder().ok_or("no user data folder to keep backups in")?;
    let project = backup_stem(path);
    let io = |e: std::io::Error| format!("{}: {e}", dir.display());
    std::fs::create_dir_all(&dir).map_err(io)?;
    // Written in full under a name nothing lists, then published: no backup is ever seen half-written.
    // shortcut: a part left by a process that stopped mid-write stays, unlisted, until removed by hand.
    let mut part = None;
    for n in 0..MAX_BACKUPS {
        let at = dir.join(format!("{project}.{n}.part"));
        match std::fs::File::create_new(&at) {
            Ok(_) => {
                part = Some(at);
                break;
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(e) => return Err(io(e)),
        }
    }
    let part = part.ok_or("too many backups being written")?;
    // Known by what it is before it is published: anyone may save over it from then on.
    let published = write(&part).and_then(|()| {
        let made = print(&part).ok_or_else(|| std::io::Error::other("the file system does not tell when a file was written"))?;
        publish(&dir, &project, &part, saved).map(|name| (name, made))
    });
    let _ = std::fs::remove_file(&part);
    let (name, print_made) = published.map_err(io)?;
    let as_made = || print(&dir.join(&name)) == Some(print_made);
    let kept = Made { project: identity(path), name: name.clone(), print: print_made, pending: true };

    // Set once the list is to be written: an error after that came from writing it.
    let writing = Cell::new(false);
    let listed = change_made(&dir, true, |made| {
        if !as_made() {
            return Err(format!("{name} was removed or saved over"));
        }
        made.push(kept.clone());
        writing.set(true);
        Ok(())
    });
    match listed {
        Ok(()) => Ok(Some((kept, None))),
        // The list may have taken its place all the same, its folder not flushed: then it names the
        // backup, which stays. So does one when the list cannot be read back to tell.
        Err(e) if writing.get() && as_made() && made_in(&dir).map_or(true, |made| made.iter().any(|m| m.is(&kept))) => {
            Ok(Some((kept, Some(format!("the list of backups may not be saved: {e}")))))
        }
        Err(e) => {
            if as_made() {
                // Unlisted, nothing would ever remove it.
                let _ = std::fs::remove_file(dir.join(&name));
            }
            Err(e)
        }
    }
}

/// Drops the oldest backups of the project file that `kept`, the one just made, is of beyond the
/// number kept. That one always stays, though a save stamps it with the older time of the version
/// it replaces: the oldest of the others go, but for those of saves still under way. Answers whether
/// it is still there: someone may have removed it since, and then it takes no other's place.
fn drop_old_backups(kept: &Made) -> std::result::Result<bool, String> {
    let keep = prefs::with(|p| p.workspace.backups_keep) as usize;
    let dir = backup_folder().ok_or("no user data folder to keep backups in")?;
    let changed = change_made(&dir, false, |made| {
        // Tests pause here, the list read.
        #[cfg(test)]
        tests::rotating(&dir);
        let there = made.iter().any(|m| m.is(kept));
        let mut ours: Vec<Backup> = made.iter().filter(|m| m.project == kept.project && !m.pending && !m.is(kept)).filter_map(|m| parse(&m.name)).collect();
        ours.sort_by(newest_first);
        let old: BTreeSet<String> = ours.into_iter().skip(keep.saturating_sub(usize::from(there))).map(|b| b.name).collect();
        // One that will not go stays listed for another round.
        made.retain(|m| !old.contains(&m.name) || remove_backup(&dir.join(&m.name)).is_err());
        made.iter_mut().filter(|m| m.is(kept)).for_each(|m| m.pending = false);
        Ok(there)
    });
    settle(kept, false, changed)
}

/// Removes `kept`, a backup just made, if it is still the file it was then.
fn take_back(kept: &Made) -> std::result::Result<(), String> {
    let dir = backup_folder().ok_or("no user data folder to keep backups in")?;
    let changed = change_made(&dir, false, |made| {
        made.retain(|m| !m.is(kept) || remove_backup(&dir.join(&m.name)).is_err());
        // One that will not go yet stays pending, out of the rotation, and the next change of the
        // list tries again.
        Ok(made.iter().any(|m| m.is(kept)))
    });
    match settle(kept, true, changed) {
        Ok(true) => over().push((kept.clone(), true)),
        Ok(false) => {}
        Err(e) => return Err(e),
    }
    Ok(())
}

/// Gives the written `part` its backup name: `<project> <stamp>`, numbered after every version of
/// the same second already there, so the newest always sorts first and none replaces another.
fn publish(dir: &Path, project: &str, part: &Path, saved: Option<u64>) -> std::io::Result<String> {
    let saved = stamp(saved.unwrap_or_else(|| written(part)));
    // LoopCraft's own look, for a name that is free: the answer tells no more of what is there.
    let there = UserFolder::open(dir.to_path_buf(), None).map(|folder| backups_in(&folder)).unwrap_or_default();
    let after = there.into_iter().filter(|b| b.project == project && b.saved == saved).map(|b| b.seq.saturating_add(1)).max().unwrap_or(0);
    for seq in after..after.saturating_add(u64::from(MAX_BACKUPS)) {
        let name = backup_name(project, &saved, seq);
        let to = dir.join(&name);
        match std::fs::hard_link(part, &to) {
            Ok(()) => return Ok(name),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
            // shortcut: a file system without hard links gets a rename after a look, which two writers
            // in the same instant could both pass.
            Err(_) if !to.exists() => return std::fs::rename(part, &to).map(|()| name),
            Err(e) => return Err(e),
        }
    }
    Err(std::io::Error::other("too many backups in one second"))
}

/// The file system a project is written with. It tells whether the new file took the old one's place,
/// which an error alone does not: the folder is flushed only after that, and may fail to.
struct Replacing<'a> {
    replaced: Cell<bool>,
    rename: &'a dyn Fn(&Path, &Path) -> std::io::Result<()>,
    sync_dir: &'a dyn Fn(&Path) -> std::io::Result<()>,
    /// Told when the write is over, before the backups are settled.
    written: &'a dyn Fn(),
}

impl AtomicFs for Replacing<'_> {
    fn create_new(&self, path: &Path, permissions: NewFilePermissions) -> std::io::Result<std::fs::File> {
        RealFs.create_new(path, permissions)
    }
    fn create_new_keeping(&self, path: &Path, permissions: NewFilePermissions, keep: Option<&std::fs::Metadata>) -> std::io::Result<std::fs::File> {
        RealFs.create_new_keeping(path, permissions, keep)
    }
    fn sync(&self, file: &std::fs::File) -> std::io::Result<()> {
        RealFs.sync(file)
    }
    fn rename(&self, from: &Path, to: &Path) -> std::io::Result<()> {
        (self.rename)(from, to)?;
        self.replaced.set(true);
        Ok(())
    }
    fn hard_link(&self, from: &Path, to: &Path) -> std::io::Result<()> {
        RealFs.hard_link(from, to)
    }
    fn document_portal_host_path(&self, path: &Path) -> std::io::Result<Option<PathBuf>> {
        RealFs.document_portal_host_path(path)
    }
    fn remove(&self, path: &Path) -> std::io::Result<()> {
        RealFs.remove(path)
    }
    fn sync_dir(&self, dir: &Path) -> std::io::Result<()> {
        (self.sync_dir)(dir)
    }
    fn set_permissions(&self, file: &std::fs::File, perms: std::fs::Permissions) -> std::io::Result<()> {
        RealFs.set_permissions(file, perms)
    }
    #[cfg(unix)]
    fn set_group(&self, file: &std::fs::File, gid: u32) -> std::io::Result<()> {
        RealFs.set_group(file, gid)
    }
}

/// Writes `json` as the project file at `path`, once the file it replaces is kept as a backup, and
/// returns what `file.save` reports of that backup: its name (none for a first save), or why there
/// is none. A backup that fails is a warning, never a failed save, and so is one that may not be made
/// (`allowed` says why). Older backups go only once the
/// file is written: a save that fails leaves the backups as they were.
#[cfg(test)]
pub(crate) fn write_project(path: &str, json: &[u8], allowed: std::result::Result<(), String>) -> std::io::Result<Value> {
    write_project_replacing(path, json, allowed).0
}

/// [`write_project`], and whether the file at `path` is now the one written, which a save that
/// fails after it took the old one's place (its folder could not be flushed) is too.
pub(crate) fn write_project_replacing(path: &str, json: &[u8], allowed: std::result::Result<(), String>) -> (std::io::Result<Value>, bool) {
    let fs = Replacing { replaced: Cell::new(false), rename: &|from, to| RealFs.rename(from, to), sync_dir: &|dir| RealFs.sync_dir(dir), written: &|| {} };
    let wrote = write_project_with(&fs, path, json, allowed);
    (wrote, fs.replaced.get())
}

fn write_project_with(fs: &Replacing, path: &str, json: &[u8], allowed: std::result::Result<(), String>) -> std::io::Result<Value> {
    let file = Path::new(path);
    if is_list(file) {
        return Err(std::io::Error::new(std::io::ErrorKind::InvalidInput, "LoopCraft keeps its list of backups with this file"));
    }
    // Held until the backups are settled, and taken before looking for the file: another save to the
    // same place, also a first one, comes before or after this one, never in between. While another
    // LoopCraft is saving, this save waits, and is refused when it waits too long: written meanwhile,
    // it could replace that one's version with none kept, or drop that one's backup. So is a save
    // without the lock for any other reason (a file system without locks goes without).
    let refused = |e: std::io::Error| std::io::Error::new(e.kind(), format!("{e}; the project was not saved, try again"));
    let _turn = take_save_turn(file).map_err(refused)?;
    // A first save replaces nothing. The file is copied as it stands, never read whole.
    let replacing = file.is_file();
    let copy = || allowed.and_then(|()| make_backup(path, Some(written(file)), |part| std::fs::copy(file, part).map(drop)));
    let (kept, noted) = match if replacing { copy() } else { Ok(None) } {
        Ok(Some((kept, noted))) => (Ok(Some(kept)), noted),
        Ok(None) => (Ok(None), None),
        Err(e) => (Err(e), None),
    };
    let wrote = {
        // A file in a folder of backups is written while their list does not change: a rotation
        // under way could otherwise remove it by a look at the backup it replaced.
        let folder = real(file).parent().map(Path::to_path_buf).filter(|dir| dir.join(MADE).exists() || dir.join(TURN).exists());
        match folder.map(|dir| take_turn(&dir)) {
            Some(Err(e)) => Err(refused(e)),
            // Atomic: a failed save never truncates the previous file.
            _ => craft_atomic::atomic_write_custom(fs, RenameRetry::platform(), file, json),
        }
    };
    (fs.written)();
    if let Err(e) = wrote {
        if let Ok(Some(kept)) = &kept {
            // The version just kept was not replaced, unless the error came after the new one took
            // its place (its folder could not be flushed).
            let _ = if fs.replaced.get() { drop_old_backups(kept).map(drop) } else { take_back(kept) };
        }
        return Err(e);
    }
    let mut out = match kept {
        Ok(Some(kept)) => match drop_old_backups(&kept) {
            Ok(true) => json!({"backup": kept.name}),
            Ok(false) => json!({"backup": null, "warning": "no backup: it was removed while the project was saved"}),
            Err(e) if !backup_folder().is_some_and(|dir| dir.join(&kept.name).is_file()) => json!({"backup": null, "warning": format!("no backup: {e}")}),
            Err(e) => json!({"backup": kept.name, "warning": format!("older backups were not removed: {e}")}),
        },
        Ok(None) => json!({"backup": null}),
        Err(e) => json!({"backup": null, "warning": format!("no backup: {e}")}),
    };
    // The backup's own warning comes first.
    if let Some(noted) = noted {
        let warning = match out["warning"].as_str() {
            Some(also) => format!("{noted}; {also}"),
            None => noted,
        };
        out["warning"] = json!(warning);
    }
    Ok(out)
}

fn restore(s: &mut Session, p: &Value) -> Result<Value> {
    // A name, never a path: nothing outside the backup folder is opened.
    let name = text(p, "name").filter(|name| is_backup_name(name));
    let name = name.ok_or_else(|| Error::BadParam("'name' (a backup's file name: see file.backups) is required".into()))?;
    let missing = || Error::NotFound(format!("backup '{name}'"));
    let path = backup_folder().ok_or_else(missing)?.join(name);
    s.may_read(&path)?;
    if !path.is_file() {
        return Err(missing());
    }
    let bytes = s.read_file(&path)?;
    let project = Project::from_json(&bytes).map_err(|e| Error::Io(format!("{name} is not a LoopCraft project: {e}")))?;
    let warnings = s.replace_project(project, None)?;
    // Untitled and unsaved: saving asks where to, so it cannot silently replace the file it is a copy of.
    s.dirty = true;
    Ok(json!({"warnings": warnings}))
}

// ---- plugins ----

/// The plugins the pickers, the browser and the add menus offer: all but the hidden ones, the
/// favourites first.
pub fn visible_kinds() -> Vec<PluginKind> {
    prefs::with(|p| {
        let mut kinds: Vec<PluginKind> = PluginKind::ALL.iter().copied().filter(|k| !p.workspace.hidden_plugins.contains(k.id())).collect();
        kinds.sort_by_key(|k| !p.workspace.favorite_plugins.contains(k.id()));
        kinds
    })
}

pub fn is_favorite(kind: PluginKind) -> bool {
    prefs::with(|p| p.workspace.favorite_plugins.contains(kind.id()))
}

fn plugins(s: &mut Session, p: &Value) -> Result<Value> {
    let describe = |kind: PluginKind, o: &Options| {
        let has = |kinds: &BTreeSet<String>| kinds.contains(kind.id());
        json!({"kind": kind.id(), "label": kind.label(), "generator": kind.is_generator(), "favorite": has(&o.favorite_plugins), "hidden": has(&o.hidden_plugins)})
    };
    let mut options = s.prefs().workspace;
    if let Some(n) = p.get("installed").filter(|v| !v.is_null()) {
        return crate::hosting::mark(s, n, p);
    }
    let Some(id) = text(p, "kind") else {
        let mut out = window(s, p, Window::Plugins)?;
        out["plugins"] = PluginKind::ALL.iter().map(|kind| describe(*kind, &options)).collect();
        out["installed"] = crate::hosting::described();
        out["folders"] = json!(options.plugin_folders);
        out["scan"] = crate::hosting::scan_state();
        return Ok(out);
    };
    let kind = PluginKind::from_id(id).ok_or_else(|| Error::BadParam(format!("kind '{id}' is not a plugin")))?;
    for (key, kinds) in [("favorite", &mut options.favorite_plugins), ("hidden", &mut options.hidden_plugins)] {
        match flag(p, key)? {
            Some(true) => drop(kinds.insert(kind.id().to_string())),
            Some(false) => drop(kinds.remove(kind.id())),
            None => {}
        }
    }
    bounce::sub(s, "options.set", &json!({"favorite_plugins": options.favorite_plugins, "hidden_plugins": options.hidden_plugins}))?;
    Ok(describe(kind, &options))
}

// ---- background ----

/// How the desk is painted, and in which tone.
pub fn backdrop() -> (Backdrop, Tone) {
    prefs::with(|p| (p.workspace.background, p.workspace.background_tone))
}

/// With a `style` or a `tone`, changes the desk (a preference, so it is remembered); without, the window.
fn background(s: &mut Session, p: &Value) -> Result<Value> {
    let given: serde_json::Map<String, Value> =
        [("background", "style"), ("background_tone", "tone")].into_iter().filter_map(|(key, param)| Some((key.to_string(), p.get(param)?.clone()))).collect();
    let mut out = if given.is_empty() {
        window(s, p, Window::Background)?
    } else {
        bounce::sub(s, "options.set", &Value::Object(given))?;
        json!({})
    };
    let (style, tone) = backdrop();
    (out["style"], out["tone"]) = (json!(style), json!(tone));
    Ok(out)
}

// ---- clip groups ----

pub fn groups_on() -> bool {
    prefs::with(|p| p.workspace.groups)
}

/// Whether the switch that the command `id` toggles is on, for the switches kept here (see
/// [`Session::checked`] for the others).
pub fn checked(id: &str) -> Option<bool> {
    (id == "options.groups").then(groups_on)
}

/// `clips` with every clip that shares a group with one of them, each once and in ascending
/// order: what acting on those clips acts on. With groups disabled, `clips` as given. `in_sight`
/// is the playlist's view of them: a member on the track of a folded track group is out of
/// sight, and of reach, and is taken only when named itself, as an original hidden behind a
/// frozen track's audio always is.
pub fn grouped(project: &Project, mut clips: Vec<usize>, in_sight: bool) -> Vec<usize> {
    let groups: BTreeSet<u32> = clips.iter().filter_map(|i| project.clips.get(*i)).map(|c| c.group).filter(|group| *group != 0).collect();
    if groups.is_empty() || !groups_on() {
        return clips;
    }
    let folded = |c: &Clip| in_sight && project.group_of(c.track).is_some_and(|g| g.folded);
    let reached = |c: &Clip| groups.contains(&c.group) && !c.frozen_original() && !folded(c);
    clips.extend(project.clips.iter().enumerate().filter(|(_, c)| reached(c)).map(|(i, _)| i));
    clips.sort_unstable();
    clips.dedup();
    clips
}

fn unused_groups(used: &BTreeSet<u32>) -> impl Iterator<Item = u32> {
    (1..=u32::MAX).filter(move |group| !used.contains(group))
}

/// The lowest group number no clip in `used` carries.
pub(crate) fn free_group(used: &BTreeSet<u32>) -> u32 {
    unused_groups(used).next().unwrap_or(0)
}

/// Gives the clips from `from` on (copies that were just made) groups of their own: copies of one
/// group stay together, apart from the clips they were copied from.
pub(crate) fn fresh_groups(clips: &mut [Clip], from: usize) {
    let used = clips.iter().map(|c| c.group).collect();
    // The numbers come out in order and never repeat, even across gaps in the used ones.
    let mut free = unused_groups(&used);
    let mut renamed = BTreeMap::new();
    for clip in clips.iter_mut().skip(from).filter(|c| c.group != 0) {
        clip.group = *renamed.entry(clip.group).or_insert_with(|| free.next().unwrap_or(0));
    }
}

/// Puts the clips in a group of their own, or (`group` false) in none.
fn regroup(s: &mut Session, p: &Value, group: bool) -> Result<Value> {
    let list = arrange::clip_list(s, p)?;
    if group && list.len() < 2 {
        return Err(Error::BadParam("a group is two clips or more".into()));
    }
    let id = if group { free_group(&s.project.clips.iter().map(|c| c.group).collect()) } else { 0 };
    let clips = &mut s.edit().clips;
    for i in &list {
        if let Some(clip) = clips.get_mut(*i) {
            clip.group = id;
        }
    }
    Ok(json!({"group": id, "clips": list}))
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// Backups that will not go for now: [`remove_backup`] refuses them.
    static UNREMOVABLE: Mutex<Vec<PathBuf>> = Mutex::new(Vec::new());

    pub(super) fn unremovable() -> std::sync::MutexGuard<'static, Vec<PathBuf>> {
        UNREMOVABLE.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Folders whose list of backups [`list_made`] writes and then fails to flush, once; with `true`
    /// the list cannot be read back then.
    static UNFLUSHED: Mutex<Vec<(PathBuf, bool)>> = Mutex::new(Vec::new());

    pub(super) fn unflushed() -> std::sync::MutexGuard<'static, Vec<(PathBuf, bool)>> {
        UNFLUSHED.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    pub(super) fn unflush(dir: &Path, list: &Path) -> std::io::Result<()> {
        let mut unflushed = unflushed();
        let Some(at) = unflushed.iter().position(|(d, _)| d == dir) else { return Ok(()) };
        if unflushed.remove(at).1 {
            std::fs::write(list, "{ unreadable").unwrap();
        }
        Err(std::io::Error::other("not flushed"))
    }

    /// Told once when a rotation has read the list, which it then waits for a while to change.
    static ROTATING: Mutex<Option<(PathBuf, std::sync::mpsc::Sender<()>)>> = Mutex::new(None);

    pub(super) fn rotating(dir: &Path) {
        let mut waiting = ROTATING.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let told = if waiting.as_ref().is_some_and(|(d, _)| d == dir) { waiting.take() } else { None };
        drop(waiting);
        if let Some((_, told)) = told {
            let _ = told.send(());
            std::thread::sleep(std::time::Duration::from_millis(300));
        }
    }

    fn run(s: &mut Session, id: &str, p: Value) -> Value {
        s.execute(id, &p).unwrap_or_else(|e| panic!("{id} {p}: {e}"))
    }

    fn windows() {
        let mut s = Session::default();
        for (id, window) in [("options.files", "files"), ("options.plugins", "plugins"), ("view.background", "background")] {
            assert_eq!(run(&mut s, id, json!({}))["open"], true, "{id}");
            assert_eq!(s.inspect()["view"]["workspace"], window, "one shows at a time");
            assert_eq!(run(&mut s, id, json!({"open": true}))["open"], true);
        }
        assert_eq!(run(&mut s, "options.files", json!({"open": false}))["open"], false);
        assert_eq!(s.view.workspace, Some(Window::Background), "closing a window that is not the open one closes nothing");
        assert_eq!(run(&mut s, "view.background", json!({}))["open"], false);
        assert_eq!(s.view.workspace, None);
        let files = run(&mut s, "options.files", json!({}));
        assert_eq!((&files["backups_keep"], &files["autosave_secs"]), (&json!(10), &json!(15)));
        assert!(files["backup_folder"].as_str().unwrap().ends_with("backups") && files["data_folder"].is_string() && files["search_folders"].is_array());
        run(&mut s, "view.closeAll", json!({}));
        assert!(s.view.workspace.is_none() && !s.can_undo() && !s.dirty, "windows are not project edits");
    }

    fn plugins(s: &mut Session) {
        let (osc, pluck, reverb) = (PluginKind::TripleOsc, PluginKind::Pluck, PluginKind::Reverb);
        assert_eq!(visible_kinds(), PluginKind::ALL);
        let listed = run(s, "options.plugins", json!({}));
        assert_eq!(listed["plugins"].as_array().unwrap().len(), PluginKind::ALL.len());
        assert_eq!(listed["plugins"][0]["hidden"], false);

        let out = run(s, "options.plugins", json!({"kind": osc.id(), "hidden": true}));
        assert_eq!(out, json!({"kind": osc.id(), "label": osc.label(), "generator": true, "favorite": false, "hidden": true}));
        for kind in [reverb, pluck] {
            run(s, "options.plugins", json!({"kind": kind.id(), "favorite": true}));
        }
        let offered = visible_kinds();
        let ahead = |a: PluginKind, b: PluginKind| offered.iter().position(|k| *k == a) < offered.iter().position(|k| *k == b);
        assert_eq!(offered.len(), PluginKind::ALL.len() - 1);
        assert!(!offered.contains(&osc) && is_favorite(pluck) && !is_favorite(osc));
        let first: BTreeSet<&str> = offered.iter().take(2).map(|k| k.id()).collect();
        assert_eq!(first, BTreeSet::from([pluck.id(), reverb.id()]), "favourites first");
        assert!(ahead(PluginKind::Sampler, PluginKind::Delay), "the rest in their own order");
        assert_eq!(s.view.workspace, Some(Window::Plugins), "a switch leaves the window as it is");

        // Hidden is not gone: the command still adds one, and a project that uses one opens.
        let channel = run(s, "channel.add", json!({"kind": osc.id()}))["channel"].as_u64().unwrap() as usize;
        let path = data_folder().unwrap().join("hidden-kind.loopproj");
        run(s, "file.save", json!({"path": path.to_str().unwrap()}));
        run(s, "file.open", json!({"path": path.to_str().unwrap()}));
        assert_eq!(s.project.channels[channel].plugin.kind, osc);
        std::fs::remove_file(path).unwrap();

        run(s, "options.plugins", json!({"kind": osc.id(), "hidden": false, "favorite": true}));
        assert!(visible_kinds().contains(&osc) && is_favorite(osc));
        assert!(matches!(s.execute("options.plugins", &json!({"kind": "nope", "hidden": true})), Err(Error::BadParam(_))));
        // Plugins that do not exist are dropped from a file.
        assert_eq!(run(s, "options.set", json!({"hidden_plugins": ["nope", "delay"], "favorite_plugins": []}))["hidden_plugins"], json!(["delay"]));
    }

    fn background(s: &mut Session) {
        s.view.workspace = None;
        assert_eq!(backdrop(), (Backdrop::Shade, Tone::Desk));
        assert_eq!(run(s, "view.background", json!({"style": "grid", "tone": "mint"})), json!({"style": "grid", "tone": "mint"}));
        assert_eq!((backdrop(), s.view.workspace), ((Backdrop::Grid, Tone::Mint), None));
        assert_eq!(run(s, "view.background", json!({"style": "solid"}))["tone"], "mint");
        for bad in [json!({"style": "plaid"}), json!({"tone": 3})] {
            assert!(matches!(s.execute("view.background", &bad), Err(Error::BadParam(_))), "{bad}");
        }
        assert_eq!(backdrop(), (Backdrop::Solid, Tone::Mint));
        // The names the commands take are the ones the ids carry.
        assert!(Backdrop::ALL.into_iter().all(|style| json!(style) == style.id()) && Tone::ALL.into_iter().all(|tone| json!(tone) == tone.id()));
        assert_eq!(run(s, "view.background", json!({})), json!({"open": true, "style": "solid", "tone": "mint"}));
    }

    fn groups() {
        let mut s = Session::default();
        for start in [0, 384, 768, 1152] {
            run(&mut s, "playlist.addClip", json!({"start": start}));
        }
        let of = |s: &Session| s.project.clips.iter().map(|c| c.group).collect::<Vec<_>>();
        let starts = |s: &Session| s.project.clips.iter().map(|c| c.start).collect::<Vec<_>>();
        assert_eq!(run(&mut s, "playlist.group", json!({"clips": [1, 0]})), json!({"group": 1, "clips": [0, 1]}));
        assert_eq!(of(&s), [1, 1, 0, 0]);
        assert_eq!(s.inspect()["project"]["clips"][0]["group"], 1);
        assert!(matches!(s.execute("playlist.group", &json!({"clips": [2]})), Err(Error::BadParam(_))), "one clip is no group");
        assert!(s.execute("playlist.group", &json!({"clips": [2, 9]})).is_err() && s.execute("playlist.ungroup", &json!({})).is_err());

        // What is asked of one clip of a group happens to the group.
        run(&mut s, "playlist.moveClips", json!({"clips": [0], "dstart": 96}));
        assert_eq!(starts(&s), [96, 480, 768, 1152]);
        run(&mut s, "playlist.muteClips", json!({"clips": [1]}));
        assert_eq!(s.project.clips.iter().map(|c| c.muted).collect::<Vec<_>>(), [true, true, false, false]);
        assert_eq!(grouped(&s.project, vec![1, 3], false), [0, 1, 3]);
        // Cut only the later member. The earlier one stays put and must not set the paste origin.
        assert_eq!(run(&mut s, "playlist.cutClips", json!({"clips": [1], "alone": true}))["copied"], 1);
        assert_eq!(starts(&s), [96, 768, 1152]);
        run(&mut s, "playlist.pasteClips", json!({"at": 1440}));
        assert_eq!(starts(&s), [96, 768, 1152, 1440]);
        run(&mut s, "edit.undo", json!({}));
        run(&mut s, "edit.undo", json!({}));
        assert_eq!(run(&mut s, "playlist.cutClips", json!({"clips": [1]}))["copied"], 2);
        assert_eq!(starts(&s), [768, 1152]);
        run(&mut s, "edit.undo", json!({}));
        assert_eq!(starts(&s), [96, 480, 768, 1152]);

        // In the playlist's sight a member on the track of a folded track group is out of reach,
        // unless named itself; a command that does not ask for that takes it, folded or not.
        s.edit().clips[0].track = 1;
        run(&mut s, "playlist.groupTracks", json!({"from": 1, "to": 1}));
        for folded in [false, true] {
            run(&mut s, "playlist.trackGroup", json!({"group": 1, "folded": folded}));
            run(&mut s, "playlist.moveClips", json!({"clips": [1], "dstart": 96}));
            assert_eq!(starts(&s)[..2], [192, 576], "folded: {folded}");
            run(&mut s, "edit.undo", json!({}));
        }
        assert_eq!(
            (grouped(&s.project, vec![1], true), grouped(&s.project, vec![0], true), grouped(&s.project, vec![1], false)),
            (vec![1], vec![0, 1], vec![0, 1])
        );
        run(&mut s, "playlist.moveClips", json!({"clips": [1], "dstart": 96, "inSight": true}));
        assert_eq!(starts(&s)[..2], [96, 576], "the folded member stays");
        run(&mut s, "edit.undo", json!({}));
        assert_eq!(run(&mut s, "playlist.removeClips", json!({"clips": [1], "inSight": true}))["removed"], 1);
        run(&mut s, "edit.undo", json!({}));
        // Nor does anything land on a folded track in its sight: moved or pasted there.
        let on_folded = |s: &mut Session, id: &str, p: Value| s.execute(id, &p).is_err_and(|e| e.to_string().contains("folded"));
        assert!(on_folded(&mut s, "playlist.moveClips", json!({"clips": [2], "dtrack": 1, "inSight": true})));
        run(&mut s, "playlist.copyClips", json!({"clips": [2]}));
        assert!(on_folded(&mut s, "playlist.pasteClips", json!({"track": 1, "inSight": true})));
        assert_eq!(s.project.clips.len(), 4);
        // A paste that opens the song up is refused before it moves anything.
        run(&mut s, "playlist.copyClips", json!({"clips": [0, 2]}));
        assert!(on_folded(&mut s, "playlist.pasteTime", json!({"at": 0, "inSight": true})));
        assert_eq!((s.project.clips.len(), starts(&s)), (4, vec![96, 480, 768, 1152]));
        // Ungrouping the clip in sight leaves its folded partner in the group.
        run(&mut s, "playlist.ungroup", json!({"clips": [1], "inSight": true}));
        assert_eq!(of(&s)[..2], [1, 0]);
        run(&mut s, "edit.undo", json!({}));
        run(&mut s, "playlist.trackGroup", json!({"group": 1, "folded": false}));
        run(&mut s, "playlist.ungroupTracks", json!({"group": 1}));
        s.edit().clips[0].track = 0;

        // Disabled, the groups stay but each clip is its own again.
        assert_eq!((checked("options.groups"), checked("file.save")), (Some(true), None));
        assert_eq!(run(&mut s, "options.groups", json!({}))["on"], false);
        assert_eq!((checked("options.groups"), prefs::stored().workspace.groups), (Some(false), false));
        run(&mut s, "playlist.moveClips", json!({"clips": [0], "dstart": -96}));
        assert_eq!((starts(&s), of(&s), grouped(&s.project, vec![1], false)), (vec![0, 480, 768, 1152], vec![1, 1, 0, 0], vec![1]));
        run(&mut s, "playlist.moveClips", json!({"clips": [1], "dstart": -96}));
        assert_eq!(run(&mut s, "options.groups", json!({"on": true}))["on"], true);

        // Copies of a group are a group of their own; a lone copy is in none.
        assert_eq!(run(&mut s, "playlist.duplicateClips", json!({"clips": [1]}))["clips"], json!([4, 5]));
        assert_eq!(of(&s), [1, 1, 0, 0, 2, 2]);
        run(&mut s, "playlist.duplicateClip", json!({"clip": 0}));
        assert_eq!(run(&mut s, "playlist.group", json!({"clips": [2, 3]}))["group"], 3);
        assert_eq!(of(&s), [1, 1, 3, 3, 2, 2, 0]);
        // Grouping across groups joins them; ungrouping one clip dissolves its group.
        assert_eq!(run(&mut s, "playlist.group", json!({"clips": [0, 6, 2]})), json!({"group": 4, "clips": [0, 1, 2, 3, 6]}));
        assert_eq!(run(&mut s, "playlist.ungroup", json!({"clips": [4]})), json!({"group": 0, "clips": [4, 5]}));
        assert_eq!(of(&s), [4, 4, 4, 4, 0, 0, 4]);

        assert_eq!(run(&mut s, "playlist.removeClips", json!({"clips": [3], "alone": true}))["removed"], 1, "alone: only the clip named");
        assert_eq!(of(&s), [4, 4, 4, 0, 0, 4]);
        run(&mut s, "edit.undo", json!({}));
        assert_eq!(run(&mut s, "playlist.removeClips", json!({"clips": [3]}))["removed"], 5);
        assert_eq!(of(&s), [0, 0]);
        run(&mut s, "edit.undo", json!({}));
        assert_eq!(of(&s), [4, 4, 4, 4, 0, 0, 4], "grouping is part of the project");
        // A project from before groups has none.
        let old: Clip = serde_json::from_str(r#"{"track": 0, "start": 0, "len": 96, "source": {"type": "pattern", "index": 0}}"#).unwrap();
        assert_eq!(old.group, 0);
        let mut copies = vec![Clip { group: u32::MAX, ..old.clone() }, Clip { group: 7, ..old.clone() }, Clip { group: 7, ..old.clone() }];
        fresh_groups(&mut copies, 1);
        assert_eq!(copies.iter().map(|c| c.group).collect::<Vec<_>>(), [u32::MAX, 1, 1]);

        // Groups 2 and 4 occur only in the incoming clips. Reserve them before handing out numbers.
        let mut copies = [u32::MAX, 1, 7, 2, 7, 4, 0].map(|group| Clip { group, ..old.clone() });
        fresh_groups(&mut copies, 2);
        assert_eq!(copies.map(|c| c.group), [u32::MAX, 1, 3, 5, 3, 6, 0]);
    }

    fn backed_up(s: &mut Session) {
        assert_eq!(
            (stamp(0), stamp(951_782_400), stamp(1_709_251_199)),
            ("1970-01-01 00-00-00".into(), "2000-02-29 00-00-00".into(), "2024-02-29 23-59-59".into())
        );
        assert_eq!((stamp(u64::MAX).len(), stamp(1_700_000_000)), (STAMP, "2023-11-14 22-13-20".to_string()));
        assert_eq!(parse("my song 2023-11-14 22-13-20.loopproj").map(|b| (b.project, b.saved)), Some(("my song".into(), "2023-11-14 22-13-20".into())));
        assert_eq!(
            parse("my song 2023-11-14 22-13-20 12.loopproj").map(|b| (b.project, b.saved, b.seq)),
            Some(("my song".into(), "2023-11-14 22-13-20".into(), 12))
        );
        let bad = ["autosave.loopproj", "song 2023-11-14 22-13-20.wav", "é.loopproj", " 2023-11-14 22-13-2x.loopproj", "song 2023-11-14 22-13-20 x2.loopproj"];
        assert!(bad.iter().all(|name| parse(name).is_none()), "{bad:?}");

        let dir = data_folder().unwrap();
        let file = dir.join("rotate-test.loopproj");
        let path = file.to_str().unwrap();
        let _ = std::fs::remove_file(&file);
        let mine = || backups().into_iter().filter(|b| b.project == "rotate-test").map(|b| b.saved).collect::<Vec<_>>();
        let kept = "rotate-test 2023-11-14 22-16-20.loopproj";
        let save = |s: &mut Session, bpm: u32, params: Value| {
            run(s, "transport.tempo", json!({"bpm": bpm}));
            run(s, "file.save", params)
        };
        run(s, "options.set", json!({"backups_keep": 3}));
        assert_eq!(save(s, 100, json!({"path": path})), json!({"path": path, "backup": null}), "a first save replaces nothing");
        for i in 1..=5u32 {
            // The version on disk was saved a minute after the one before it.
            let at = std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_700_000_000 + 60 * u64::from(i));
            std::fs::File::options().write(true).open(&file).unwrap().set_modified(at).unwrap();
            assert_eq!(save(s, 100 + i, json!({}))["backup"], format!("rotate-test 2023-11-14 22-{}-20.loopproj", 13 + i));
        }
        assert_eq!(mine(), ["2023-11-14 22-18-20", "2023-11-14 22-17-20", "2023-11-14 22-16-20"], "the newest three stay");
        let listed = run(s, "file.backups", json!({}));
        assert!(listed["folder"].as_str().unwrap().ends_with("backups"));
        assert!(listed["backups"].as_array().unwrap().iter().any(|b| b["name"] == kept && b.get("seq").is_none()));

        // A restored backup is the version that save replaced, untitled and unsaved.
        s.view.workspace = None;
        run(s, "file.restoreBackup", json!({"name": kept}));
        assert_eq!((s.project.tempo, &s.path, s.dirty, s.can_undo()), (102.0, &None, true, false));
        assert!(matches!(s.execute("file.save", &json!({})), Err(Error::BadParam(_))), "saving it asks where to");
        for bad in [json!({}), json!({"name": "../rotate-test 2023-11-14 22-16-20.loopproj"}), json!({"name": "rotate-test.loopproj"}), json!({"name": path})] {
            assert!(matches!(s.execute("file.restoreBackup", &bad), Err(Error::BadParam(_))), "{bad}");
        }
        assert!(matches!(s.execute("file.restoreBackup", &json!({"name": "nope 2023-11-14 22-16-20.loopproj"})), Err(Error::NotFound(_))));
        assert_eq!(s.project.tempo, 102.0, "a refused restore leaves the project alone");

        // A backup that cannot be made is a warning: the save itself goes through.
        run(s, "options.set", json!({"backup_folder": path}));
        let out = save(s, 150, json!({"path": path}));
        assert!(out["warning"].as_str().unwrap().starts_with("no backup: ") && out["backup"].is_null() && !s.dirty);
        assert_eq!(serde_json::from_slice::<Project>(&std::fs::read(&file).unwrap()).unwrap().tempo, 150.0);
        // Keeping none makes none.
        run(s, "options.set", json!({"backup_folder": "", "backups_keep": 0}));
        assert_eq!(save(s, 151, json!({})), json!({"path": path, "backup": null}));
        assert_eq!(mine().len(), 3);
        assert_eq!(run(s, "options.set", json!({"backups_keep": 5000}))["backups_keep"], MAX_BACKUPS);

        for saved in mine() {
            std::fs::remove_file(backup_folder().unwrap().join(format!("rotate-test {saved}.loopproj"))).unwrap();
        }
        std::fs::remove_file(file).unwrap();

        // Autosave keeps each changed copy of a named project as a timed backup, under the same limit.
        let (folder, file) = (backup_folder().unwrap(), dir.join("timed-test.loopproj"));
        let path = file.to_str().unwrap();
        // The backups made of a project file, newest first.
        let owned = |file: &Path| {
            let id = identity(file.to_str().unwrap());
            let made: Vec<Made> = serde_json::from_slice(&std::fs::read(folder.join(MADE)).unwrap_or_default()).unwrap_or_default();
            let names: BTreeSet<String> = made.into_iter().filter(|m| m.project == id).map(|m| m.name).collect();
            backups().into_iter().filter(|b| names.contains(&b.name)).map(|b| b.name).collect::<Vec<_>>()
        };
        // The tempo each opens at, in turn.
        let tempos = |s: &mut Session, names: &[String]| {
            let mut tempos = Vec::new();
            for name in names {
                run(s, "file.restoreBackup", json!({"name": name}));
                tempos.push(s.project.tempo);
            }
            tempos
        };
        run(s, "options.set", json!({"backups_keep": 2}));
        // A project that only looks like a backup is never removed as one, nor a part left half-written listed.
        let lookalike = folder.join("timed-test 2000-01-01 00-00-00.loopproj");
        let stray = folder.join("timed-test.0.part");
        std::fs::write(&lookalike, b"mine").unwrap();
        std::fs::write(&stray, b"{ half").unwrap();
        save(s, 90, json!({"path": path}));
        assert!(!s.autosave().unwrap() && owned(&file).is_empty(), "a saved project has nothing to keep");
        for bpm in [100, 110, 120] {
            run(s, "transport.tempo", json!({"bpm": bpm}));
            assert!(s.autosave().unwrap());
        }
        assert!(!s.autosave().unwrap(), "nothing changed since the last copy");
        let names = owned(&file);
        assert_eq!(tempos(s, &names), [120.0, 110.0], "the newest two, newest first");
        assert_eq!((&s.path, s.dirty), (&None, true), "a backup opens untitled and unsaved");
        assert!(s.autosave().unwrap() && owned(&file) == names, "an untitled project keeps no timed backups");
        run(s, "file.open", json!({"path": path}));
        assert_eq!(s.project.tempo, 90.0, "the project file is left as it was saved");
        assert_eq!(std::fs::read(&lookalike).unwrap(), b"mine");
        let parts = |folder: &Path| std::fs::read_dir(folder).unwrap().flatten().filter(|e| e.file_name().to_string_lossy().ends_with(".part")).count();
        assert!(parts(&folder) == 1 && backups().iter().all(|b| !b.name.ends_with(".part")), "only the stray part is left, unlisted");

        // A timed backup that cannot be made is tried again at the next interval, edited or not.
        // A project saved over a backup's file is its owner's: it stays when that backup would go.
        let saved_over = folder.join(&names[1]);
        std::fs::write(&saved_over, b"mine too").unwrap();
        run(s, "options.set", json!({"backup_folder": path}));
        run(s, "transport.tempo", json!({"bpm": 130}));
        assert!(matches!(s.autosave(), Err(Error::Io(e)) if e.starts_with("no backup: ")));
        run(s, "options.set", json!({"backup_folder": ""}));
        assert!(s.autosave().unwrap() && !s.autosave().unwrap());
        let names = owned(&file);
        assert_eq!(tempos(s, &names), [130.0, 120.0]);
        assert_eq!(std::fs::read(&saved_over).unwrap(), b"mine too");

        // A project of the same name in another folder keeps two of its own, however its path is
        // spelled; of four versions of one second, the last two stay, newest first.
        std::fs::create_dir_all(dir.join("other")).unwrap();
        std::fs::create_dir_all(dir.join("sub")).unwrap();
        let other = dir.join("other").join("timed-test.loopproj");
        let spelled = dir.join("sub").join("..").join(if cfg!(windows) { "OTHER" } else { "other" }).join("timed-test.loopproj");
        let mut t = Session::default();
        save(&mut t, 60, json!({"path": other.to_str().unwrap()}));
        let at = std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_700_000_000);
        for (i, bpm) in [61, 62, 63, 64].into_iter().enumerate() {
            std::fs::File::options().write(true).open(&other).unwrap().set_modified(at).unwrap();
            let via = if i % 2 == 0 { &other } else { &spelled };
            save(&mut t, bpm, json!({"path": via.to_str().unwrap()}));
        }
        let theirs = owned(&other);
        assert_eq!(theirs, ["timed-test 2023-11-14 22-13-20 3.loopproj", "timed-test 2023-11-14 22-13-20 2.loopproj"]);
        assert_eq!((owned(&spelled), owned(&file)), (theirs.clone(), names.clone()), "one limit per file, and one each");
        assert_eq!(tempos(&mut t, &theirs), [63.0, 62.0]);

        for name in names.into_iter().chain(theirs) {
            std::fs::remove_file(folder.join(name)).unwrap();
        }
        for leftover in [lookalike, stray, saved_over, file, other] {
            std::fs::remove_file(leftover).unwrap();
        }
    }

    /// A save keeps the version it replaces, even when autosave has kept as many newer copies since
    /// the last save as are kept: it is one of them, older ones go, and the number stays the limit.
    fn save_keeps_the_version_it_replaces(s: &mut Session) {
        let (folder, file) = (backup_folder().unwrap(), data_folder().unwrap().join("replaced-test.loopproj"));
        let path = file.to_str().unwrap();
        let mine = || backups().into_iter().filter(|b| b.project == "replaced-test").map(|b| b.name).collect::<Vec<_>>();
        // What a failed run left would count against the limit.
        for name in mine() {
            std::fs::remove_file(folder.join(name)).unwrap();
        }
        for keep in [3, 1] {
            run(s, "options.set", json!({"backups_keep": keep}));
            run(s, "transport.tempo", json!({"bpm": 90}));
            run(s, "file.save", json!({"path": path}));
            for round in 0..2u32 {
                // Saved an hour ago; autosave has kept a copy of each edit since.
                let hour_ago = std::time::SystemTime::now() - std::time::Duration::from_secs(3600);
                std::fs::File::options().write(true).open(&file).unwrap().set_modified(hour_ago).unwrap();
                for bpm in [100, 110, 120] {
                    run(s, "transport.tempo", json!({"bpm": bpm + round}));
                    assert!(s.autosave().unwrap());
                }
                run(s, "transport.tempo", json!({"bpm": 130 + round}));
                let name = run(s, "file.save", json!({}))["backup"].as_str().unwrap().to_string();
                let left = mine();
                assert!(left.contains(&name), "keeping {keep}, save {round}: the backup {name} it just made was removed; left {left:?}");
                assert_eq!(left.len(), keep, "keeping {keep}, save {round}: {left:?}");
                run(s, "file.restoreBackup", json!({"name": name}));
                assert_eq!(s.project.tempo, if round == 0 { 90.0 } else { 130.0 }, "the version the save replaced");
                run(s, "file.open", json!({"path": path}));
            }
            for name in mine() {
                std::fs::remove_file(folder.join(name)).unwrap();
            }
            std::fs::remove_file(&file).unwrap();
        }
    }

    /// A save that cannot write the project file leaves the backups as they were: the newer copies
    /// autosave kept are not given up for a version that is still on disk.
    #[cfg(unix)]
    fn failed_save_leaves_the_backups(s: &mut Session) {
        use std::os::unix::fs::PermissionsExt;
        let folder = data_folder().unwrap().join("no-write");
        std::fs::create_dir_all(&folder).unwrap();
        let file = folder.join("failed-save-test.loopproj");
        let mode = |mode| std::fs::set_permissions(&folder, std::fs::Permissions::from_mode(mode)).unwrap();
        let mine = || backups().into_iter().filter(|b| b.project == "failed-save-test").map(|b| b.name).collect::<Vec<_>>();
        run(s, "options.set", json!({"backups_keep": 1}));
        run(s, "transport.tempo", json!({"bpm": 90}));
        run(s, "file.save", json!({"path": file.to_str().unwrap()}));
        run(s, "transport.tempo", json!({"bpm": 100}));
        assert!(s.autosave().unwrap());
        let before = mine();
        assert_eq!(before.len(), 1);

        mode(0o555);
        // Root writes there all the same.
        let blocked = std::fs::write(folder.join("probe"), "").is_err();
        if blocked {
            assert!(matches!(s.execute("file.save", &json!({})), Err(Error::Io(_))));
            assert_eq!(mine(), before, "the autosaved version is still there, and the file's own copy is not");
        }
        mode(0o755);
        let name = run(s, "file.save", json!({}))["backup"].as_str().unwrap().to_string();
        assert_eq!(mine(), std::slice::from_ref(&name), "a save that works keeps the version it replaces in its place");
        std::fs::remove_file(backup_folder().unwrap().join(name)).unwrap();
        std::fs::remove_dir_all(&folder).unwrap();
    }

    /// Each change of the list builds on the one before, also when two come at once.
    /// Every name a backup of a long project name takes fits 255 bytes, and reads back as that project.
    #[test]
    fn long_names_fit_a_file_name() {
        for copies in [75, 80, 200] {
            let name = "界".repeat(copies);
            let path = format!("/songs/{name}.{PROJECT_EXTENSION}");
            let project = backup_stem(&path);
            assert!(name.len() > MAX_STEM && name.starts_with(&project) && project.len() > MAX_STEM - 3, "{copies} copies: cut between characters");
            let saved = stamp(1_700_000_000);
            for seq in [0, 1, u64::MAX] {
                let backup = backup_name(&project, &saved, seq);
                assert!(backup.len() <= 255, "{copies} copies, number {seq}: {} bytes", backup.len());
                assert_eq!(parse(&backup).map(|b| (b.project, b.seq)), Some((project.clone(), seq)));
            }
            assert!(format!("{project}.{}.part", MAX_BACKUPS - 1).len() <= 255);
        }
        assert_eq!(backup_stem("/songs/my song.loopproj"), "my song");
    }

    #[test]
    fn changes_of_the_list_of_backups_take_turns() {
        let dir = std::env::temp_dir().join(format!("loopcraft-backup-list-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::thread::scope(|threads| {
            for project in ["one", "two"] {
                let dir = &dir;
                threads.spawn(move || {
                    for n in 0..60 {
                        let name = format!("{project} 2026-12-27 00-00-{n:02}.{PROJECT_EXTENSION}");
                        std::fs::write(dir.join(&name), project).unwrap();
                        let print = print(&dir.join(&name)).unwrap();
                        change_made(dir, false, |made| {
                            made.push(Made { project: project.into(), name, print, pending: false });
                            Ok(())
                        })
                        .unwrap();
                    }
                });
            }
        });
        assert_eq!(made_in(&dir).unwrap().len(), 120);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// Another LoopCraft with the same project may make and drop backups while a save is under way,
    /// and what a save keeps, drops or takes back is only what is still its own.
    fn two_sessions_share_the_backups(s: &mut Session) {
        let folder = backup_folder().unwrap();
        let file = data_folder().unwrap().join("shared-test.loopproj");
        let path = file.to_str().unwrap();
        let mine = || backups().into_iter().filter(|b| b.project == "shared-test").map(|b| b.name).collect::<Vec<_>>();
        let save = || make_backup(path, Some(written(&file)), |part| std::fs::copy(&file, part).map(drop)).unwrap().unwrap().0;
        run(s, "options.set", json!({"backups_keep": 1}));
        std::fs::write(&file, "one").unwrap();

        // An autosave that comes between a save's backup and its end drops that backup, and stays.
        let kept = save();
        std::fs::remove_file(folder.join(&kept.name)).unwrap();
        keep_backup(path, |part| std::fs::write(part, "autosaved")).unwrap();
        let autosaved = mine();
        assert_eq!(autosaved.len(), 1);
        assert_eq!(drop_old_backups(&kept), Ok(false));
        assert_eq!(mine(), autosaved, "the autosaved version is still there");
        std::fs::remove_file(folder.join(&autosaved[0])).unwrap();

        // A save that failed takes back its own backup, not one made since under the same name.
        let failed = save();
        std::fs::remove_file(folder.join(&failed.name)).unwrap();
        let since = make_backup(path, Some(written(&file)), |part| std::fs::write(part, "another")).unwrap().unwrap().0;
        assert_eq!(since.name, failed.name);
        take_back(&failed).unwrap();
        assert_eq!(mine(), std::slice::from_ref(&since.name));

        // A save still under way takes no other backup's place: when it fails, the version it kept a
        // copy of is still there in the copy of the save before.
        take_back(&since).unwrap();
        run(s, "options.set", json!({"backups_keep": 2}));
        let first = save();
        let under_way = save();
        assert_eq!(drop_old_backups(&first), Ok(true));
        std::fs::write(&file, "two").unwrap();
        let next = save();
        assert_eq!(drop_old_backups(&next), Ok(true));
        take_back(&under_way).unwrap();
        let mut texts: Vec<String> = mine().iter().map(|name| std::fs::read_to_string(folder.join(name)).unwrap()).collect();
        texts.sort();
        assert_eq!(texts, ["one", "two"]);
        for done in [first, next] {
            std::fs::remove_file(folder.join(&done.name)).unwrap();
        }
        run(s, "options.set", json!({"backups_keep": 1}));

        // Another LoopCraft that holds on to the list is not waited for, and leaves no backup that
        // the list does not name.
        let held = std::fs::File::options().write(true).open(folder.join(TURN)).unwrap();
        held.lock().unwrap();
        let refused = make_backup(path, None, |part| std::fs::write(part, "refused"));
        assert!(refused.is_err_and(|e| e.contains("another LoopCraft")) && mine().is_empty());
        // Someone's file, saved over the backup meanwhile, stays.
        std::thread::scope(|scope| {
            scope.spawn(|| {
                let ours = |name: &str| name.starts_with("shared-test ") && name.ends_with(PROJECT_EXTENSION);
                let found = || std::fs::read_dir(&folder).unwrap().flatten().find(|e| ours(&e.file_name().to_string_lossy()));
                let start = std::time::Instant::now();
                while start.elapsed().as_secs() < 5 {
                    if let Some(backup) = found() {
                        std::fs::write(backup.path(), "someone's own").unwrap();
                        break;
                    }
                }
            });
            assert!(make_backup(path, None, |part| std::fs::write(part, "refused")).is_err());
        });
        let theirs = mine();
        assert_eq!(theirs.len(), 1);
        assert_eq!(std::fs::read_to_string(folder.join(&theirs[0])).unwrap(), "someone's own");
        std::fs::remove_file(folder.join(&theirs[0])).unwrap();
        drop(held);

        // A save whose end the list could not be told of is over all the same: the next one drops
        // its backup.
        for failed in [false, true] {
            let untold = save();
            let held = std::fs::File::options().write(true).open(folder.join(TURN)).unwrap();
            held.lock().unwrap();
            assert!(if failed { take_back(&untold).is_err() } else { drop_old_backups(&untold).is_err() });
            drop(held);
            let next = save();
            assert_eq!(drop_old_backups(&next), Ok(true));
            assert_eq!(mine(), std::slice::from_ref(&next.name), "failed {failed}");
            assert!(over().is_empty());
            std::fs::remove_file(folder.join(&next.name)).unwrap();
        }
        // And one that failed is taken back then, not kept in another version's place.
        run(s, "options.set", json!({"backups_keep": 2}));
        let texts = || {
            let mut texts: Vec<String> = mine().iter().map(|name| std::fs::read_to_string(folder.join(name)).unwrap()).collect();
            texts.sort();
            texts
        };
        for text in ["one", "two"] {
            std::fs::write(&file, text).unwrap();
            assert_eq!(drop_old_backups(&save()), Ok(true));
        }
        std::fs::write(&file, "three").unwrap();
        let untold = save();
        let held = std::fs::File::options().write(true).open(folder.join(TURN)).unwrap();
        held.lock().unwrap();
        assert!(take_back(&untold).is_err());
        drop(held);
        assert_eq!(drop_old_backups(&save()), Ok(true));
        assert_eq!(texts(), ["three", "two"], "the failed save's copy took the place of an older version");
        for name in mine() {
            std::fs::remove_file(folder.join(name)).unwrap();
        }
        // A failed save's copy that will not go yet stays out of the rotation until it does, whether
        // the take-back or its retry is refused.
        for retried in [false, true] {
            for text in ["one", "two"] {
                std::fs::write(&file, text).unwrap();
                assert_eq!(drop_old_backups(&save()), Ok(true));
            }
            std::fs::write(&file, "three").unwrap();
            let failed = save();
            unremovable().push(folder.join(&failed.name));
            if retried {
                let held = std::fs::File::options().write(true).open(folder.join(TURN)).unwrap();
                held.lock().unwrap();
                assert!(take_back(&failed).is_err());
                drop(held);
            } else {
                take_back(&failed).unwrap();
            }
            assert_eq!(drop_old_backups(&save()), Ok(true));
            unremovable().clear();
            change_made(&folder, false, |_| Ok(())).unwrap();
            assert_eq!(texts(), ["three", "two"], "retried {retried}: the failed save's copy took the place of an older version");
            assert!(over().is_empty());
            for name in mine() {
                std::fs::remove_file(folder.join(name)).unwrap();
            }
        }
        run(s, "options.set", json!({"backups_keep": 1}));

        // A write that fails before it replaces the project takes back its own backup only, though
        // another LoopCraft saved the project and kept a version meanwhile.
        let texts = || mine().iter().map(|name| std::fs::read_to_string(folder.join(name)).unwrap()).collect::<Vec<_>>();
        let refuse = |_: &Path, _: &Path| {
            std::fs::write(&file, "theirs").unwrap();
            keep_backup(path, |part| std::fs::write(part, "their autosave")).unwrap();
            Err(std::io::Error::other("refused"))
        };
        let fs = Replacing { replaced: Cell::new(false), rename: &refuse, sync_dir: &|dir| RealFs.sync_dir(dir), written: &|| {} };
        assert!(write_project_with(&fs, path, b"mine", Ok(())).is_err());
        assert_eq!((std::fs::read_to_string(&file).unwrap().as_str(), texts()), ("theirs", vec!["their autosave".to_string()]));
        // One that fails after that leaves the version it replaced in its backup.
        let fail = |_: &Path| Err(std::io::Error::other("not flushed"));
        let fs = Replacing { replaced: Cell::new(false), rename: &|from, to| RealFs.rename(from, to), sync_dir: &fail, written: &|| {} };
        let failed = write_project_with(&fs, path, b"mine!!", Ok(()));
        if cfg!(unix) {
            assert!(failed.is_err());
        }
        assert_eq!((std::fs::read_to_string(&file).unwrap().as_str(), texts()), ("mine!!", vec!["theirs".to_string()]));
        std::fs::remove_file(folder.join(&mine()[0])).unwrap();

        // Two saves at once each keep the version they replace, also a first save's: the second
        // waits for the first to write its own and settle its backups before it looks for the file.
        // Paused in the rename, or after the write with one backup kept: then the first save's
        // rotation would drop the backup the second has just reported.
        for (keep, start, at_rename) in [(3, Some("zero"), true), (3, None, true), (1, Some("zero"), false)] {
            run(s, "options.set", json!({"backups_keep": keep}));
            match start {
                Some(text) => std::fs::write(&file, text).unwrap(),
                None => drop(std::fs::remove_file(&file)),
            }
            let (pausing, paused) = std::sync::mpsc::channel();
            let state = crate::scope::current();
            let second = std::thread::scope(|scope| {
                scope.spawn(move || {
                    crate::scope::share(state);
                    let pause = || {
                        let _ = pausing.send(());
                        std::thread::sleep(std::time::Duration::from_millis(300));
                    };
                    let slow = |from: &Path, to: &Path| {
                        if at_rename {
                            pause();
                        }
                        RealFs.rename(from, to)
                    };
                    let late = || {
                        if !at_rename {
                            pause();
                        }
                    };
                    let fs = Replacing { replaced: Cell::new(false), rename: &slow, sync_dir: &|dir| RealFs.sync_dir(dir), written: &late };
                    write_project_with(&fs, path, b"first", Ok(())).unwrap();
                });
                paused.recv().unwrap();
                write_project(path, b"second", Ok(())).unwrap()
            });
            let case = format!("keeping {keep}, from {start:?}, paused at the rename {at_rename}");
            assert_eq!(std::fs::read_to_string(&file).unwrap(), "second", "{case}");
            let reported = second["backup"].as_str().unwrap_or_default().to_string();
            assert!(mine().contains(&reported), "{case}: the second save's backup {reported:?} is gone; left {:?}", mine());
            assert_eq!(std::fs::read_to_string(folder.join(&reported)).unwrap(), "first", "{case}");
            let mut left = texts();
            left.sort();
            let mut versions: Vec<String> = start.into_iter().chain(["first"]).map(String::from).collect();
            versions.sort();
            assert_eq!(left, if keep == 1 { vec!["first".to_string()] } else { versions }, "{case}");
            for name in mine() {
                std::fs::remove_file(folder.join(name)).unwrap();
            }
        }
        run(s, "options.set", json!({"backups_keep": 1}));

        // While another LoopCraft saves this project, whatever its backup or data folder and whether it
        // keeps backups or not, a save waits for it, and is refused rather than write in between.
        // The save locks of a test are in its own folder, never with those of the user's LoopCrafts.
        let saving = saving_folder().unwrap();
        assert!(saving.starts_with(crate::scope::folder().unwrap()), "{}", saving.display());
        let lock = saving.join(saving_lock(&file));
        let held = std::fs::File::options().create(true).truncate(false).write(true).open(&lock).unwrap();
        held.lock().unwrap();
        let (ours, elsewhere) = (data_folder().unwrap(), data_folder().unwrap().join("other-data"));
        for (keep, backups, data) in [(1, "", &ours), (1, elsewhere.to_str().unwrap(), &ours), (0, "", &ours), (1, "", &elsewhere)] {
            let case = format!("keeping {keep}, backups in {backups:?}, data in {}", data.display());
            run(s, "options.set", json!({"backups_keep": keep, "backup_folder": backups}));
            crate::autosave::set_data_dir(data.clone());
            let refused = write_project(path, b"refused", Ok(()));
            crate::autosave::set_data_dir(ours.clone());
            assert!(refused.is_err_and(|e| e.kind() == std::io::ErrorKind::TimedOut), "{case}");
            assert_eq!((std::fs::read_to_string(&file).unwrap().as_str(), mine().len(), elsewhere.exists()), ("second", 0, false), "{case}");
        }
        run(s, "options.set", json!({"backups_keep": 1, "backup_folder": ""}));
        drop(held);
        // So is one that cannot take the lock for another reason, the save lock or that of the list
        // of the folder it saves into: the project and its backups stay as they were.
        keep_backup(path, |part| std::fs::write(part, "kept")).unwrap();
        let kept = mine();
        let listed = data_folder().unwrap().join("listed");
        std::fs::create_dir_all(listed.join(TURN)).unwrap();
        std::fs::write(listed.join(MADE), "[]").unwrap();
        let in_listed = listed.join("listed-test.loopproj");
        std::fs::write(&in_listed, "before").unwrap();
        let _ = std::fs::remove_file(&lock);
        std::fs::create_dir_all(&lock).unwrap();
        for (at, was) in [(&file, "second"), (&in_listed, "before")] {
            assert!(write_project(at.to_str().unwrap(), b"refused", Ok(())).is_err(), "{}", at.display());
            assert_eq!(std::fs::read_to_string(at).unwrap(), was);
            assert_eq!(mine(), kept);
            assert!(!backups().iter().any(|b| b.project == "listed-test"));
        }
        std::fs::remove_dir(&lock).unwrap();
        std::fs::remove_dir_all(&listed).unwrap();
        // A lock that is no file is refused, not waited for: a FIFO's opening waits for a reader.
        #[cfg(unix)]
        {
            let fifo = |at: &Path| {
                let _ = std::fs::remove_file(at);
                assert!(std::process::Command::new("mkfifo").arg(at).status().unwrap().success());
            };
            fifo(&lock);
            assert!(write_project(path, b"refused", Ok(())).is_err());
            assert_eq!((std::fs::read_to_string(&file).unwrap().as_str(), mine()), ("second", kept.clone()));
            std::fs::remove_file(&lock).unwrap();
            fifo(&folder.join(TURN));
            assert!(keep_backup(path, |part| std::fs::write(part, "refused")).is_err());
            assert_eq!(mine(), kept);
            std::fs::remove_file(folder.join(TURN)).unwrap();
            // Nor is a lock a dangling link: what it names, maybe outside the folder, is not made.
            let outside = data_folder().unwrap().join("outside.lock");
            for (lock, saving) in [(lock.clone(), true), (folder.join(TURN), false)] {
                std::os::unix::fs::symlink(&outside, &lock).unwrap();
                let refused =
                    if saving { write_project(path, b"refused", Ok(())).is_err() } else { keep_backup(path, |part| std::fs::write(part, "refused")).is_err() };
                assert!(refused, "{}", lock.display());
                assert_eq!((std::fs::read_to_string(&file).unwrap().as_str(), mine(), outside.exists()), ("second", kept.clone(), false));
                std::fs::remove_file(&lock).unwrap();
            }
            // The save locks are in a folder of the user's own, made so again when others may use it.
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&saving, std::fs::Permissions::from_mode(0o777)).unwrap();
            write_project(path, b"second", Ok(())).unwrap();
            assert_eq!(std::fs::metadata(&saving).unwrap().permissions().mode() & 0o777, 0o700);
        }
        for name in mine() {
            std::fs::remove_file(folder.join(name)).unwrap();
        }

        // A backup the list names stays, though its folder could not be flushed after the list was,
        // and the save says why.
        std::fs::write(&file, "before").unwrap();
        unflushed().push((folder.clone(), false));
        let saved = s.execute("file.save", &json!({"path": path})).unwrap();
        let name = saved["backup"].as_str().unwrap_or_default().to_string();
        assert!(saved["warning"].as_str().is_some_and(|w| w.contains("not flushed")), "{saved}");
        assert_eq!(std::fs::read_to_string(folder.join(&name)).unwrap(), "before");
        assert!(made_in(&folder).unwrap().iter().any(|m| m.name == name));
        // So does one when the list cannot be read back to tell.
        unflushed().push((folder.clone(), true));
        let (unread, warning) = make_backup(path, None, |part| std::fs::write(part, "unread")).unwrap().unwrap();
        assert!(warning.is_some());
        assert_eq!(std::fs::read_to_string(folder.join(&unread.name)).unwrap(), "unread");
        std::fs::remove_file(folder.join(MADE)).unwrap();
        for name in mine() {
            std::fs::remove_file(folder.join(name)).unwrap();
        }
        assert!(over().is_empty());

        // A project saved over a backup while a rotation that drops it is under way stays, also when
        // saved through a link from another folder: the save takes the lock of the file it names.
        let link = data_folder().unwrap().join("over-link.loopproj");
        for linked in [false, true] {
            if linked && !cfg!(unix) {
                continue;
            }
            keep_backup(path, |part| std::fs::write(part, "old")).unwrap();
            let over_it = folder.join(&mine()[0]);
            #[cfg(unix)]
            if linked {
                std::os::unix::fs::symlink(&over_it, &link).unwrap();
            }
            let to = if linked { link.clone() } else { over_it.clone() };
            let (told, rotating) = std::sync::mpsc::channel();
            *ROTATING.lock().unwrap() = Some((folder.clone(), told));
            let state = crate::scope::current();
            std::thread::scope(|scope| {
                scope.spawn(move || {
                    crate::scope::share(state);
                    keep_backup(path, |part| std::fs::write(part, "new")).unwrap();
                });
                rotating.recv().unwrap();
                std::fs::remove_file(&over_it).unwrap();
                // The rotation has the list for most of the time a save waits for it, and for longer on a
                // slow disk: the save is then refused, and tried again.
                while let Err(e) = write_project(to.to_str().unwrap(), b"saved over", Ok(())) {
                    assert_eq!(e.kind(), std::io::ErrorKind::TimedOut, "{e}");
                }
            });
            assert_eq!(std::fs::read_to_string(&over_it).unwrap(), "saved over", "linked {linked}");
            if linked {
                // A first save through a link takes the same turn as one to the file it names.
                std::fs::remove_file(&over_it).unwrap();
                assert_eq!(saving_lock(&link), saving_lock(&over_it));
                std::fs::remove_file(&link).unwrap();
            }
            for name in mine() {
                std::fs::remove_file(folder.join(name)).unwrap();
            }
        }

        let since = save();

        // A list that cannot be read is left as it is, and nothing is dropped by it.
        let list = folder.join(MADE);
        let listed = std::fs::read(&list).unwrap();
        std::fs::write(&list, "{ damaged").unwrap();
        assert!(drop_old_backups(&since).is_err() && take_back(&since).is_err());
        assert_eq!((std::fs::read(&list).unwrap(), mine().len()), (b"{ damaged".to_vec(), 1));
        std::fs::write(&list, &listed).unwrap();

        // The list is no place for a project.
        assert!(matches!(s.execute("file.save", &json!({"path": list.to_str().unwrap()})), Err(Error::Io(_))));
        assert_eq!(std::fs::read(&list).unwrap(), listed);
        // Nor through a link to it, and nor is the file next to it.
        for next in [folder.join(TURN), lock.clone()] {
            assert!(matches!(s.execute("file.save", &json!({"path": next.to_str().unwrap()})), Err(Error::Io(_))), "{}", next.display());
        }
        // Nor in a backup folder not made yet (the save would make it), nor in one another LoopCraft
        // keeps its backups in.
        let unmade = data_folder().unwrap().join("unmade-backups");
        run(s, "options.set", json!({"backup_folder": unmade.to_str().unwrap()}));
        let locked = saving_lock(&file);
        for dir in [&unmade, &folder] {
            for name in [MADE, TURN, &locked] {
                let refused = s.execute("file.save", &json!({"path": dir.join(name).to_str().unwrap()}));
                assert!(refused.is_err_and(|e| e.to_string().contains("list of backups")) && !unmade.exists(), "{}", dir.join(name).display());
            }
        }
        assert_eq!(std::fs::read(&list).unwrap(), listed);
        run(s, "options.set", json!({"backup_folder": ""}));
        #[cfg(unix)]
        {
            let link = data_folder().unwrap().join("shared-link.loopproj");
            std::os::unix::fs::symlink(&list, &link).unwrap();
            assert!(matches!(s.execute("file.save", &json!({"path": link.to_str().unwrap()})), Err(Error::Io(_))));
            assert_eq!(std::fs::read(&list).unwrap(), listed);
            std::fs::remove_file(link).unwrap();
        }
        take_back(&since).unwrap();
        assert!(mine().is_empty());
        // Nor while there is no list yet, however the path is spelled.
        std::fs::remove_file(&list).unwrap();
        std::fs::create_dir_all(folder.join("sub")).unwrap();
        for spelled in [list.clone(), folder.join("sub").join("..").join(MADE)] {
            assert!(matches!(s.execute("file.save", &json!({"path": spelled.to_str().unwrap()})), Err(Error::Io(_))), "{}", spelled.display());
            assert!(!list.exists());
        }
        // Nor through a link to where it will be, directly or by way of another link.
        #[cfg(unix)]
        {
            let (link, chained) = (data_folder().unwrap().join("dangling-link.loopproj"), data_folder().unwrap().join("chained-link.loopproj"));
            std::os::unix::fs::symlink(&list, &link).unwrap();
            std::os::unix::fs::symlink("dangling-link.loopproj", &chained).unwrap();
            for via in [&link, &chained] {
                assert!(matches!(s.execute("file.save", &json!({"path": via.to_str().unwrap()})), Err(Error::Io(_))), "{}", via.display());
                assert!(!list.exists());
            }
            std::fs::remove_file(link).unwrap();
            std::fs::remove_file(chained).unwrap();
        }
        std::fs::remove_dir(folder.join("sub")).unwrap();
        std::fs::remove_file(&file).unwrap();
    }

    /// Run from the one test of the preferences (`prefs`): they are process-global state, and
    /// everything here reads or changes them.
    pub(crate) fn preferences(s: &mut Session) {
        s.execute("options.reset", &json!({})).unwrap();
        windows();
        plugins(s);
        background(s);
        groups();
        backed_up(s);
        save_keeps_the_version_it_replaces(s);
        #[cfg(unix)]
        failed_save_leaves_the_backups(s);
        two_sessions_share_the_backups(s);
    }
}
