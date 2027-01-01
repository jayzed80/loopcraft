//! The folders the user's own templates, presets, scripts and backups are kept in. What one
//! holds is listed only through [`UserFolder`], which asks for the grants of whoever wants to know.

use std::path::{Path, PathBuf};

use craft_mcp::roots::{Access, Roots};

use crate::Result;

/// The name (without it) of `file`, one with `extension`.
pub(crate) fn name_of(file: &Path, extension: &str) -> Option<String> {
    file.extension().filter(|ext| *ext == extension)?;
    Some(file.file_stem()?.to_str()?.to_string())
}

/// The folders looked into, for tests.
#[cfg(test)]
pub(crate) static LOOKED_INTO: crate::scope::Scoped<Vec<PathBuf>> = crate::scope::Scoped::new();

/// A folder of the user's that may be read.
pub(crate) struct UserFolder<'a> {
    path: PathBuf,
    grants: Option<&'a Roots>,
}

impl<'a> UserFolder<'a> {
    /// The folder at `path`, or an error where the `grants` keep from it.
    pub(crate) fn open(path: PathBuf, grants: Option<&'a Roots>) -> Result<Self> {
        crate::granted(grants, &path, Access::Read)?;
        Ok(UserFolder { path, grants })
    }

    pub(crate) fn path(&self) -> &Path {
        &self.path
    }

    /// Every entry, whether [`Self::lets`] its file be read or not: its name is taken all the same.
    /// A folder that is not there yet holds none.
    pub(crate) fn entries(&self) -> std::io::Result<impl Iterator<Item = std::io::Result<PathBuf>> + use<>> {
        #[cfg(test)]
        LOOKED_INTO.with(|folders| folders.push(self.path.clone()));
        let entries = match std::fs::read_dir(&self.path) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
            entries => Some(entries?),
        };
        Ok(entries.into_iter().flatten().map(|entry| entry.map(|entry| entry.path())))
    }

    /// The names (without it) of the files with `extension`, by name, or why they cannot be listed.
    pub(crate) fn names(&self, extension: &str) -> std::io::Result<Vec<String>> {
        let mut names = Vec::new();
        for entry in self.entries()? {
            names.extend(name_of(&entry?, extension));
        }
        names.sort_by_key(|name| name.to_lowercase());
        Ok(names)
    }

    /// The file `name` with `extension` is saved as.
    pub(crate) fn file(&self, name: &str, extension: &str) -> PathBuf {
        self.path.join(format!("{name}.{extension}"))
    }

    /// Whether the grants let `file`, in this folder, be read: a link can lead out of it.
    pub(crate) fn lets(&self, file: &Path) -> bool {
        crate::granted(self.grants, file, Access::Read).is_ok()
    }
}
