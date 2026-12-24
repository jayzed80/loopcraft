//! A minimal ZIP container, written from the PKWARE application note (APPNOTE.TXT): stored
//! entries only, no compression, no ZIP64, no encryption. The reader treats every byte as hostile:
//! offsets and sizes are checked against the file, checksums are verified, and an entry whose name
//! could leave the folder it is unpacked into (`..`, an absolute path, a drive letter, a
//! backslash) makes the whole archive an error.
//!
//! This module delegates to [`craft_zip`] (the `zip` crate wrapper in craft-libs).

use crate::Error;
pub use craft_zip::{Archive as CraftZipArchive, Compression, Writer as CraftZipWriter};

const CRC_TABLE: [u32; 256] = {
    let mut table = [0u32; 256];
    let mut i = 0;
    while i < 256 {
        let (mut c, mut bit) = (i as u32, 0);
        while bit < 8 {
            c = if c & 1 != 0 { 0xEDB8_8320 ^ (c >> 1) } else { c >> 1 };
            bit += 1;
        }
        table[i] = c;
        i += 1;
    }
    table
};

/// CRC-32 as ZIP, gzip and PNG use it (reflected polynomial 0xEDB88320).
pub fn crc32(data: &[u8]) -> u32 {
    !data.iter().fold(!0u32, |c, &byte| CRC_TABLE[usize::from(c as u8 ^ byte)] ^ (c >> 8))
}

/// Writes `(name, bytes)` entries, uncompressed. Names use `/` and are stored as UTF-8.
pub fn write(entries: &[(impl AsRef<str>, impl AsRef<[u8]>)]) -> Result<Vec<u8>, Error> {
    let mut writer = CraftZipWriter::new();
    for (name, data) in entries {
        writer.add(name.as_ref(), data.as_ref(), Compression::Stored).map_err(|e| Error::Zip(e.to_string()))?;
    }
    writer.finish().map_err(|e| Error::Zip(e.to_string()))
}

/// Whether unpacking `name` below a folder stays inside that folder on every platform.
fn is_safe(name: &str) -> bool {
    !name.contains(['\\', ':']) && !name.chars().any(char::is_control) && name.split('/').all(|part| !part.is_empty() && part != "." && part != "..")
}

/// Opens `bytes` as an archive whose entries together may expand to no more than the archive
/// itself: stored entries never take more room than the file, so anything beyond is a lie.
fn archive(bytes: &[u8]) -> Result<CraftZipArchive<'_>, Error> {
    let limits = craft_zip::Limits { max_entries: 65_535, max_total_bytes: bytes.len() as u64 };
    CraftZipArchive::open(bytes, limits).map_err(|e| Error::Zip(e.to_string()))
}

/// An opened ZIP file whose entries are read one at a time, so a caller holds no more than one
/// expanded entry besides the archive. Every name is checked when it is opened.
pub struct Reader<'a> {
    archive: CraftZipArchive<'a>,
    names: Vec<String>,
    size: u64,
}

/// Opens a ZIP file for [`Reader::read`]. Unsafe names and compressed entries anywhere in it make
/// the whole archive an error.
pub fn open(bytes: &[u8]) -> Result<Reader<'_>, Error> {
    let mut archive = archive(bytes)?;
    if archive.has_duplicate_names() {
        return Err(Error::Zip("cannot read the ZIP file: duplicate entry names".into()));
    }
    let mut names: Vec<String> = archive.names().map(|name| name.into_owned()).collect();
    if names.len() != archive.len() {
        return Err(Error::Zip("cannot read the ZIP file: invalid entry name".into()));
    }
    for name in &names {
        if !is_safe(name.strip_suffix('/').unwrap_or(name)) {
            return Err(Error::Zip(format!("cannot read the ZIP file: the entry name '{name}' is not a safe relative path")));
        }
        if archive.is_stored(name) != Some(true) {
            return Err(Error::Zip(format!("cannot read the ZIP file: the entry '{name}' is compressed")));
        }
    }
    names.retain(|name| !name.ends_with('/'));
    Ok(Reader { archive, names, size: bytes.len() as u64 })
}

/// Checks every file's checksum and combined size before a caller starts extracting files.
pub fn open_validated(bytes: &[u8]) -> Result<Reader<'_>, Error> {
    let reader = open(bytes)?;
    // A clone shares the immutable archive but counts this pass against its own budget.
    let mut check = reader.archive.clone();
    for name in reader.names() {
        check.read(name, reader.size).map_err(|e| Error::Zip(e.to_string()))?;
    }
    Ok(reader)
}

impl Reader<'_> {
    /// The names of the entries, folders left out, in archive order.
    pub fn names(&self) -> &[String] {
        &self.names
    }

    /// The bytes of the entry called `name`, or `None` when there is none. Bad checksums, and an
    /// entry or the entries read so far together growing past the archive's size, are errors.
    pub fn read(&mut self, name: &str) -> Result<Option<Vec<u8>>, Error> {
        self.archive.read(name, self.size).map_err(|e| Error::Zip(e.to_string()))
    }
}

/// Reads the entries of a ZIP file as `(name, bytes)`. Folder entries are skipped. Compressed or
/// encrypted entries, unsafe names, bad checksums and anything pointing outside the file are errors.
pub fn read(bytes: &[u8]) -> Result<Vec<(String, Vec<u8>)>, Error> {
    let mut reader = open(bytes)?;
    let names = std::mem::take(&mut reader.names);
    names.into_iter().filter_map(|name| reader.read(&name).map(|data| data.map(|data| (name, data))).transpose()).collect()
}

/// Returns the entry names in a ZIP archive. Folder entries (ending with `/`) are skipped.
pub fn entry_names(bytes: &[u8]) -> Result<Vec<String>, Error> {
    Ok(archive(bytes)?.names().filter(|name| !name.ends_with('/')).map(|name| name.into_owned()).collect())
}

/// An archive with stored entries and the names exactly as given. The writer refuses names that
/// leave their folder, so the hostile archives the reader must reject are laid out here by hand.
#[cfg(test)]
pub(crate) fn write_unchecked(entries: &[(&str, &[u8])]) -> Vec<u8> {
    let mut out = Vec::new();
    let mut directory = Vec::new();
    for (name, data) in entries {
        let (crc, size, name_len) = (crc32(data), data.len() as u32, name.len() as u16);
        let offset = out.len() as u32;
        let mut common = Vec::new();
        common.extend_from_slice(&20u16.to_le_bytes());
        common.extend_from_slice(&[0, 0, 0, 0, 0, 0, 0x21, 0]);
        common.extend_from_slice(&crc.to_le_bytes());
        common.extend_from_slice(&size.to_le_bytes());
        common.extend_from_slice(&size.to_le_bytes());
        common.extend_from_slice(&name_len.to_le_bytes());
        common.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(b"PK\x03\x04");
        out.extend_from_slice(&common);
        out.extend_from_slice(name.as_bytes());
        out.extend_from_slice(data);
        directory.extend_from_slice(b"PK\x01\x02");
        directory.extend_from_slice(&20u16.to_le_bytes());
        directory.extend_from_slice(&common);
        directory.extend_from_slice(&[0u8; 10]);
        directory.extend_from_slice(&offset.to_le_bytes());
        directory.extend_from_slice(name.as_bytes());
    }
    let (directory_at, count) = (out.len() as u32, entries.len() as u16);
    out.extend_from_slice(&directory);
    out.extend_from_slice(b"PK\x05\x06\0\0\0\0");
    out.extend_from_slice(&count.to_le_bytes());
    out.extend_from_slice(&count.to_le_bytes());
    out.extend_from_slice(&(directory.len() as u32).to_le_bytes());
    out.extend_from_slice(&directory_at.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> Vec<u8> {
        write(&[("project.loopproj", &b"{}"[..]), ("samples/kick drum \u{e9}.wav", &[1, 2, 3, 250][..]), ("samples/empty.wav", &[][..])]).unwrap()
    }

    #[test]
    fn written_archives_read_back() {
        assert_eq!(crc32(b"123456789"), 0xCBF4_3926);
        let zip = sample();
        let entries = read(&zip).unwrap();
        assert_eq!(
            entries,
            [
                ("project.loopproj".to_string(), b"{}"[..].to_vec()),
                ("samples/kick drum \u{e9}.wav".to_string(), [1, 2, 3, 250][..].to_vec()),
                ("samples/empty.wav".to_string(), [][..].to_vec())
            ]
        );
        assert_eq!(&zip[..4], b"PK\x03\x04");
        let empty: Vec<(&str, &[u8])> = vec![];
        assert_eq!(read(&write(&empty).unwrap()).unwrap(), Vec::<(String, Vec<u8>)>::new());
        // A folder entry is skipped; data entries are preserved.
        let commented = write(&[("samples/", &[][..]), ("samples/a.wav", &b"abc"[..])]).unwrap();
        let result = read(&commented).unwrap();
        assert_eq!(result, vec![("samples/a.wav".to_string(), b"abc"[..].to_vec())]);
    }

    #[test]
    fn names_that_escape_the_folder_are_rejected() {
        for name in [
            "../evil.wav",
            "samples/../../evil.wav",
            "/etc/passwd",
            "C:/Windows/evil.dll",
            "C:evil",
            "..\\evil.wav",
            "\\\\server\\share",
            "samples//a",
            "./a",
            "a/.",
            "",
            "a\0b",
            "..",
        ] {
            assert!(read(&write_unchecked(&[(name, b"x")])).is_err(), "{name:?}");
        }
        for name in ["a", "samples/a.b/c..d", "...", "samples/ü.wav"] {
            assert!(read(&write(&[(name, b"x")]).unwrap()).is_ok(), "{name:?}");
        }
    }

    #[test]
    fn damaged_truncated_and_lying_archives_are_errors_not_panics() {
        let zip = sample();
        assert!(read(&[]).is_err() && read(b"PK\x05\x06").is_err());
        for cut in 0..zip.len() {
            assert!(read(&zip[..cut]).is_err(), "cut at {cut}");
        }
        // Single-byte corruption: caught or leaves a readable archive; none panics.
        for at in 0..zip.len() {
            let mut bad = zip.clone();
            bad[at] ^= 0xFF;
            let _ = read(&bad);
        }
    }

    #[test]
    fn compressed_entries_are_rejected_not_expanded() {
        // 16 MiB of zeros deflate to a few KiB: a small file that would expand a thousandfold.
        let mut writer = CraftZipWriter::new();
        writer.add("project.loopproj", b"{}", Compression::Stored).unwrap();
        writer.add("samples/bomb.wav", &vec![0u8; 16 << 20], Compression::Deflated).unwrap();
        let bomb = writer.finish().unwrap();
        assert!(bomb.len() < 1 << 20);
        let Err(Error::Zip(message)) = open(&bomb) else { panic!("a compressed entry was accepted") };
        assert!(message.contains("samples/bomb.wav") && message.contains("compressed"), "{message}");
        assert!(read(&bomb).is_err());
    }

    #[test]
    fn compressed_directory_is_rejected_at_open() {
        let mut writer = CraftZipWriter::new();
        writer.add("samples/", b"", Compression::Deflated).unwrap();
        assert!(matches!(open(&writer.finish().unwrap()), Err(Error::Zip(message)) if message.contains("compressed")));
    }

    #[test]
    fn a_reader_reads_one_entry_at_a_time() {
        let zip = sample();
        let mut reader = open(&zip).unwrap();
        assert_eq!(reader.names(), ["project.loopproj", "samples/kick drum \u{e9}.wav", "samples/empty.wav"]);
        assert_eq!(reader.read("samples/kick drum \u{e9}.wav").unwrap(), Some(vec![1, 2, 3, 250]));
        assert_eq!(reader.read("missing.wav").unwrap(), None);
        assert_eq!(reader.read("project.loopproj").unwrap(), Some(b"{}".to_vec()));
    }

    #[test]
    fn reads_never_add_up_to_more_than_the_archive() {
        // Each read is charged; reading one entry again and again soon passes the archive's size.
        let zip = write(&[("a.wav", vec![7u8; 4096])]).unwrap();
        let mut reader = open(&zip).unwrap();
        assert!(reader.read("a.wav").unwrap().is_some());
        assert!(reader.read("a.wav").is_err());
    }

    #[test]
    fn entry_names_works() {
        let zip = sample();
        let names: Vec<String> = entry_names(&zip).unwrap();
        assert_eq!(names, vec!["project.loopproj", "samples/kick drum \u{e9}.wav", "samples/empty.wav"]);
    }

    #[test]
    fn entry_names_skips_folders() {
        let zip = write(&[("samples/", &[][..]), ("samples/a.wav", &b"abc"[..])]).unwrap();
        let names: Vec<String> = entry_names(&zip).unwrap();
        assert_eq!(names, vec!["samples/a.wav"]);
    }

    #[test]
    fn empty_archive() {
        let zip = write(&[] as &[(&str, &[u8])]).unwrap();
        assert!(read(&zip).unwrap().is_empty());
        assert_eq!(entry_names(&zip).unwrap(), Vec::<String>::new());
    }
}
