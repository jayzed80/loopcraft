//! Unpacking a package's samples into a folder of their own.
//!
//! The folder is new (`<stem>_unpacked`, or `_2`, `_3`… when that name is taken), so an open
//! overwrites no file and follows no link that was already there. On Unix every folder and file is
//! made relative to the open folder above it. Elsewhere the folders this open made are held open
//! without delete sharing (Windows) until it is done, so they cannot be moved or replaced meanwhile.
//! Nothing is ever removed: when an open fails, what it unpacked stays in its folder.

use std::collections::HashMap;
use std::io;
use std::path::{Path, PathBuf};

/// How many names a sample, or the folder, may try before the open gives up.
const TRIES: u32 = 1000;

/// How many folders below its own one open may make. Each is held open until the open is done, so
/// this bounds the files it keeps open, well within the 256 a process may open by default on macOS;
/// a package LoopCraft exports has one (`samples`).
const MAX_FOLDERS: usize = 64;

/// The error for one folder more than [`MAX_FOLDERS`] below the open's own.
fn too_many() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, format!("the package's samples are in more than {MAX_FOLDERS} folders"))
}

/// The longest name of one file or folder most file systems take, in bytes (255 UTF-16 units on
/// NTFS, 255 bytes on ext4, APFS and UFS).
const NAME_MAX: usize = 255;

/// The longest path the system opens, in bytes with the closing NUL: a sample written past it could
/// not be loaded again. Windows paths have no such limit for the standard library.
#[cfg(unix)]
const PATH_MAX: usize =
    if cfg!(any(target_os = "macos", target_os = "ios", target_os = "freebsd", target_os = "dragonfly", target_os = "openbsd", target_os = "netbsd")) {
        1024
    } else {
        4096
    };

/// `name` cut to [`NAME_MAX`] bytes from the end of its stem, keeping a short extension.
fn fit(name: String) -> String {
    if name.len() <= NAME_MAX {
        return name;
    }
    let (stem, extension) = match name.rsplit_once('.') {
        Some((stem, extension)) if !stem.is_empty() && extension.len() <= 16 => (stem, format!(".{extension}")),
        _ => (name.as_str(), String::new()),
    };
    let mut end = NAME_MAX - extension.len();
    while !stem.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}{extension}", &stem[..end])
}

/// The samples one open has unpacked so far.
pub(crate) struct Unpack {
    folder: PathBuf,
    /// Every name used so far, lowercased, and whether it is a folder: two names that differ only
    /// by case are one file on Windows and macOS.
    used: HashMap<String, bool>,
    made: imp::Made,
}

impl Unpack {
    /// Makes a new folder beside `package` for its samples.
    pub(crate) fn new(package: &Path, stem: &str) -> io::Result<Self> {
        let beside = package.parent().filter(|parent| !parent.as_os_str().is_empty()).unwrap_or(Path::new("."));
        let names = (1..=TRIES).map(|n| {
            let suffix = if n == 1 { "_unpacked".to_string() } else { format!("_unpacked_{n}") };
            // The suffix stays whole, so each try is a name of its own.
            let mut end = stem.len().min(NAME_MAX - suffix.len());
            while !stem.is_char_boundary(end) {
                end -= 1;
            }
            format!("{}{suffix}", &stem[..end])
        });
        let (made, name) = imp::Made::folder(beside, names)?
            .ok_or_else(|| io::Error::new(io::ErrorKind::AlreadyExists, format!("{stem}_unpacked to {stem}_unpacked_{TRIES} all exist")))?;
        Ok(Unpack { folder: package.with_file_name(name), used: HashMap::new(), made })
    }

    pub(crate) fn folder(&self) -> &Path {
        &self.folder
    }

    /// Writes `data` as `name`, a relative path with `/` between its parts. When that name, or one
    /// that differs from it only by case, is taken, the first part after the top one gets a number
    /// in front (`samples/2_Kick.wav`), as the exporter numbers names. Returns the path written.
    pub(crate) fn write(&mut self, name: &str, data: &[u8]) -> io::Result<PathBuf> {
        let (top, rest) = name.split_once('/').unwrap_or(("", name));
        for n in 1..=TRIES {
            let candidate = match n {
                1 => name.to_string(),
                // The numbered part keeps within the name limit too.
                _ => {
                    let (first, below) = rest.split_once('/').map_or((rest, None), |(first, below)| (first, Some(below)));
                    let numbered = fit(format!("{n}_{first}"));
                    let numbered = below.map_or(numbered.clone(), |below| format!("{numbered}/{below}"));
                    if top.is_empty() { numbered } else { format!("{top}/{numbered}") }
                }
            };
            if !self.free(&candidate) {
                continue;
            }
            #[cfg(unix)]
            if self.folder.join(&candidate).as_os_str().len() >= PATH_MAX {
                return Err(io::Error::new(io::ErrorKind::InvalidInput, format!("the path would be longer than the {PATH_MAX} bytes the system opens")));
            }
            let parts: Vec<&str> = candidate.split('/').collect();
            // Which of the folders on the way this open made, by any case: only those may be gone into.
            let key = candidate.to_lowercase();
            let ours: Vec<bool> = key.match_indices('/').map(|(at, _)| self.used.get(&key[..at]) == Some(&true)).collect();
            match self.made.file(&parts, &ours, data) {
                // Taken on disk though not by this open's names: a file system that also folds
                // names this does not (Unicode normalisation on macOS), or a folder on the way that
                // this open did not make.
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {
                    self.used.insert(candidate.to_lowercase(), false);
                }
                Err(e) => return Err(e),
                Ok(written) => {
                    let key = candidate.to_lowercase();
                    let mut at = 0;
                    while let Some(slash) = key[at..].find('/') {
                        at += slash;
                        self.used.insert(key[..at].to_string(), true);
                        at += 1;
                    }
                    self.used.insert(key, false);
                    return Ok(self.folder.join(written));
                }
            }
        }
        Err(io::Error::new(io::ErrorKind::AlreadyExists, format!("{name} and {TRIES} numbered names for it are all taken")))
    }

    /// Whether `candidate` names no file this open wrote, and goes through no file it wrote, by any case.
    fn free(&self, candidate: &str) -> bool {
        let key = candidate.to_lowercase();
        let folders_free = key.match_indices('/').all(|(at, _)| self.used.get(&key[..at]).is_none_or(|folder| *folder));
        folders_free && !self.used.contains_key(&key)
    }

    /// Checks that every path [`write`](Self::write) gave back still names the file it wrote: on
    /// Unix the files are written through the folders held open, so one moved meanwhile leaves a
    /// path that names nothing, or something else.
    pub(crate) fn check(&self) -> io::Result<()> {
        self.made.check(&self.folder)
    }
}

#[cfg(unix)]
mod imp {
    use std::io::{self, Write};
    use std::os::fd::OwnedFd;
    use std::path::{Path, PathBuf};

    use rustix::fs::{AtFlags, Mode, OFlags, Stat, fstat, lstat, mkdirat, open, openat, statat};

    use super::{MAX_FOLDERS, too_many};

    const FOLDER: OFlags = OFlags::RDONLY.union(OFlags::DIRECTORY).union(OFlags::NOFOLLOW).union(OFlags::CLOEXEC);

    fn same(a: &Stat, b: &Stat) -> bool {
        a.st_dev == b.st_dev && a.st_ino == b.st_ino
    }

    /// A file this open wrote, by its path below the new folder.
    struct Entry {
        stat: Stat,
        shown: PathBuf,
    }

    pub(super) struct Made {
        /// The new folder first, then every folder below it this open has gone into, by path.
        folders: Vec<OwnedFd>,
        paths: Vec<PathBuf>,
        entries: Vec<Entry>,
    }

    /// Opens the folder `name` in `dir`, if it is one and not a link, and checks it is `stat`.
    fn enter(dir: &OwnedFd, name: &str, stat: &Stat) -> io::Result<OwnedFd> {
        let folder = openat(dir, name, FOLDER, Mode::empty())?;
        if !same(&fstat(&folder)?, stat) {
            return Err(io::Error::other(format!("{name} changed while it was being opened")));
        }
        Ok(folder)
    }

    /// The error for a folder this open made but could not open, which it leaves where it is.
    fn left_there(folder: &Path, e: io::Error) -> io::Error {
        io::Error::new(e.kind(), format!("made {} but cannot open it, so it is left there: {e}", folder.display()))
    }

    impl Made {
        /// Makes the first of `names` that is free in `beside`, and opens it.
        pub(super) fn folder(beside: &Path, names: impl Iterator<Item = String>) -> io::Result<Option<(Made, String)>> {
            let dir = open(beside, OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC, Mode::empty())?;
            for name in names {
                match mkdirat(&dir, name.as_str(), Mode::from_raw_mode(0o777)) {
                    Err(e) if e == rustix::io::Errno::EXIST => continue,
                    made => made?,
                }
                let opened =
                    statat(&dir, name.as_str(), AtFlags::SYMLINK_NOFOLLOW).map_err(io::Error::from).and_then(|stat| Ok((enter(&dir, &name, &stat)?, stat)));
                let (folder, _) = opened.map_err(|e| left_there(&beside.join(&name), e))?;
                let made = Made { folders: vec![folder], paths: vec![PathBuf::new()], entries: Vec::new() };
                return Ok(Some((made, name)));
            }
            Ok(None)
        }

        /// Writes `data` as the file `parts` below the new folder, making the folders between. A
        /// folder this open made under another case of the name, which `ours` says, is gone into by
        /// the name it was made with; any other folder already there is not this open's, and is
        /// refused as taken. Returns the path written, below the new folder.
        pub(super) fn file(&mut self, parts: &[&str], ours: &[bool], data: &[u8]) -> io::Result<PathBuf> {
            let Some((file, folders)) = parts.split_last() else { return Err(io::Error::other("an empty name")) };
            let mut at = 0;
            let mut path = PathBuf::new();
            for (part, ours) in folders.iter().zip(ours.iter().chain(std::iter::repeat(&false))) {
                path.push(part);
                let key = path.to_string_lossy().to_lowercase();
                if let Some(known) = self.paths.iter().position(|known| *ours && known.to_string_lossy().to_lowercase() == key) {
                    at = known;
                    path.clone_from(&self.paths[known]);
                    continue;
                }
                if self.folders.len() > MAX_FOLDERS {
                    return Err(too_many());
                }
                mkdirat(&self.folders[at], *part, Mode::from_raw_mode(0o777))?;
                let stat = statat(&self.folders[at], *part, AtFlags::SYMLINK_NOFOLLOW)?;
                let folder = enter(&self.folders[at], part, &stat)?;
                self.folders.push(folder);
                self.paths.push(path.clone());
                at = self.folders.len() - 1;
            }
            path.push(file);
            let flags = OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW | OFlags::CLOEXEC;
            let fd = openat(&self.folders[at], *file, flags, Mode::from_raw_mode(0o666))?;
            self.entries.push(Entry { stat: fstat(&fd)?, shown: path.clone() });
            std::fs::File::from(fd).write_all(data)?;
            Ok(path)
        }

        pub(super) fn check(&self, folder: &Path) -> io::Result<()> {
            for entry in &self.entries {
                let path = folder.join(&entry.shown);
                if !lstat(&path).is_ok_and(|now| same(&now, &entry.stat)) {
                    return Err(io::Error::other(format!("{} was moved while it was being unpacked", path.display())));
                }
            }
            Ok(())
        }
    }
}

#[cfg(not(unix))]
mod imp {
    use std::fs::File;
    use std::io::{self, Write};
    use std::path::{Path, PathBuf};

    use super::{MAX_FOLDERS, too_many};

    pub(super) struct Made {
        top: PathBuf,
        /// The folders this open made below its own, by path.
        made: Vec<PathBuf>,
        /// The folders this open made, held open so they cannot be moved or replaced meanwhile.
        held: Vec<File>,
    }

    /// Holds `folder` open, refusing a link or anything but a folder.
    #[cfg(windows)]
    fn hold(folder: &Path) -> io::Result<File> {
        use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
        // Read and write sharing, not delete: no one can move, rename or remove it while it is held.
        const SHARE: u32 = 0x1 | 0x2;
        // FILE_FLAG_BACKUP_SEMANTICS opens a folder; FILE_FLAG_OPEN_REPARSE_POINT opens a link itself.
        const FLAGS: u32 = 0x0200_0000 | 0x0020_0000;
        const REPARSE_POINT: u32 = 0x400;
        let held = std::fs::OpenOptions::new().read(true).share_mode(SHARE).custom_flags(FLAGS).open(folder)?;
        let meta = held.metadata()?;
        if !meta.is_dir() || meta.file_attributes() & REPARSE_POINT != 0 {
            return Err(io::Error::other(format!("{} is not a folder", folder.display())));
        }
        Ok(held)
    }

    #[cfg(not(windows))]
    fn hold(folder: &Path) -> io::Result<File> {
        File::open(folder)
    }

    impl Made {
        pub(super) fn folder(beside: &Path, names: impl Iterator<Item = String>) -> io::Result<Option<(Made, String)>> {
            for name in names {
                let top = beside.join(&name);
                match std::fs::create_dir(&top) {
                    Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
                    made => made?,
                }
                let held = hold(&top).map_err(|e| io::Error::new(e.kind(), format!("made {} but cannot open it, so it is left there: {e}", top.display())))?;
                return Ok(Some((Made { top, made: Vec::new(), held: vec![held] }, name)));
            }
            Ok(None)
        }

        /// As on Unix: a folder this open made under another case of the name is gone into by the
        /// name it was made with, and any other folder already there is refused as taken.
        pub(super) fn file(&mut self, parts: &[&str], ours: &[bool], data: &[u8]) -> io::Result<PathBuf> {
            let Some((file, folders)) = parts.split_last() else { return Err(io::Error::other("an empty name")) };
            let mut path = PathBuf::new();
            for (part, ours) in folders.iter().zip(ours.iter().chain(std::iter::repeat(&false))) {
                path.push(part);
                let key = path.to_string_lossy().to_lowercase();
                if let Some(made) = self.made.iter().find(|made| *ours && made.to_string_lossy().to_lowercase() == key) {
                    path.clone_from(made);
                    continue;
                }
                if self.held.len() > MAX_FOLDERS {
                    return Err(too_many());
                }
                let at = self.top.join(&path);
                std::fs::create_dir(&at)?;
                self.made.push(path.clone());
                self.held.push(hold(&at)?);
            }
            path.push(file);
            let mut out = std::fs::OpenOptions::new().write(true).create_new(true).open(self.top.join(&path))?;
            out.write_all(data)?;
            Ok(path)
        }

        /// The folders this open made are held, so none on the way to a sample can have moved.
        pub(super) fn check(&self, _folder: &Path) -> io::Result<()> {
            Ok(())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("loopcraft-unpack-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn names(dir: &Path) -> Vec<String> {
        let mut names: Vec<String> = std::fs::read_dir(dir).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).collect();
        names.sort();
        names
    }

    #[test]
    fn names_that_differ_only_by_case_get_files_of_their_own() {
        let dir = temp("case");
        let mut unpack = Unpack::new(&dir.join("song.zip"), "song").unwrap();
        let written: Vec<PathBuf> = [("samples/Kick.wav", "upper"), ("samples/kick.wav", "lower"), ("samples/KICK.wav", "shout")]
            .into_iter()
            .map(|(name, data)| unpack.write(name, data.as_bytes()).unwrap())
            .collect();
        let folder = dir.join("song_unpacked/samples");
        assert_eq!(written, [folder.join("Kick.wav"), folder.join("2_kick.wav"), folder.join("3_KICK.wav")]);
        // Each name is its own file on any file system, with its own bytes.
        let lower: Vec<String> = written.iter().map(|path| path.to_string_lossy().to_lowercase()).collect();
        assert!(lower[0] != lower[1] && lower[1] != lower[2] && lower[0] != lower[2]);
        assert_eq!(written.iter().map(|path| std::fs::read_to_string(path).unwrap()).collect::<Vec<_>>(), ["upper", "lower", "shout"]);
        // A folder whose name a file already has, by any case, is numbered too, past the numbers taken.
        assert_eq!(unpack.write("samples/KICK.wav/x.wav", b"x").unwrap(), folder.join("4_KICK.wav/x.wav"));
        // On Windows the open holds its folders until it is dropped.
        drop(unpack);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn numbered_names_keep_within_the_name_limit() {
        let dir = temp("limit");
        // Two names of the most a file system takes, which differ only by case.
        let (upper, lower) = (format!("samples/{}.wav", "K".repeat(251)), format!("samples/{}.wav", "k".repeat(251)));
        let stem = "s".repeat(250);
        let mut unpack = Unpack::new(&dir.join("song.zip"), &stem).unwrap();
        let written = [unpack.write(&upper, b"upper").unwrap(), unpack.write(&lower, b"lower").unwrap()];
        let name = |path: &Path| path.file_name().unwrap().to_string_lossy().into_owned();
        assert!(written.iter().all(|path| name(path).len() <= NAME_MAX && name(path).ends_with(".wav")), "{written:?}");
        assert!(name(&written[1]).starts_with("2_k"));
        assert_eq!(written.iter().map(|path| std::fs::read(path).unwrap()).collect::<Vec<_>>(), [b"upper".to_vec(), b"lower".to_vec()]);
        // A long stem still gives each open a folder of its own.
        let again = Unpack::new(&dir.join("song.zip"), &stem).unwrap();
        assert_ne!(again.folder(), unpack.folder());
        assert!([&unpack, &again].iter().all(|u| name(u.folder()).len() <= NAME_MAX));
        drop((unpack, again));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_folder_the_open_did_not_make_is_not_written_into() {
        let dir = temp("not-ours");
        let mut unpack = Unpack::new(&dir.join("song.zip"), "song").unwrap();
        unpack.write("samples/a.wav", b"a").unwrap();
        // Put there by something else while the open runs.
        let other = dir.join("song_unpacked/samples/drums");
        std::fs::create_dir(&other).unwrap();
        let written = unpack.write("samples/drums/kick.wav", b"kick").unwrap();
        assert_eq!(written, dir.join("song_unpacked/samples/2_drums/kick.wav"));
        assert_eq!(std::fs::read_dir(&other).unwrap().count(), 0);
        drop(unpack);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn folders_whose_names_differ_only_by_case_are_the_one_folder_the_open_made() {
        let dir = temp("folder-case");
        let mut unpack = Unpack::new(&dir.join("song.zip"), "song").unwrap();
        let written: Vec<PathBuf> =
            ["Samples/a.wav", "samples/b.wav", "SAMPLES/a.wav"].into_iter().map(|name| unpack.write(name, name.as_bytes()).unwrap()).collect();
        let folder = unpack.folder().join("Samples");
        assert_eq!(written, [folder.join("a.wav"), folder.join("b.wav"), folder.join("2_a.wav")]);
        // One folder on any file system, holding each sample with its own bytes.
        assert_eq!(names(unpack.folder()), ["Samples"]);
        assert_eq!(written.iter().map(|path| std::fs::read_to_string(path).unwrap()).collect::<Vec<_>>(), ["Samples/a.wav", "samples/b.wav", "SAMPLES/a.wav"]);
        drop(unpack);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn samples_in_more_folders_than_the_limit_are_an_error() {
        let dir = temp("folders");
        let mut unpack = Unpack::new(&dir.join("song.zip"), "song").unwrap();
        // `samples` is one of them.
        for n in 1..MAX_FOLDERS {
            unpack.write(&format!("samples/{n}/x.wav"), b"x").unwrap();
        }
        let error = unpack.write(&format!("samples/{MAX_FOLDERS}/x.wav"), b"x").unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::InvalidInput);
        assert!(!dir.join(format!("song_unpacked/samples/{MAX_FOLDERS}")).exists());
        // A folder already made still takes more samples, by any case of its name.
        unpack.write("samples/1/y.wav", b"y").unwrap();
        assert_eq!(unpack.write("SAMPLES/z.wav", b"z").unwrap(), unpack.folder().join("samples/z.wav"));
        drop(unpack);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn a_sample_whose_folder_moved_while_unpacking_fails_the_check() {
        let dir = temp("moved");
        let mut unpack = Unpack::new(&dir.join("song.zip"), "song").unwrap();
        unpack.write("samples/a/x.wav", b"a").unwrap();
        unpack.check().unwrap();
        // A folder above a sample written earlier moves while a later one is written.
        std::fs::rename(dir.join("song_unpacked/samples/a"), dir.join("song_unpacked/samples/moved")).unwrap();
        unpack.write("samples/b/y.wav", b"b").unwrap();
        let error = unpack.check().unwrap_err();
        assert!(error.to_string().contains("x.wav was moved while it was being unpacked"), "{error}");
        drop(unpack);
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// A sample whose whole path the system could not open again is not written.
    #[cfg(unix)]
    #[test]
    fn a_path_too_long_to_open_again_is_an_error_and_makes_nothing() {
        let dir = temp("long-path");
        let mut unpack = Unpack::new(&dir.join("song.zip"), "song").unwrap();
        let deep = format!("samples/{}x.wav", format!("{}/", "d".repeat(200)).repeat(PATH_MAX / 200 + 1));
        let error = unpack.write(&deep, b"x").unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::InvalidInput, "{error}");
        assert_eq!(std::fs::read_dir(unpack.folder()).unwrap().count(), 0);
        drop(unpack);
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// Between 1024 and 4096 bytes: too long on macOS and the BSDs, not on Linux.
    #[cfg(unix)]
    #[test]
    fn the_path_limit_is_the_systems_own() {
        let dir = temp("bsd-path");
        let mut unpack = Unpack::new(&dir.join("song.zip"), "song").unwrap();
        let deep = format!("samples/{}x.wav", format!("{}/", "d".repeat(200)).repeat(8));
        let fits = unpack.folder().join(&deep).as_os_str().len() < PATH_MAX;
        match unpack.write(&deep, b"x") {
            Ok(path) => {
                assert!(fits);
                assert!(std::fs::read(path).is_ok());
            }
            Err(error) => {
                assert!(!fits, "{error}");
                assert_eq!(error.kind(), io::ErrorKind::InvalidInput);
            }
        }
        drop(unpack);
        std::fs::remove_dir_all(dir).unwrap();
    }
}
