//! Where a file may be written that was asked for by its path or name: a [`Destination`] is made
//! only where whoever asks may write. What is made under a new name in a folder (a take, a render)
//! has the folder checked instead ([`check`]).

use std::path::{Path, PathBuf};

use craft_mcp::roots::{Access, Roots};

use crate::{Error, Result, autosave, jobs};

/// An error where nothing may be written to `path`: the `grants` keep from it (asked first: nothing
/// is looked up there, which can be another computer's), or it is kept for a recovery copy.
pub(crate) fn check(path: &Path, grants: Option<&Roots>) -> Result<()> {
    crate::granted(grants, path, Access::Write)?;
    if autosave::is_recovery_file(path) {
        let path = path.display();
        return Err(Error::BadParam(format!("{path} is kept for a recovery copy, which goes once its work is recovered or discarded: choose another name")));
    }
    Ok(())
}

/// A file that may be written.
#[derive(Clone, Debug)]
pub struct Destination(PathBuf);

impl Destination {
    /// The file at `path`, or an error where it may not be written ([`check`]). Over a folder it
    /// cannot be, but its temporary file is made beside that folder: with a write root, outside of it.
    pub fn new(path: impl Into<PathBuf>, grants: Option<&Roots>) -> Result<Self> {
        let path = path.into();
        check(&path, grants)?;
        if grants.is_some() && path.is_dir() {
            return Err(Error::BadParam(format!("{} is a folder: name a file in it", path.display())));
        }
        Ok(Destination(path))
    }

    pub fn path(&self) -> &Path {
        &self.0
    }

    /// Writes the file, through a link. Atomic: a failure never truncates what was there.
    pub fn write(&self, bytes: &[u8]) -> Result<()> {
        craft_atomic::atomic_write(&self.0, bytes).map_err(|e| self.failed(e))
    }

    /// [`Self::write`], but a link is replaced.
    pub(crate) fn replace(&self, bytes: &[u8]) -> Result<()> {
        jobs::replace_name(&self.0, bytes).map_err(|e| self.failed(e))
    }

    /// Writes the file where there is none.
    pub(crate) fn write_new(&self, bytes: &[u8]) -> std::io::Result<()> {
        craft_atomic::write_new(&self.0, bytes)
    }

    /// Makes the folder the file is in.
    pub(crate) fn make_folder(&self) -> Result<()> {
        self.0.parent().map_or(Ok(()), std::fs::create_dir_all).map_err(|e| self.failed(e))
    }

    /// `e`, which kept the file from being written, with its path.
    pub(crate) fn failed(&self, e: std::io::Error) -> Error {
        Error::Io(format!("{}: {e}", self.0.display()))
    }
}
