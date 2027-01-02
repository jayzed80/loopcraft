//! Audio recording: a captured take becomes a WAV file, a sampler channel and a playlist clip.
//!
//! Round-trip latency. The host reads the playhead when its input stream is running, so a take
//! begins where the song was when capture began. What the performer hears is behind the playhead
//! by the output's latency and the master's plugin delay, and what they play arrives later again
//! by the input's: a take played to the song is late by the sum. [`Session::commit_take`] is handed
//! that sum in frames ([`Take::compensation`]: the hosts' reported latencies, the renderer's
//! `latency()`, and the user's recording offset on top) and cuts it from the head of the take.
//! The clip stays where capture began, so a take that began at the start of the song is trimmed
//! like any other and never has to start before it; cutting whole frames is exact to the sample,
//! where moving the clip would be exact to the tick.
//!
//! What is not compensated: latency the devices do not report (converters, a driver that
//! misreports: the recording offset is for that, and Settings ▸ Audio ▸ Measure round trip finds
//! it); the part of a buffer by which the playhead and the first captured frame are read early or
//! late, which differs from take to take by up to a buffer each way; and a take that Start on
//! input began, whose first sound is put where the song starts as it is.
//!
//! Punch and laps. With a punch region only what falls inside it is kept, placed at its start.
//! A take captured while the song went round a loop is cut where the loop wrapped (by the loop's
//! length in frames, so to the sample): one take per pass, on the same track, in one clip group,
//! all muted but the last.
//!
//! Rate. A take from an input at another rate than the output is resampled to the output's when
//! it is kept (`loopcraft_dsp::resample`: a windowed sinc), so every file of a project plays
//! without being interpolated on the way. An output that came back at a higher rate during a long
//! take may ask for more frames than a file is read back with: the take is kept at half that rate,
//! or half again ([`kept_rate`]).
//!
//! Outages. While the output is gone the song stands still and the input runs on: what it captured
//! meanwhile is left out as the take is read back ([`TakeFile::leave_out`]), so what follows is
//! where it was played; and where the song played before the input was back, silence stands for what
//! is missing. Kept for want of disk, the unfinished file is as it was captured.
//!
//! Disk. A take is written to a file in the recordings folder as it is captured ([`TakeFile`],
//! `Unfinished take <n>.wav`, 32-bit float, every channel of the device), so a long one costs no
//! memory while it runs; it is read back once when it is kept, cut and corrected as above, written
//! as its own file, and the unfinished one goes. A cancelled take leaves no file; one that could
//! not be kept for want of disk stays where it is, said so. A take is at most
//! [`longest_take_secs`] long: what LoopCraft reads back of a file at the output's rate.

use std::io::{Read, Seek, Write};
use std::path::{Path, PathBuf};

use craft_mcp::roots::{Access, Roots};
use loopcraft_audio::song_secs;
use loopcraft_audiofile::{WavFormat, mark_wav, try_encode_wav};
use loopcraft_dsp::AudioBuffer;
use loopcraft_project::{Clip, ClipSource, Project, Tick, sampler};
use serde_json::{Value, json};

use crate::commands::{CORE, Command, cmd, fits_track, flag, free_track, index, missing, no_history, num, path_of, tick};
use crate::{Error, Result, Session};

pub const COMMANDS: &[Command] = &[
    cmd("options.recordAudio", "Record audio input", "Options/Record audio input", "", "on? (toggles when omitted)", |s, p| {
        s.record_audio = flag(p, "on")?.unwrap_or(!s.record_audio);
        Ok(json!({"on": s.record_audio}))
    }),
    cmd(
        "record.import",
        "Place an audio file as a take",
        "",
        "",
        "path, tick? (0), track? (the first unlocked track that plays (neither it nor its track group muted; a soloed track plays even when its group is muted) with no clips, else the first unlocked one that plays, else the first unlocked one with no clips, else the first unlocked one), muted?, group? (the clip's group), insert? (the mixer track its channel plays into; the one the track is linked to when omitted, its own when null), start?, end? (the part of the file its sampler plays, as fractions of it; 0 and 1), channel?, channels? (1 or 2: the channels of the file it plays, from the first; given, no frame outside start..end is read, and they must be the file's; its first two when omitted), len? (ticks; as long as the file)",
        record_import,
    ),
    no_history(cmd("options.monitorInput", "Monitor input", "Options/Monitor input", "", "on? (toggles when omitted)", |s, p| {
        s.monitor_input = flag(p, "on")?.unwrap_or(!s.monitor_input);
        Ok(json!({"on": s.monitor_input}))
    })),
    no_history(cmd(
        "playlist.armTrack",
        "Arm track for recording",
        "",
        "",
        "track, on? (toggles when omitted; one track at a time: audio takes go to it)",
        arm_track,
    )),
    cmd(
        "playlist.useTake",
        "Use this take",
        "",
        "",
        "clip (it plays; the other takes of its group are muted), step? (1: the take after the one that plays instead, -1: the one before)",
        |s, p| pick_take(s, p, false),
    ),
    cmd("playlist.deleteOtherTakes", "Delete other takes", "", "", "clip (it stays, alone and playing; the other takes of its group go)", |s, p| {
        pick_take(s, p, true)
    }),
];

/// Files of one name kept in one recordings folder.
const MAX_TAKES: u32 = 9999;
/// The bytes before a WAV file's samples, as [`TakeFile`] writes it.
const WAV_HEAD: u64 = 44;
/// The most passes of a loop kept as takes: the last ones.
const MAX_PASSES: usize = 32;
/// A last pass shorter than this (seconds) is the moment between the wrap and Stop, not a take.
const MIN_PASS_SECS: f64 = 0.25;
/// The most silence put before a take whose compensation is negative, in seconds.
const MAX_PAD_SECS: u32 = 1;

/// How a captured take is kept ([`Session::commit_take`]).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Take {
    /// Frames, at the take's own rate, by which the take is late against the song: cut from its
    /// head. Negative, that much silence is put before it instead.
    pub compensation: i64,
    /// Punch: only what falls between these ticks is kept.
    pub punch: Option<(Tick, Tick)>,
    /// The loop the song went round while the take was captured.
    pub lap: Option<(Tick, Tick)>,
    /// Every pass of that loop becomes a take (loop recording); off, only the first is kept.
    pub stack: bool,
    /// The rate the take is kept at (the output's); 0 keeps its own.
    pub rate: u32,
    /// The channels of its capture the take was made of: the first, and how many (one for a mono
    /// input, though kept in two). `(0, 0)`: all of them, as they are.
    pub input: (usize, usize),
}

/// The longest take, in seconds, at the output's `rate`: as long as a file LoopCraft reads back
/// whole is once it has been brought to that rate.
pub fn longest_take_secs(rate: f32) -> f64 {
    loopcraft_audiofile::MAX_FRAMES as f64 / f64::from(rate.max(1.0))
}

/// The rate `frames` at `from` Hz are kept at when `wanted` is asked for (0: their own): halved
/// until LoopCraft reads the file back ([`loopcraft_audiofile::MAX_FRAMES`]).
fn kept_rate(frames: usize, from: u32, wanted: u32) -> u32 {
    let mut rate = if wanted == 0 { from } else { wanted };
    let at = |rate: u32| (frames as u64).saturating_mul(u64::from(rate)) / u64::from(from.max(1));
    while rate > 1 && at(rate) > loopcraft_audiofile::MAX_FRAMES as u64 {
        rate /= 2;
    }
    rate
}

/// A take on its way to disk as it is captured: a WAV file of 32-bit float frames, every channel
/// of the device, made when the input begins to run ([`TakeFile::begin`]). The host writes what
/// it captures ([`TakeFile::write`]) wherever it collects it (a thread of its own, away from the
/// audio callback); the app reads the take back when it is kept ([`TakeFile::read`]). Dropped, the
/// file goes with it, unless it was kept ([`TakeFile::keep`]).
#[derive(Debug)]
pub struct TakeFile {
    path: PathBuf,
    out: Option<std::io::BufWriter<std::fs::File>>,
    channels: u16,
    rate: u32,
    /// Samples written so far, and the most it takes (a whole number of frames).
    samples: u64,
    limit: u64,
    /// The longest take, in seconds at the output's rate.
    longest: f64,
    /// The grants it was begun under. It is kept in another folder only if they let it be written there.
    grants: Option<Roots>,
    /// What went wrong writing it, or that it reached its longest: what came before is kept.
    trouble: Option<String>,
    /// Why the file's length could not be told after a write failed: reading it back says so.
    unmeasured: Option<String>,
    /// A write failed: the take is what reached the disk ([`TakeFile::cut_short`]).
    cut: bool,
    /// The file was made by this take (never one that was there before), so it may cut or remove it.
    owned: bool,
    kept: bool,
    /// The project plays the file as it was recorded ([`Session::commit_captured_take`]).
    played: bool,
    /// Frames [`TakeFile::read`] leaves out, in order, and the frames of silence put in their place.
    left_out: Vec<(std::ops::Range<u64>, u64)>,
    /// What [`TakeFile::read`] did of that, in order: the file's frames it left out (from, to), and
    /// the frames of silence it put there; and the frames it gave.
    edits: Vec<(u64, u64, u64)>,
    read_frames: u64,
}

/// The 44 bytes that head a WAV file of 32-bit float samples, `bytes` of them.
fn float_wav_head(channels: u16, rate: u32, bytes: u32) -> Vec<u8> {
    let block = u32::from(channels).saturating_mul(4);
    let mut head = Vec::with_capacity(WAV_HEAD as usize);
    head.extend_from_slice(b"RIFF");
    head.extend_from_slice(&bytes.saturating_add(36).to_le_bytes());
    head.extend_from_slice(b"WAVEfmt ");
    head.extend_from_slice(&16u32.to_le_bytes());
    // 3: IEEE float.
    head.extend_from_slice(&3u16.to_le_bytes());
    head.extend_from_slice(&channels.to_le_bytes());
    head.extend_from_slice(&rate.to_le_bytes());
    head.extend_from_slice(&rate.saturating_mul(block).to_le_bytes());
    head.extend_from_slice(&(block as u16).to_le_bytes());
    head.extend_from_slice(&32u16.to_le_bytes());
    head.extend_from_slice(b"data");
    head.extend_from_slice(&bytes.to_le_bytes());
    head
}

/// Rates a capture is brought down to when it has more frames than a file decodes to ([`read_rate`]).
const READ_RATES: [u32; 11] = [192_000, 176_400, 96_000, 88_200, 48_000, 44_100, 32_000, 24_000, 22_050, 16_000, 8_000];
/// Samples of a capture read (and brought to its new rate) at a time, across its inputs.
const READ_BLOCK: u64 = 1 << 20;
/// The most bytes of a capture read at a time, whatever its rate and the one it is brought to.
const READ_BYTES: u64 = 4 * 4 * READ_BLOCK;
/// The rates a capture past a file's limits is read at: any an input device may run at, up to the
/// highest the audio library opens one at (24,576 kHz). A capture at a rate above keeps those limits.
const CAPTURE_RATES: std::ops::RangeInclusive<u32> = 1..=24_576_000;
/// The most inputs of a capture past a file's limits that is read; one with more keeps those limits.
const CAPTURE_CHANNELS: u16 = 64;

/// The channels, rate and frames of a file `len` bytes long that begins with `head`, if that is the
/// header [`TakeFile`] writes (32-bit float, the samples straight after it), exactly: the one file
/// whose format LoopCraft knows for certain, having written it.
fn capture_format(head: &[u8; WAV_HEAD as usize], len: u64) -> Option<(u16, u32, u64)> {
    let (channels, rate, bytes) = (
        u16::from_le_bytes([head[22], head[23]]),
        u32::from_le_bytes([head[24], head[25], head[26], head[27]]),
        u32::from_le_bytes([head[40], head[41], head[42], head[43]]),
    );
    if !(1..=CAPTURE_CHANNELS).contains(&channels) || !CAPTURE_RATES.contains(&rate) || float_wav_head(channels, rate, bytes) != head[..] {
        return None;
    }
    // (While it records, its header says the most there can be: the file says how much there is.)
    Some((channels, rate, u64::from(bytes).min(len.saturating_sub(WAV_HEAD)) / (u64::from(channels) * 4)))
}

/// The capture the recorder wrote at `path` (a take played from it, [`Session::commit_captured_take`])
/// when it is more than the project reads whole ([`crate::MAX_FILE_BYTES`]) or than a file decodes to
/// ([`loopcraft_audiofile::MAX_FRAMES`]), read as it was written; None for any other file, which keeps
/// those limits. Every input is kept (the recorder keeps no more samples than a file decodes to); a
/// capture with more frames than that is brought down as it is read to a rate at which it has no more
/// ([`read_rate`]), so it plays as it was recorded, at the same pitch, if with less treble. With it,
/// [`crate::print_of`] the file's bytes, taken through the same open file: the print is of what was
/// read even if another program puts a new file at `path` meanwhile.
pub(crate) fn read_large_capture(path: &Path) -> Option<std::result::Result<(AudioBuffer, Option<(u64, u64)>), String>> {
    // (Only a regular file is opened: a pipe can keep its opening waiting for ever.)
    crate::regular_file(path).ok()?;
    let mut file = std::fs::File::open(path).ok()?;
    let len = file.metadata().ok().filter(std::fs::Metadata::is_file)?.len();
    let mut head = [0u8; WAV_HEAD as usize];
    file.read_exact(&mut head).ok()?;
    let format = capture_format(&head, len)?;
    let large = len > crate::MAX_FILE_BYTES || format.2 > loopcraft_audiofile::MAX_FRAMES as u64;
    large.then(|| {
        let audio = read_capture(&mut file, format, loopcraft_audiofile::MAX_FRAMES as u64)?;
        Ok((audio, file.rewind().ok().and_then(|()| crate::print_of(&mut file).ok())))
    })
}

/// The `frames` frames of `channels` channels at `rate` that follow the header of the capture `file`,
/// brought down, if there are more than `most`, to a rate at which there are not ([`read_rate`]).
fn read_capture(file: &mut std::fs::File, (channels, rate, frames): (u16, u32, u64), most: u64) -> std::result::Result<AudioBuffer, String> {
    if frames == 0 || rate == 0 {
        return Err("empty audio".into());
    }
    let to = read_rate(frames, rate, most).ok_or_else(|| format!("{frames} frames at {rate} Hz: longer than LoopCraft plays from one file"))?;
    let (block, reach) = read_steps(channels, rate, to).ok_or_else(|| format!("{channels} inputs at {rate} Hz are not read at {to} Hz"))?;
    // Output frame `n` lies at input frame `at(n)`.
    let at = |n: u64| (u128::from(n) * u128::from(rate) / u128::from(to)) as u64;
    let kept = (u128::from(frames) * u128::from(to) / u128::from(rate)) as u64;
    let mut out: Vec<Vec<f32>> = Vec::with_capacity(usize::from(channels));
    for _ in 0..channels {
        let mut channel = Vec::new();
        channel
            .try_reserve_exact(usize::try_from(kept).map_err(|_| "the capture is too long to read".to_string())?)
            .map_err(|_| "not enough memory to read the capture".to_string())?;
        out.push(channel);
    }
    let width = u64::from(channels) * 4;
    let mut bytes = Vec::new();
    let mut from = 0;
    while from < kept {
        // A block of output frames, from the input frames the resampler reaches for around them: it
        // comes out as the whole would, wherever it starts.
        let end = from.saturating_add(block).min(kept);
        let (lo, hi) = (at(from).saturating_sub(reach), at(end - 1).saturating_add(reach + 1).min(frames));
        bytes.resize(usize::try_from((hi - lo) * width).map_err(|_| "the capture is too long to read".to_string())?, 0);
        file.seek(std::io::SeekFrom::Start(WAV_HEAD + lo * width)).and_then(|_| file.read_exact(&mut bytes)).map_err(|e| e.to_string())?;
        let mut piece = AudioBuffer { sample_rate: rate, channels: vec![Vec::with_capacity((hi - lo) as usize); usize::from(channels)] };
        for (n, sample) in bytes.as_chunks::<4>().0.iter().enumerate() {
            let sample = f32::from_le_bytes(*sample);
            if let Some(channel) = piece.channels.get_mut(n % usize::from(channels)) {
                channel.push(if sample.is_finite() { sample } else { 0.0 });
            }
        }
        for (channel, made) in out.iter_mut().zip(loopcraft_dsp::resample_part(&piece, lo, to, from..end).channels) {
            channel.extend(made);
        }
        from = end;
    }
    Ok(AudioBuffer { sample_rate: to, channels: out })
}

/// The rate a capture of `frames` frames at `rate` is read at so it has no more than `most`: its
/// own, or else the first of [`READ_RATES`] below it at which it fits, or else the highest that fits.
fn read_rate(frames: u64, rate: u32, most: u64) -> Option<u32> {
    let fits = |to: &u32| *to > 0 && u128::from(frames) * u128::from(*to) / u128::from(rate.max(1)) <= u128::from(most);
    let highest = u32::try_from(u128::from(most) * u128::from(rate) / u128::from(frames.max(1))).unwrap_or(rate);
    std::iter::once(rate).chain(READ_RATES.into_iter().filter(|to| *to < rate)).chain(std::iter::once(highest)).find(fits)
}

/// How a capture of `channels` at `rate` is read to bring it to `to`: the output frames of a block,
/// and the input frames read on either side of them. None if a block would be more than
/// [`READ_BYTES`] (never for a capture [`capture_format`] takes).
fn read_steps(channels: u16, rate: u32, to: u32) -> Option<(u64, u64)> {
    let reach = loopcraft_dsp::resample_reach(rate, to);
    let frames = READ_BLOCK / u64::from(channels.max(1));
    let block = (u128::from(frames) * u128::from(to) / u128::from(rate.max(1))).max(1) as u64;
    // (A block's output frames lie within `frames` input frames, `reach` more read on either side.)
    let bytes = frames.checked_add(reach.checked_mul(2)?.checked_add(1)?)?.checked_mul(u64::from(channels) * 4)?;
    (bytes <= READ_BYTES).then_some((block, reach))
}

impl TakeFile {
    /// A take to be written to `path` once its input runs; the longest it is kept is `longest`
    /// seconds at the output's rate.
    pub fn new(path: PathBuf, longest: f64) -> TakeFile {
        TakeFile {
            path,
            out: None,
            channels: 0,
            rate: 0,
            samples: 0,
            limit: 0,
            longest,
            grants: None,
            trouble: None,
            unmeasured: None,
            cut: false,
            owned: false,
            kept: false,
            played: false,
            left_out: Vec::new(),
            edits: Vec::new(),
            read_frames: 0,
        }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// The input runs, with `channels` channels at `rate`: the file is made, its folder too.
    pub fn begin(&mut self, channels: u16, rate: u32) {
        (self.channels, self.rate) = (channels.max(1), rate);
        // A file a WAV header can measure, whose frames read back whole at the output's rate.
        let frames = (self.longest * f64::from(rate)) as u64;
        let samples = frames.saturating_mul(u64::from(self.channels)).min((u64::from(u32::MAX) - WAV_HEAD) / 4);
        self.limit = samples - samples % u64::from(self.channels);
        let made = self.path.parent().map_or(Ok(()), std::fs::create_dir_all).and_then(|()| self.create()).and_then(|file| {
            let mut out = std::io::BufWriter::with_capacity(1 << 18, file);
            // (Sizes not known yet: the most there are, as a recorder that stops short leaves them.)
            out.write_all(&float_wav_head(self.channels, rate, u32::MAX - WAV_HEAD as u32))?;
            Ok(out)
        });
        match made {
            Ok(out) => self.out = Some(out),
            Err(e) => self.fail(&e),
        }
    }

    /// Makes the take's file, never over one that is there: another session may have picked the
    /// same free name and made it first, so the next free one (`Unfinished take 2.wav`) is taken.
    fn create(&mut self) -> std::io::Result<std::fs::File> {
        let stem = self.path.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
        let ext = self.path.extension().map(|e| format!(".{}", e.to_string_lossy())).unwrap_or_default();
        let (base, first) = match stem.rsplit_once(' ').and_then(|(base, n)| Some((base.to_string(), n.parse::<u32>().ok()?))) {
            Some((base, n)) => (base, n),
            None => (stem, 1),
        };
        let mut last = std::io::Error::from(std::io::ErrorKind::AlreadyExists);
        for n in first..first.saturating_add(MAX_TAKES) {
            let path = if n == first { self.path.clone() } else { self.path.with_file_name(format!("{base} {n}{ext}")) };
            match std::fs::OpenOptions::new().write(true).create_new(true).open(&path) {
                Ok(file) => {
                    (self.path, self.owned) = (path, true);
                    return Ok(file);
                }
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => last = e,
                Err(e) => return Err(e),
            }
        }
        Err(last)
    }

    /// A write failed (a full disk): what reached the disk is the take, in whole frames, and the
    /// file's header says so. What was still waiting to be written is lost.
    fn fail(&mut self, e: &std::io::Error) {
        if let Some(out) = self.out.take() {
            let (mut file, _waiting) = out.into_parts();
            // (A length that cannot be told cuts nothing: reading the take back says what is wrong.)
            let length = file.metadata().map(|m| m.len()).map_err(|e| self.unmeasured = Some(format!("{}: {e}", self.path.display()))).ok();
            let channels = u64::from(self.channels.max(1));
            let kept = length.map_or(self.samples, |length| (length.saturating_sub(WAV_HEAD) / 4).min(self.samples));
            self.samples = kept - kept % channels;
            if length.is_some_and(|length| length >= WAV_HEAD) {
                let bytes = u32::try_from(self.samples * 4).unwrap_or(u32::MAX - WAV_HEAD as u32);
                // (Best done: a file that cannot be finished still reads back to `samples`.)
                let _ = file
                    .set_len(WAV_HEAD + self.samples * 4)
                    .and_then(|()| file.rewind())
                    .and_then(|()| file.write_all(&float_wav_head(self.channels, self.rate, bytes)))
                    .and_then(|()| file.flush());
            }
        }
        // (The full disk is told even over the longest reached: it cut the take shorter still.)
        if !std::mem::replace(&mut self.cut, true) {
            // (Not the file's path: the take may be kept in another, and this one let go.)
            self.trouble = Some(format!("{e}. What was recorded before that is kept"));
        }
    }

    /// What the input captured next, its channels interleaved. Past the longest a take is, or
    /// after a write fails (a full disk), nothing more is written and [`TakeFile::trouble`] says why.
    pub fn write(&mut self, interleaved: &[f32]) {
        let Some(out) = self.out.as_mut() else { return };
        let room = usize::try_from(self.limit.saturating_sub(self.samples)).unwrap_or(usize::MAX);
        let wanted = interleaved.len().min(room);
        // (Counted as they go: a block can reach the disk in part before a write of it fails.)
        let mut accepted = 0u64;
        let written = interleaved.iter().take(wanted).try_for_each(|s| out.write_all(&s.to_le_bytes()).map(|()| accepted += 1));
        self.samples += accepted;
        if let Err(e) = written {
            return self.fail(&e);
        }
        // (The writer stays until the take is read: what still waits in it may yet meet a full disk.)
        if wanted < interleaved.len() {
            self.trouble.get_or_insert_with(|| {
                format!("the take reached {} minutes, the longest LoopCraft keeps: what came after was not recorded", (self.longest / 60.0) as u64)
            });
        }
    }

    /// The song stood still while `frames` were captured (the output was gone): the take is read
    /// back without them, so what comes after is where it was played. In their place come `silence`
    /// frames of silence, for what the song played while the input captured nothing. Told in order.
    pub fn leave_out(&mut self, frames: std::ops::Range<u64>, silence: u64) {
        self.left_out.push((frames, silence));
    }

    /// The longest the take is kept, in seconds.
    pub fn longest(&self) -> f64 {
        self.longest
    }

    /// Why the take is shorter than it was played, if it is.
    pub fn trouble(&self) -> Option<&str> {
        self.trouble.as_deref()
    }

    /// A write failed (a full disk): the take is only what reached the disk, and its file is worth
    /// keeping even when the playlist cannot take it.
    pub fn cut_short(&self) -> bool {
        self.cut
    }

    /// The frames written.
    pub fn frames(&self) -> u64 {
        self.samples / u64::from(self.channels.max(1))
    }

    /// The take as it was captured: the file is finished (its header says how long it is) and read.
    pub fn read(&mut self) -> Result<AudioBuffer> {
        let at = self.path.clone();
        let io = |e: std::io::Error| Error::Io(format!("{}: {e}", at.display()));
        if let Some(mut out) = self.out.take() {
            // The disk may fill only now, with what was still waiting: the take is what reached it.
            if let Err(e) = out.flush() {
                self.out = Some(out);
                self.fail(&e);
            } else {
                let bytes = u32::try_from(self.samples.saturating_mul(4)).unwrap_or(u32::MAX - WAV_HEAD as u32);
                let mut file = out.into_inner().map_err(|e| io(e.into_error()))?;
                file.rewind().and_then(|()| file.write_all(&float_wav_head(self.channels, self.rate, bytes))).and_then(|()| file.flush()).map_err(io)?;
            }
        }
        if let Some(e) = &self.unmeasured {
            return Err(Error::Io(e.clone()));
        }
        let channels = usize::from(self.channels.max(1));
        let frames = usize::try_from(self.frames()).map_err(|_| Error::Io("the take is too long to read".into()))?;
        let mut audio = AudioBuffer { sample_rate: self.rate, channels: (0..channels).map(|_| Vec::with_capacity(frames)).collect() };
        if frames == 0 {
            return Ok(audio);
        }
        let mut file = std::io::BufReader::with_capacity(1 << 18, std::fs::File::open(&self.path).map_err(io)?);
        file.seek(std::io::SeekFrom::Start(WAV_HEAD)).map_err(io)?;
        let (mut left, mut chunk, mut n) = (frames.saturating_mul(channels).saturating_mul(4), vec![0u8; 1 << 16], 0usize);
        while left > 0 {
            let Some(part) = chunk.get_mut(..left.min(1 << 16)) else { break };
            file.read_exact(part).map_err(io)?;
            for bytes in part.as_chunks::<4>().0 {
                let sample = f32::from_le_bytes(*bytes);
                if let Some(channel) = audio.channels.get_mut(n % channels) {
                    channel.push(sample);
                }
                n += 1;
            }
            left -= part.len();
        }
        // (From the last on: the places of those before stay what they were.)
        // (No more silence than the longest take: an input gone for hours does not fill the memory.)
        let mut room = self.limit / u64::from(self.channels.max(1));
        let mut edits = Vec::with_capacity(self.left_out.len());
        for (gap, silence) in self.left_out.iter().rev() {
            let silence = (*silence).min(room);
            room -= silence;
            let at = |frame: u64| usize::try_from(frame).unwrap_or(usize::MAX).min(audio.frames());
            let (from, to) = (at(gap.start), at(gap.end));
            let to = to.max(from);
            for channel in &mut audio.channels {
                channel.splice(from..to, std::iter::repeat_n(0.0, usize::try_from(silence).unwrap_or(0)));
            }
            edits.push((from as u64, to as u64, silence));
        }
        edits.reverse();
        (self.edits, self.read_frames) = (edits, audio.frames() as u64);
        Ok(audio)
    }

    /// The frame of the file that frame `read` of the take as [`TakeFile::read`] gave it comes
    /// from: for silence it put in, the frame that follows it.
    fn file_frame(&self, read: u64) -> u64 {
        let (read, mut moved) = (i128::from(read), 0i128);
        for &(from, to, silence) in &self.edits {
            let at = i128::from(from) + moved;
            if read < at {
                break;
            }
            if read < at + i128::from(silence) {
                return to;
            }
            moved += i128::from(silence) - i128::from(to - from);
        }
        u64::try_from(read - moved).unwrap_or(0)
    }

    /// The take, read back, has no room on the disk for a file of its own: the project plays its
    /// file as it was recorded. None of its audio is written: only a header that does not say how
    /// long the file is is written again, and the file is renamed `to` where it can be, and kept.
    /// Its path.
    fn play_as_recorded(&mut self, to: &Path) -> std::io::Result<PathBuf> {
        if !self.owned || self.kept || self.out.is_some() || self.frames() == 0 {
            return Err(std::io::Error::other("the take's own file is not free to keep it in"));
        }
        let bytes = u32::try_from(self.samples.saturating_mul(4)).unwrap_or(u32::MAX - WAV_HEAD as u32);
        let head = float_wav_head(self.channels, self.rate, bytes);
        let mut was = vec![0u8; head.len()];
        std::fs::File::open(&self.path)?.read_exact(&mut was)?;
        if was != head {
            // (Best done: a file whose header the disk refuses and that cannot be read is not placed.)
            let _ = std::fs::OpenOptions::new().write(true).open(&self.path).and_then(|mut file| {
                file.write_all(&head)?;
                file.flush()
            });
        }
        (self.kept, self.played) = (true, true);
        // Linked under its new name, never over a file another session made there meanwhile.
        if to != self.path && std::fs::hard_link(&self.path, to).is_ok() {
            if std::fs::remove_file(&self.path).is_ok() {
                self.path = to.to_path_buf();
            } else {
                let _ = std::fs::remove_file(to);
            }
        }
        Ok(self.path.clone())
    }

    /// The project plays the take's file as it was recorded ([`Session::commit_captured_take`]): it
    /// stays on disk whatever becomes of the take.
    pub fn handed_over(&self) -> bool {
        self.played
    }

    /// Leaves the file on disk; its path.
    pub fn keep(mut self) -> String {
        self.kept = true;
        self.path.to_string_lossy().into_owned()
    }
}

/// `frame` of a file of `of` frames as a fraction of it, as a sampler's region is told: rounded
/// `up` (a start) or down (an end), so the region never reaches a frame outside them.
fn fraction(frame: u64, of: u64, up: bool) -> f32 {
    let (want, of) = (frame as f64, of.max(1) as f64);
    let mut x = (want / of).clamp(0.0, 1.0) as f32;
    if up && f64::from(x) * of < want {
        x = f32::from_bits(x.to_bits() + 1);
    } else if !up && f64::from(x) * of > want && x > 0.0 {
        x = f32::from_bits(x.to_bits() - 1);
    }
    x.clamp(0.0, 1.0)
}

impl Drop for TakeFile {
    /// A take that was let go (cancelled, or kept as a file of its own) leaves nothing behind.
    fn drop(&mut self) {
        self.out = None;
        // (A file this take did not make is another's: it is left alone.)
        if !self.kept && self.owned {
            let _ = std::fs::remove_file(&self.path);
        }
    }
}

/// One pass of a take: where it goes, and which of the take's frames it is.
struct Pass {
    start: Tick,
    frames: std::ops::Range<usize>,
}

/// A pass of a take on its way to the playlist ([`Session::commit_take`]).
struct Kept {
    start: Tick,
    /// What its file holds, for the sample bank (none for one played from the take's capture).
    audio: Option<AudioBuffer>,
    path: Option<String>,
    /// [`crate::print_of`] the bytes its file was written with, or was read from when it plays from the capture.
    print: Option<(u64, u64)>,
    /// The part of the file its sampler plays, as fractions of it, its channels (the first, and how
    /// many) and the ticks its clip lasts, when it is played from the take's capture.
    part: Option<((f32, f32), (usize, usize), Tick)>,
}

/// The passes `frames` of audio at `rate`, captured from `start` on, are kept as.
fn passes(project: &Project, frames: usize, rate: u32, start: Tick, take: &Take) -> Vec<Pass> {
    let secs = |from: Tick, to: Tick| (song_secs(project, f64::from(to)) - song_secs(project, f64::from(from))).max(0.0);
    let count = |from: Tick, to: Tick| (secs(from, to) * f64::from(rate)).round() as usize;
    let mut passes = Vec::new();
    match take.lap.filter(|(from, to)| from < to && start < *to) {
        Some((from, to)) => {
            // Where each pass ends is counted from the start of the take, so the cuts do not drift.
            let (way_in, lap, mut first) = (secs(start, to), secs(from, to), 0usize);
            while first < frames {
                let wraps = passes.len();
                // (A loop too short to hold a frame still moves on.)
                let last = (((way_in + wraps as f64 * lap) * f64::from(rate)).round() as usize).max(first.saturating_add(1)).min(frames);
                passes.push(Pass { start: if wraps == 0 { start } else { from }, frames: first..last });
                first = last;
                if !take.stack {
                    break;
                }
            }
            if passes.len() > 1 && passes.last().is_some_and(|pass| (pass.frames.len() as f64) < MIN_PASS_SECS * f64::from(rate)) {
                passes.pop();
            }
            passes.drain(..passes.len().saturating_sub(MAX_PASSES));
        }
        None => passes.push(Pass { start, frames: 0..frames }),
    }
    if let Some((from, to)) = take.punch.filter(|(from, to)| from < to) {
        for pass in &mut passes {
            let head = if pass.start < from { count(pass.start, from) } else { 0 };
            pass.start = pass.start.max(from);
            pass.frames.start = pass.frames.start.saturating_add(head).min(pass.frames.end);
            let room = if pass.start < to { count(pass.start, to) } else { 0 };
            pass.frames.end = pass.frames.end.min(pass.frames.start.saturating_add(room));
        }
    }
    passes.retain(|pass| !pass.frames.is_empty());
    passes
}

/// The one mixer track everything on playlist track `track` plays into (its audio clips'
/// channels and the channels its pattern clips have notes for), when it is one.
fn lone_insert(project: &Project, track: usize) -> Option<usize> {
    let insert = |id: &u32| project.channels.iter().find(|ch| ch.id == *id).map(|ch| ch.insert);
    let of = |source: &ClipSource| -> Vec<usize> {
        match source {
            ClipSource::Audio { channel } => insert(channel).into_iter().collect(),
            ClipSource::Pattern { index } => {
                let notes = project.patterns.get(*index).into_iter().flat_map(|pattern| pattern.notes.iter());
                notes.filter(|(_, notes)| !notes.is_empty()).filter_map(|(id, _)| insert(id)).collect()
            }
            ClipSource::Automation { .. } => Vec::new(),
        }
    };
    let mut inserts: Vec<usize> = project.clips.iter().filter(|clip| clip.track == track).flat_map(|clip| of(&clip.source)).collect();
    inserts.sort_unstable();
    inserts.dedup();
    match inserts[..] {
        [one] => Some(one),
        _ => None,
    }
}

fn arm_track(s: &mut Session, p: &Value) -> Result<Value> {
    let track = index(p, "track", s.view.arrange.armed.unwrap_or(0))?;
    let found = s.project.tracks.get(track).ok_or_else(|| missing("track", track))?;
    let on = flag(p, "on")?.unwrap_or(s.view.arrange.armed != Some(track));
    if on && found.locked {
        return Err(Error::BadParam(format!("track {track} is locked to its content: unlock it to record onto it")));
    }
    if on || s.view.arrange.armed == Some(track) {
        s.view.arrange.armed = on.then_some(track);
    }
    Ok(json!({"armed": s.view.arrange.armed}))
}

/// Makes one take of a group the one that plays: `clip` itself, or with `step` the take after
/// (1) or before (-1) the one that plays now. Its takes are the clips of its group that lie over
/// it on its track (not the parts of a split stack elsewhere, nor clips grouped with it on other
/// tracks). It takes the last of the takes' places, so the playlist draws it over the others;
/// `alone`, the others go and it is a clip like any other.
fn pick_take(s: &mut Session, p: &Value, alone: bool) -> Result<Value> {
    let chosen = index(p, "clip", usize::MAX)?;
    let c = s.project.clips.get(chosen).ok_or_else(|| missing("clip", chosen))?;
    let (group, track, start, end) = (c.group, c.track, c.start, c.end());
    let lies_over = |clip: &Clip| clip.group == group && clip.track == track && clip.start < end && start < clip.end();
    let places: Vec<usize> = s.project.clips.iter().enumerate().filter(|(_, clip)| lies_over(clip)).map(|(i, _)| i).collect();
    if group == 0 || places.len() < 2 {
        return Err(Error::BadParam(format!("clip {chosen} is not one of several takes")));
    }
    let mut takes: Vec<_> = places.iter().filter_map(|i| s.project.clips.get(*i).cloned()).collect();
    match num(p, "step") {
        Some(step) if step > 0.0 => takes.rotate_left(1),
        Some(step) if step < 0.0 => takes.rotate_right(1),
        _ => {
            let at = places.iter().position(|i| *i == chosen).unwrap_or(0);
            let by = (at + 1) % takes.len();
            takes.rotate_left(by);
        }
    }
    let (last, clips) = (takes.len().saturating_sub(1), &mut s.edit().clips);
    for (n, (place, mut take)) in places.iter().zip(takes).enumerate() {
        take.muted = n != last;
        if let Some(clip) = clips.get_mut(*place) {
            *clip = take;
        }
    }
    let playing = places.last().copied().unwrap_or(chosen);
    if !alone {
        return Ok(json!({"clip": playing}));
    }
    if let Some(clip) = clips.get_mut(playing) {
        clip.group = 0;
    }
    for place in places.iter().rev().skip(1) {
        clips.remove(*place);
    }
    Ok(json!({"clip": playing + 1 - places.len()}))
}

/// Runs a core command as part of this one, inside its undo step.
pub(crate) fn core(s: &mut Session, id: &str, p: &Value) -> Result<Value> {
    let command = CORE.iter().find(|c| c.id == id).ok_or_else(|| Error::UnknownCommand(id.to_string()))?;
    (command.run)(s, p)
}

/// A sampler channel playing the file from start to end (one-shot off: the clip's length rules)
/// and an audio clip of it in the playlist. The file is used where it is.
fn record_import(s: &mut Session, p: &Value) -> Result<Value> {
    let path = path_of(p)?;
    let muted = flag(p, "muted")?.unwrap_or(false);
    let name = Path::new(path).file_stem().and_then(|n| n.to_str()).unwrap_or("Take");
    let added = core(s, "channel.add", &json!({"kind": "sampler", "sample": path, "name": name}))?;
    let Some(has) = s.sample(path).map(|audio| audio.channels.len()) else {
        let why = added["warnings"].as_array().and_then(|w| w.iter().filter_map(Value::as_str).find(|w| w.starts_with(path)));
        return Err(Error::Io(why.map_or_else(|| format!("{path}: not a readable audio file"), str::to_string)));
    };
    let channel = s.channel;
    // With every track in use the take shares the first one that is not locked.
    let track = index(p, "track", free_track(&s.project))?;
    // Left out, the insert is the one the track is linked to; null, the channel keeps its own.
    let insert = match p.get("insert") {
        None => s.project.tracks.get(track).and_then(|found| found.insert),
        Some(Value::Null) => None,
        Some(_) => Some(index(p, "insert", 0)?),
    };
    let insert = insert.filter(|insert| *insert < s.project.mixer.len());
    let part = |key: &str| num(p, key).filter(|x| x.is_finite()).map(|x| x.clamp(0.0, 1.0) as f32);
    let (from, to) = (part("start"), part("end"));
    let inputs = match (p.get("channel"), p.get("channels")) {
        (None, None) => None,
        _ => {
            let first = u16::try_from(index(p, "channel", 0)?).map_err(|_| Error::BadParam("channel: too high".into()))?;
            let count = index(p, "channels", 2)?;
            if !(1..=2).contains(&count) {
                return Err(Error::BadParam("channels: 1 or 2".into()));
            }
            // (A channel the file does not have would play silence.)
            if usize::from(first).saturating_add(count) > has {
                return Err(Error::BadParam(format!("channel {first} and {count} from it: {path} has {has} channel(s)")));
            }
            Some((first, count as u16))
        }
    };
    if let Some(ch) = s.edit().channels.get_mut(channel) {
        ch.plugin.part = inputs;
        ch.plugin.set(sampler::ONE_SHOT, 0.0);
        ch.insert = insert.unwrap_or(ch.insert);
        // (The region bounds what plays by where it is in the file: whatever the tempo, and through the release.)
        for (key, value) in [(sampler::START, from), (sampler::END, to)] {
            if let Some(value) = value {
                ch.plugin.set(key, value);
            }
        }
    }
    let mut placed = json!({"audio": channel, "track": track, "start": tick(p, "tick").unwrap_or(0)});
    if let Some(len) = tick(p, "len") {
        placed["len"] = json!(len);
    }
    let clip = core(s, "playlist.addClip", &placed)?;
    if let Some(added) = s.edit().clips.last_mut() {
        added.muted = muted;
        added.group = p.get("group").and_then(Value::as_u64).and_then(|group| u32::try_from(group).ok()).unwrap_or(0);
    }
    Ok(json!({"channel": channel, "clip": clip["clip"], "track": track, "path": path}))
}

/// Whether nothing has the name `path`: a link has it too, though it leads nowhere, as a write would
/// follow it.
pub(crate) fn is_free(path: &Path) -> bool {
    path.symlink_metadata().is_err()
}

fn unmade(e: loopcraft_audiofile::Error) -> Error {
    Error::Io(format!("the WAV file could not be made: {e}"))
}

impl Session {
    /// Where takes are written: `recordings` beside the project file, or in the user data folder
    /// while the project has never been saved.
    pub(crate) fn recordings_dir(&self) -> Result<PathBuf> {
        let base = match &self.path {
            Some(path) => Path::new(path).parent().map(Path::to_path_buf),
            None => crate::autosave::data_dir(),
        };
        base.map(|dir| dir.join("recordings")).ok_or_else(|| Error::Io("no folder to keep recordings in: save the project first".into()))
    }

    /// [`Session::recordings_dir`], for a command that is about to write a file there ([`Session::may_write`]).
    pub(crate) fn output_dir(&self) -> Result<PathBuf> {
        let dir = self.recordings_dir()?;
        self.may_write(&dir).map(|()| dir)
    }

    /// Where a take is kept: the recordings folder, or beside its capture when that folder is another
    /// by now and not in the write roots the take was begun under.
    fn take_dir(&self, capture: Option<&TakeFile>) -> Result<PathBuf> {
        let dir = self.recordings_dir();
        let begun_in = capture.filter(|capture| dir.as_ref().is_ok_and(|dir| crate::granted(capture.grants.as_ref(), dir, Access::Write).is_err()));
        begun_in.and_then(|capture| capture.path.parent()).map_or(dir, |dir| Ok(dir.to_path_buf()))
    }

    /// Keeps a recorded take that capture began at `start_tick`: cuts the latency it is handed
    /// from its head ([`Take::compensation`], recorded in the result), cuts it into its passes
    /// (see the module), and for each writes a WAV file (in the format of the `record_bits`
    /// preference, `Take <n>.wav`, or named after the armed track), then adds its channel and its
    /// playlist clip: on the armed track, else the one `free_track` picks. All of it is one undo
    /// step. Undo leaves the files on disk.
    pub fn commit_take(&mut self, audio: AudioBuffer, start_tick: u32, take: &Take) -> Result<Value> {
        self.commit_take_from(audio, start_tick, take, None)
    }

    /// [`Session::commit_take`] of the take read back from `capture`: when there is no room on the
    /// disk for the take's own files (it is full), the project plays `capture`'s file as it was
    /// recorded instead, each pass the part of it the pass is, and keeps it. None of its audio is
    /// written, so nothing the disk refuses can cost the take; the result's `notice` says so.
    pub fn commit_captured_take(&mut self, audio: AudioBuffer, start_tick: u32, take: &Take, capture: &mut TakeFile) -> Result<Value> {
        // (Whoever's command runs as it ends, the take is kept as it was begun.)
        self.held_to(capture.grants.clone(), |s| s.commit_take_from(audio, start_tick, take, Some(capture)))
    }

    fn commit_take_from(&mut self, mut audio: AudioBuffer, start_tick: u32, take: &Take, capture: Option<&mut TakeFile>) -> Result<Value> {
        if audio.frames() == 0 || audio.sample_rate == 0 {
            return Err(Error::BadParam("the take is empty: nothing was recorded".into()));
        }
        let given = audio.frames();
        let late = usize::try_from(take.compensation).unwrap_or(0);
        let pad = usize::try_from(take.compensation.saturating_neg()).unwrap_or(0).min(audio.sample_rate.saturating_mul(MAX_PAD_SECS) as usize);
        if late >= audio.frames() {
            return Err(Error::BadParam("the take is shorter than the latency it was recorded with: nothing was kept".into()));
        }
        let format = WavFormat::from_bits(u64::from(crate::prefs::stored().record_bits)).unwrap_or(WavFormat::Pcm24);
        let full_scale = if format == WavFormat::Float32 { f32::MAX } else { 1.0 };
        for channel in &mut audio.channels {
            channel.drain(..late.min(channel.len()));
            channel.splice(0..0, std::iter::repeat_n(0.0, pad));
            // What plays now is what the file will play: PCM clips at full scale (float keeps
            // what is above it), and a broken driver's NaN is silence.
            for s in channel.iter_mut() {
                *s = if s.is_finite() { s.clamp(-full_scale, full_scale) } else { 0.0 };
            }
        }
        let passes = passes(&self.project, audio.frames(), audio.sample_rate, start_tick, take);
        if passes.is_empty() {
            return Err(Error::BadParam("nothing was recorded inside the punch region".into()));
        }
        // An armed track that has since been locked or deleted does not cost the take.
        let armed = self.view.arrange.armed.filter(|track| self.project.tracks.get(*track).is_some_and(|found| !found.locked));
        let name = armed.map(|track| match self.project.tracks.get(track).map(|found| found.name.trim()).filter(|name| !name.is_empty()) {
            Some(name) => crate::bounce::safe_name(name),
            None => format!("Track {}", track + 1),
        });
        let track = armed.unwrap_or_else(|| free_track(&self.project));
        // A take the playlist would refuse (every track locked) is not written at all: the file it was
        // captured into stays the take as recorded. (Its channel's id is the one `Project::add_channel`
        // will give it.)
        let id = self.project.channels.iter().map(|c| c.id).max().map_or(1, |m| m.saturating_add(1));
        if let Err(refused) = fits_track(&self.project, track, &ClipSource::Audio { channel: id }) {
            return Err(Error::Io(if let Error::BadParam(why) = refused { why } else { refused.to_string() }));
        }
        let insert = armed.and_then(|track| lone_insert(&self.project, track));
        let group = if passes.len() > 1 { crate::workspace::free_group(&self.project.clips.iter().map(|c| c.group).collect()) } else { 0 };
        let (mut out, mut clips, mut step, mut notes) = (Value::Null, Vec::new(), String::new(), None);
        let named = |n: u32| name.as_ref().map_or_else(|| format!("Take {n}.wav"), |name| format!("{name} take {n}.wav"));
        // Every pass is written before any is placed, so a full disk is met before the file the
        // take was captured into is given up.
        let dir = self.take_dir(capture.as_deref());
        let (mut kept_passes, mut failure) = (Vec::<Kept>::with_capacity(passes.len()), None);
        let written = |kept_passes: &mut [Kept]| {
            for path in kept_passes.iter_mut().filter_map(|kept| kept.path.take()) {
                let _ = std::fs::remove_file(path);
            }
        };
        for pass in &passes {
            // A take of one whole pass (the usual) is kept as it is, not copied: a long one is large.
            let piece = if pass.frames == (0..audio.frames()) {
                std::mem::take(&mut audio.channels)
            } else {
                audio.channels.iter().map(|channel| channel.get(pass.frames.clone()).unwrap_or_default().to_vec()).collect()
            };
            let piece = AudioBuffer { sample_rate: audio.sample_rate, channels: piece };
            let rate = kept_rate(piece.frames(), piece.sample_rate, take.rate);
            let kept = if rate == piece.sample_rate { piece } else { loopcraft_dsp::resample(&piece, rate) };
            // An encoder that makes nothing of the pass (none of it left at the kept rate) is no file.
            let wav = match kept.frames() {
                0 => Err("the WAV file could not be made: no frame of the take is left at the rate it is kept at".to_string()),
                _ => try_encode_wav(&kept, format).map_err(|e| format!("the WAV file could not be made: {e}")),
            };
            match wav.map(|wav| Self::keep_bytes_in(dir.as_ref().map_err(Clone::clone)?, &wav, named).map(|path| (path, crate::bytes_print(&wav)))) {
                Ok(Ok((path, print))) => kept_passes.push(Kept { start: pass.start, audio: Some(kept), path: Some(path), print, part: None }),
                Ok(Err(Error::Io(e))) | Err(e) => {
                    // (Kept in its capture, every pass is: nothing more need be written.)
                    failure = Some(e);
                    break;
                }
                Ok(Err(e)) => {
                    written(&mut kept_passes);
                    return Err(e);
                }
            }
        }
        if let Some(e) = failure {
            let Some(capture) = capture else {
                written(&mut kept_passes);
                return Err(Error::Io(e));
            };
            // No room for files of its own (a full disk): the project plays the one it was captured into.
            written(&mut kept_passes);
            let (played, notice) = self
                .played_from(capture, &passes, (given, late, pad), take.input, named)
                .map_err(|why| Error::Io(format!("{e}. Nor could the take be played from the file it was captured into: {why}")))?;
            kept_passes = played;
            notes = Some(format!("{e}. {notice}"));
        }
        let last = kept_passes.len().saturating_sub(1);
        for (n, kept) in kept_passes.into_iter().enumerate() {
            let Some(path) = kept.path else { continue };
            // Saves decoding it again, and replaces audio the bank may still hold under a reused name.
            if let Some(audio) = kept.audio {
                self.add_written_sample(&path, audio, Vec::new(), kept.print);
            }
            if step.is_empty() {
                step.clone_from(&path);
            }
            // The passes of one take share its undo step.
            let mut placed = json!({"path": path, "tick": kept.start, "track": track, "muted": n != last, "group": group, "insert": insert, "drag": step});
            if let Some(((from, to), (first, count), len)) = kept.part {
                (placed["start"], placed["end"], placed["len"]) = (json!(from), json!(to), json!(len));
                (placed["channel"], placed["channels"]) = (json!(first), json!(count));
            }
            out = self.execute("record.import", &placed)?;
            clips.push(out["clip"].clone());
        }
        out["compensation"] = json!(take.compensation);
        out["takes"] = json!(clips);
        if let Some(notice) = notes {
            out["notice"] = json!(notice);
        }
        Ok(out)
    }

    /// The passes of a take played from the file `capture` was captured into, as it was recorded
    /// ([`TakeFile::play_as_recorded`]): each its own part of it, bounded by its sampler's region,
    /// so what plays of it is where it is in the file, whatever the tempo, through the release.
    /// `frames` are the frames the take was given with, and those its compensation cut from its
    /// head and put before it; `input`, as [`Take::input`]. With them, what the user is to be told.
    fn played_from(
        &mut self,
        capture: &mut TakeFile,
        passes: &[Pass],
        (given, late, pad): (usize, usize, usize),
        input: (usize, usize),
        name: impl Fn(u32) -> String,
    ) -> std::result::Result<(Vec<Kept>, String), String> {
        let channels = usize::from(capture.channels.max(1));
        // Its sampler plays the inputs the take was made of, and those alone (all of them as they
        // are: the first two, as any file's).
        let inputs = match input {
            (_, 0) => (0, channels.min(2)),
            (first, count) => (first, count.min(2)),
        };
        if inputs.0.saturating_add(inputs.1) > channels {
            return Err(format!("the take was recorded from input {} of {channels}", inputs.0 + 1));
        }
        let (whole, rate) = (capture.frames(), f64::from(capture.rate.max(1)));
        // (What came off the head of the take as read back before it was given: a wait for the first sound.)
        let head = capture.read_frames.saturating_sub(given as u64);
        let read = |frame: usize| (frame.saturating_sub(pad).saturating_add(late) as u64).saturating_add(head);
        let mut parts = Vec::with_capacity(passes.len());
        let mut early = false;
        for pass in passes {
            // (Silence a negative compensation put before the take is not in the file.)
            let heard = pass.frames.start.max(pad)..pass.frames.end;
            let (from, to) = (capture.file_frame(read(heard.start)), capture.file_frame(read(heard.end)).min(whole));
            if heard.is_empty() || from >= to {
                continue;
            }
            let at = song_secs(&self.project, f64::from(pass.start)) + (heard.start - pass.frames.start) as f64 / rate;
            // On the tick at or before where it was played: all of it plays, if up to a tick early.
            let start = if heard.start == pass.frames.start { pass.start } else { self.tick_at(at, false) };
            early |= song_secs(&self.project, f64::from(start)) < at - 0.5 / rate;
            let end = self.tick_at(at + (to - from) as f64 / rate, true).max(start.saturating_add(1));
            parts.push((start, (fraction(from, whole, true), fraction(to, whole, false)), inputs, end - start));
        }
        if parts.is_empty() {
            return Err("nothing of the take is in it".into());
        }
        let to = self.take_dir(Some(capture)).and_then(|dir| Self::free_file(&dir, name)).unwrap_or_else(|_| capture.path().to_path_buf());
        let at = capture.play_as_recorded(&to).map_err(|e| format!("{}: {e}", capture.path().display()))?;
        let path = at.to_str().map(str::to_string).ok_or_else(|| format!("{}: the path is not valid Unicode", at.display()))?;
        let unread = |e: String| format!("{path}: {e}");
        // (Read as the project reads it when it is opened again.)
        let (audio, _, print) = crate::read_audio(&path, Some("wav")).map_err(unread)?;
        let mut audio = Some(audio);
        let kept = parts
            .into_iter()
            .map(|(start, part, inputs, len)| Kept { start, audio: audio.take(), path: Some(path.clone()), print, part: Some((part, inputs, len)) })
            .collect();
        let mut notice = format!("The take plays from the file it was captured into, as it was recorded: {path}");
        if early {
            notice += ". It starts up to a tick before where it was played";
        }
        if !capture.edits.is_empty() {
            notice += ". The time the output was gone is not made up for";
        }
        Ok((kept, notice))
    }

    /// The tick song time `secs` is at: the one at or before it, or `up`, at or after it.
    fn tick_at(&self, secs: f64, up: bool) -> Tick {
        let at = |tick: Tick| song_secs(&self.project, f64::from(tick));
        let (mut lo, mut hi) = (0, 1);
        while at(hi) < secs && hi < Tick::MAX / 2 {
            (lo, hi) = (hi, hi * 2);
        }
        while hi - lo > 1 {
            let mid = lo + (hi - lo) / 2;
            if at(mid) < secs { lo = mid } else { hi = mid }
        }
        // (A hair over a tick, from rounding, is that tick.)
        match up {
            true if at(lo) >= secs - 1e-9 => lo,
            true => hi,
            false if at(hi) <= secs + 1e-9 => hi,
            false => lo,
        }
    }

    /// Writes `audio` as a new 24-bit WAV in the recordings folder and returns its path, and the
    /// [`crate::bytes_print`] of what it wrote ([`Session::add_written_sample`]). The file is the
    /// first of `name(1)`, `name(2)`… that is not there yet: never over an earlier one.
    pub(crate) fn keep_wav(&self, audio: &AudioBuffer, name: impl Fn(u32) -> String) -> Result<(String, Option<(u64, u64)>)> {
        Self::keep_wav_in(&self.output_dir()?, audio, name)
    }

    /// [`Session::keep_wav`] in the folder `dir`. Audio the encoder makes nothing of is an error, and no file.
    pub(crate) fn keep_wav_in(dir: &Path, audio: &AudioBuffer, name: impl Fn(u32) -> String) -> Result<(String, Option<(u64, u64)>)> {
        let wav = try_encode_wav(audio, WavFormat::Pcm24).map_err(unmade)?;
        Self::keep_bytes_in(dir, &wav, name).map(|path| (path, crate::bytes_print(&wav)))
    }

    /// [`Session::keep_wav`] in `format`, with a cue point at each of `markers` (frames) in the
    /// file. Audio the encoder makes nothing of is an error, and no file.
    pub(crate) fn keep_marked_wav(
        &self,
        audio: &AudioBuffer,
        markers: &[usize],
        format: WavFormat,
        name: impl Fn(u32) -> String,
    ) -> Result<(String, Option<(u64, u64)>)> {
        let dir = self.output_dir()?;
        let wav = mark_wav(try_encode_wav(audio, format).map_err(unmade)?, markers).map_err(unmade)?;
        Self::keep_bytes_in(&dir, &wav, name).map(|path| (path, crate::bytes_print(&wav)))
    }

    /// Writes `bytes` as a new file in the folder `dir`, as [`Session::keep_wav`] does.
    fn keep_bytes_in(dir: &Path, bytes: &[u8], name: impl Fn(u32) -> String) -> Result<String> {
        let io = |at: &Path, e: std::io::Error| Error::Io(format!("{}: {e}", at.display()));
        std::fs::create_dir_all(dir).map_err(|e| io(dir, e))?;
        // Made new, never opened over a file another session made under the same name meanwhile:
        // then the next free name is taken, and only a file made here is ever removed.
        let mut made = Err(Error::Io(format!("{}: no free file name", dir.display())));
        for file in (1..=MAX_TAKES).map(|n| dir.join(name(n))) {
            match std::fs::OpenOptions::new().write(true).create_new(true).open(&file) {
                Ok(out) => {
                    made = Ok((file, out));
                    break;
                }
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
                Err(e) => {
                    made = Err(io(&file, e));
                    break;
                }
            }
        }
        let (file, mut out) = made?;
        let written = file.to_str().ok_or_else(|| std::io::Error::other("the path is not valid Unicode")).and_then(|path| {
            out.write_all(bytes)?;
            out.flush()?;
            Ok(path.to_string())
        });
        drop(out);
        // A full disk leaves no half-written file behind.
        if written.is_err() {
            let _ = std::fs::remove_file(&file);
        }
        written.map_err(|e| io(&file, e))
    }

    /// The first of `name(1)`, `name(2)`… in `dir` that is not there yet.
    fn free_file(dir: &Path, name: impl Fn(u32) -> String) -> Result<PathBuf> {
        (1..=MAX_TAKES).map(|n| dir.join(name(n))).find(|f| is_free(f)).ok_or_else(|| Error::Io(format!("{}: no free file name", dir.display())))
    }

    /// A take to capture into ([`TakeFile`]): an unfinished one in the recordings folder, made
    /// when the input runs. This is where it is held to write roots: once begun, a take is kept.
    pub fn take_file(&self) -> Result<TakeFile> {
        let (dir, grants) = (self.recordings_dir()?, self.recording_grants().cloned());
        crate::granted(grants.as_ref(), &dir, Access::Write)?;
        let longest = longest_take_secs(self.with_renderer(|r| r.sample_rate()));
        let mut file = TakeFile::new(Self::free_file(&dir, |n| format!("Unfinished take {n}.wav"))?, longest);
        file.grants = grants;
        Ok(file)
    }
}

#[cfg(test)]
mod tests {
    use loopcraft_audiofile::encode_wav;
    use loopcraft_project::{ClipSource, PluginKind};

    use super::*;

    /// A session whose project is "saved" in its own temporary folder.
    fn session(name: &str) -> (Session, PathBuf) {
        let dir = std::env::temp_dir().join(format!("loopcraft-recording-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        (Session { path: Some(dir.join("song.loopproj").to_str().unwrap().to_string()), ..Session::default() }, dir)
    }

    fn sine(frames: usize) -> AudioBuffer {
        let wave = |phase: f32| (0..frames).map(|i| (i as f32 * 0.05 + phase).sin() * 0.5).collect();
        AudioBuffer { sample_rate: 48000, channels: vec![wave(0.0), wave(1.0)] }
    }

    #[test]
    fn a_take_file_is_written_as_it_comes_read_back_whole_and_goes_when_let_go() {
        let (s, dir) = session("takefile");
        let mut file = s.take_file().unwrap();
        let path = file.path().to_path_buf();
        assert!(path.ends_with("Unfinished take 1.wav") && !path.exists(), "nothing on disk before the input runs");
        file.begin(2, 48000);
        let played: Vec<f32> = (0..2000).map(|i| (i as f32 * 0.01).sin() * 0.5).collect();
        for block in played.chunks(300) {
            file.write(block);
        }
        let audio = file.read().unwrap();
        assert_eq!((audio.sample_rate, audio.frames(), file.trouble()), (48000, 1000, None));
        assert!(audio.channels[0].iter().zip(played.iter().step_by(2)).all(|(a, b)| a == b) && audio.channels[1][999] == played[1999]);
        // Any reader reads it as the WAV it is.
        let decoded = loopcraft_audiofile::decode(std::fs::read(&path).unwrap(), Some("wav")).unwrap();
        assert_eq!(decoded.channels, audio.channels);
        drop(file);
        assert!(!path.exists(), "let go, it leaves nothing behind");

        // At its longest it stops, keeps what came before and says so; kept, it stays.
        let mut full = TakeFile::new(dir.join("full.wav"), 0.01);
        full.begin(1, 1000);
        full.write(&[0.25; 30]);
        assert!(full.frames() == 10 && full.trouble().unwrap().contains("longest"));
        assert_eq!(full.read().unwrap().channels, [vec![0.25; 10]]);
        // What was captured while the song stood still is not read back, nor past the end.
        let mut cut = TakeFile::new(dir.join("cut.wav"), 1.0);
        cut.begin(2, 48000);
        cut.write(&(0..20).map(|n| (n / 2) as f32).collect::<Vec<_>>());
        [2..4, 7..8, 9..99].into_iter().for_each(|gap| cut.leave_out(gap, 0));
        assert_eq!(cut.read().unwrap().channels, vec![vec![0.0, 1.0, 4.0, 5.0, 6.0, 8.0]; 2]);
        // Where the song played with no input there is silence, no more of it than the longest take.
        let mut late = TakeFile::new(dir.join("late.wav"), 0.01);
        late.begin(2, 1000);
        late.write(&[1.0, 1.0, 2.0, 2.0, 3.0, 3.0]);
        [(0..0, 2), (1..2, 1), (3..3, 1)].into_iter().for_each(|(gap, silence)| late.leave_out(gap, silence));
        assert_eq!(late.read().unwrap().channels, vec![vec![0.0, 0.0, 1.0, 0.0, 3.0, 0.0]; 2]);
        late.leave_out(3..3, u64::MAX);
        assert_eq!(late.read().unwrap().frames(), 12);
        let kept = full.keep();
        assert!(Path::new(&kept).exists());
        // A file that cannot be made (its folder is a file): no crash, nothing written, and why.
        let mut nowhere = TakeFile::new(PathBuf::from(&kept).join("take.wav"), 60.0);
        nowhere.begin(1, 1000);
        nowhere.write(&[0.5; 10]);
        assert!(nowhere.frames() == 0 && nowhere.trouble().is_some() && nowhere.read().unwrap().frames() == 0);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_punch_keeps_what_an_input_back_after_the_output_captured_in_it() {
        let (mut s, dir) = session("late-input");
        // At 120 BPM a beat is half a second. The song plays for one, the input is there from the second.
        let mut file = s.take_file().unwrap();
        file.begin(1, 48000);
        file.write(&(0..24000).map(|n| if n == 12000 { 0.9 } else { 0.0 }).collect::<Vec<_>>());
        file.leave_out(0..0, 24000);
        let audio = file.read().unwrap();
        s.execute("transport.tempo", &json!({"bpm": 120})).unwrap();
        s.commit_take(audio, 0, &Take { punch: Some((96, 192)), ..Take::default() }).unwrap();
        assert_eq!(s.project.clips.last().unwrap().start, 96);
        let kept = s.sample(&s.project.channels.last().unwrap().plugin.sample).unwrap();
        assert_eq!((kept.frames(), kept.channels[0].iter().position(|s| *s > 0.5)), (24000, Some(12000)));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_take_is_never_kept_longer_than_a_file_is_read_back() {
        let minutes = |minutes: usize, rate: u32| minutes * 60 * rate as usize;
        assert_eq!(kept_rate(minutes(1, 44100), 44100, 96000), 96000, "what fits is kept at the output's rate");
        assert_eq!(kept_rate(minutes(1, 44100), 44100, 0), 44100);
        // The output went from 48 kHz to a higher rate during the take, its input at any rate.
        for (from, wanted) in [(48000, 96000), (44100, 96000), (96000, 96000), (48000, 192000), (192000, 192000)] {
            let frames = (longest_take_secs(48000.0) * f64::from(from)) as usize;
            let rate = kept_rate(frames, from, wanted);
            let kept = frames as u64 * u64::from(rate) / u64::from(from);
            assert!(rate >= 48000 && kept <= loopcraft_audiofile::MAX_FRAMES as u64, "{from} Hz for {wanted}: {rate}");
        }
    }

    #[test]
    fn a_take_becomes_a_file_a_channel_and_a_clip_in_one_undo_step() {
        let (mut s, dir) = session("take");
        s.execute("playlist.addClip", &json!({"track": 0, "start": 0})).unwrap();
        let (channels, clips) = (s.project.channels.len(), s.project.clips.len());
        let mut audio = sine(48000);
        audio.channels[0][10] = f32::NAN;
        audio.channels[1][10] = 2.0;

        let out = s.commit_take(audio.clone(), 384, &Take::default()).unwrap();
        let ch = s.project.channels.last().unwrap();
        assert_eq!((s.project.channels.len(), ch.name.as_str(), ch.plugin.kind), (channels + 1, "Take 1", PluginKind::Sampler));
        assert_eq!(ch.plugin.get(sampler::ONE_SHOT), 0.0);
        assert_eq!(out["path"], ch.plugin.sample.as_str());
        let clip = s.project.clips.last().unwrap();
        let second = (1.0 / loopcraft_audio::ticks_to_secs(&s.project, 1)).ceil() as u32;
        assert_eq!((clip.track, clip.start, clip.len), (1, 384, second), "on the first track with no clips, one second long");
        assert_eq!(clip.source, ClipSource::Audio { channel: ch.id });

        // The file holds the take, with the unplayable samples made safe.
        let file = dir.join("recordings").join("Take 1.wav");
        assert_eq!(file.to_str().unwrap(), ch.plugin.sample);
        let disk = loopcraft_audiofile::decode(std::fs::read(&file).unwrap(), Some("wav")).unwrap();
        assert_eq!((disk.sample_rate, disk.channels.len(), disk.frames()), (48000, 2, 48000));
        audio.channels[0][10] = 0.0;
        audio.channels[1][10] = 1.0;
        for (a, b) in disk.channels.iter().flatten().zip(audio.channels.iter().flatten()) {
            assert!((a - b).abs() < 1e-6, "{a} != {b}");
        }
        assert_eq!(s.sample(&ch.plugin.sample).unwrap().channels, audio.channels);

        s.execute("edit.undo", &json!({})).unwrap();
        assert_eq!((s.project.channels.len(), s.project.clips.len()), (channels, clips), "one undo removes the channel and the clip");
        assert!(file.exists(), "undo keeps the recording");
        assert_eq!(s.commit_take(sine(100), 0, &Take::default()).unwrap()["path"], dir.join("recordings").join("Take 2.wav").to_str().unwrap());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_take_is_written_in_the_chosen_format_and_float_keeps_its_peaks() {
        let (mut s, dir) = session("bits");
        // The format (1 PCM, 3 float) and the bits of a WAV file's `fmt ` chunk; an extensible
        // one (0xFFFE) names its format at the head of its sub-format.
        let header = |out: &Value| {
            let wav = std::fs::read(out["path"].as_str().unwrap()).unwrap();
            let at = wav.windows(4).position(|id| id == b"fmt ").unwrap() + 8;
            let word = |at: usize| u16::from_le_bytes([wav[at], wav[at + 1]]);
            let (tag, bits) = (if word(at) == 0xFFFE { word(at + 24) } else { word(at) }, word(at + 14));
            (tag, bits, wav)
        };
        let loud = || {
            let mut audio = sine(4800);
            audio.channels[0][100] = 1.5;
            audio.channels[1][100] = f32::NAN;
            audio
        };
        let (tag, bits, _) = header(&s.commit_take(loud(), 0, &Take::default()).unwrap());
        assert_eq!((tag, bits), (1, 24), "24-bit PCM, as before");

        s.execute("options.set", &json!({"record_bits": 32})).unwrap();
        let (tag, bits, wav) = header(&s.commit_take(loud(), 0, &Take::default()).unwrap());
        assert_eq!((tag, bits), (3, 32));
        let disk = loopcraft_audiofile::decode(wav, Some("wav")).unwrap();
        assert!((disk.peak() - 1.5).abs() < 1e-6 && disk.channels[1][100] == 0.0, "the peak above full scale is kept; NaN is silence");

        s.execute("options.set", &json!({"record_bits": 16})).unwrap();
        let (tag, bits, wav) = header(&s.commit_take(loud(), 0, &Take::default()).unwrap());
        assert_eq!((tag, bits), (1, 16));
        assert!(loopcraft_audiofile::decode(wav, Some("wav")).unwrap().peak() <= 1.0, "PCM clips at full scale");

        // Any other depth is refused and changes nothing.
        assert!(s.execute("options.set", &json!({"record_bits": 20})).is_err());
        assert_eq!(s.prefs().record_bits, 16);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn an_empty_take_is_an_error_and_changes_nothing() {
        let (mut s, dir) = session("empty");
        let before = s.project.clone();
        for empty in
            [AudioBuffer::default(), AudioBuffer { sample_rate: 48000, channels: vec![Vec::new()] }, AudioBuffer { sample_rate: 0, channels: vec![vec![0.1]] }]
        {
            assert!(s.commit_take(empty, 0, &Take::default()).is_err());
        }
        assert!(std::sync::Arc::ptr_eq(&before, &s.project) && !s.can_undo() && !dir.exists());
    }

    #[test]
    fn a_file_is_placed_as_a_take_and_the_option_toggles() {
        let (mut s, dir) = session("import");
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("vocal.wav");
        std::fs::write(&file, encode_wav(&sine(4800), WavFormat::Pcm24)).unwrap();
        let (path, channels) = (file.to_str().unwrap(), s.project.channels.len());

        let out = s.execute("record.import", &json!({"path": path, "tick": 96, "track": 3})).unwrap();
        let (ch, clip) = (s.project.channels.last().unwrap(), s.project.clips.last().unwrap());
        assert_eq!((ch.name.as_str(), ch.plugin.sample.as_str(), clip.track, clip.start), ("vocal", path, 3, 96));
        assert_eq!(out["channel"], channels);
        s.execute("edit.undo", &json!({})).unwrap();
        assert!(s.project.channels.len() == channels && s.project.clips.is_empty());
        // A take that is given no track passes over a locked one, and one named is turned away.
        s.execute("playlist.track", &json!({"track": 0, "locked": true})).unwrap();
        assert_eq!(s.execute("record.import", &json!({"path": path})).unwrap()["track"], 1);
        s.execute("edit.undo", &json!({})).unwrap();
        assert!(s.execute("record.import", &json!({"path": path, "track": 0})).unwrap_err().to_string().contains("locked to its content"));
        s.execute("edit.undo", &json!({})).unwrap();
        assert!(s.project.channels.len() == channels && s.project.clips.is_empty() && !s.project.tracks[0].locked);

        std::fs::write(dir.join("noise.wav"), b"not audio").unwrap();
        // (Channels the stereo file does not have would play silence.)
        let unheard = [json!({"path": path, "channel": 2, "channels": 1}), json!({"path": path, "channel": 1}), json!({"path": path, "channels": 3})];
        for bad in [json!({}), json!({"path": dir.join("missing.wav")}), json!({"path": dir.join("noise.wav")}), json!({"path": path, "track": 9999})]
            .into_iter()
            .chain(unheard)
        {
            assert!(s.execute("record.import", &bad).is_err(), "{bad}");
            assert_eq!(s.project.channels.len(), channels, "a failed import leaves the project alone");
        }
        s.execute("record.import", &json!({"path": path, "channel": 1, "channels": 1})).unwrap();
        assert_eq!(s.project.channels.last().unwrap().plugin.part, Some((1, 1)), "a channel it has plays");

        assert!(!s.record_audio);
        assert_eq!(s.execute("options.recordAudio", &json!({})).unwrap()["on"], true);
        assert_eq!(s.inspect()["options"]["record_audio"], true);
        assert_eq!(s.execute("options.recordAudio", &json!({"on": false})).unwrap()["on"], false);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn an_unarmed_take_keeps_its_route_on_a_linked_free_track() {
        let (mut s, dir) = session("linked-free");
        let track = free_track(&s.project);
        s.execute("mixer.set", &json!({"insert": 3, "muted": true})).unwrap();
        s.execute("playlist.track", &json!({"track": track, "insert": 3})).unwrap();
        let take = s.commit_take(sine(4800), 0, &Take::default()).unwrap();
        assert_eq!(take["track"], track);
        assert_eq!(s.project.channels[take["channel"].as_u64().unwrap() as usize].insert, 0);
        let drop = s.execute("record.import", &json!({"path": take["path"], "track": track})).unwrap();
        assert_eq!(s.project.channels[drop["channel"].as_u64().unwrap() as usize].insert, 3);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn audio_placed_on_a_linked_track_plays_into_its_mixer_track() {
        let (mut s, dir) = session("linked");
        std::fs::create_dir_all(&dir).unwrap();
        let wav = |name: &str, frames: usize| {
            let file = dir.join(name);
            std::fs::write(&file, encode_wav(&sine(frames), WavFormat::Pcm24)).unwrap();
            file.to_str().unwrap().to_string()
        };
        let (kick, vocal) = (wav("kick.wav", 4800), wav("vocal.wav", 9600));
        let insert_of = |s: &Session, out: &Value| s.project.channels[out["channel"].as_u64().unwrap() as usize].insert;
        s.execute("mixer.set", &json!({"insert": 3, "name": "Vox"})).unwrap();
        s.execute("playlist.track", &json!({"track": 2, "insert": 3})).unwrap();
        let first = s.execute("record.import", &json!({"path": kick, "track": 2})).unwrap();
        let second = s.execute("record.import", &json!({"path": vocal, "track": 2, "tick": 384})).unwrap();
        assert_eq!((insert_of(&s, &first), insert_of(&s, &second)), (3, 3));
        // An unlinked track places as it did; a given insert, or null, wins over the link.
        let plain = s.execute("record.import", &json!({"path": kick, "track": 1})).unwrap();
        assert_eq!(insert_of(&s, &plain), 0);
        let given = s.execute("record.import", &json!({"path": kick, "track": 2, "insert": 5})).unwrap();
        let own = s.execute("record.import", &json!({"path": kick, "track": 2, "insert": null})).unwrap();
        assert_eq!((insert_of(&s, &given), insert_of(&s, &own)), (5, 0));

        // The link follows its mixer track when it moves, and is kept with the project.
        s.execute("mixer.moveInsert", &json!({"insert": 3, "to": 6})).unwrap();
        assert_eq!((s.project.tracks[2].insert, insert_of(&s, &first), insert_of(&s, &second)), (Some(6), 6, 6));
        let saved = dir.join("linked.loopproj");
        s.execute("file.save", &json!({"path": saved.to_str().unwrap()})).unwrap();
        let mut s = Session::default();
        s.execute("file.open", &json!({"path": saved.to_str().unwrap()})).unwrap();
        assert_eq!((s.project.tracks[2].insert, s.project.tracks[1].insert), (Some(6), None));
        let third = s.execute("record.import", &json!({"path": vocal, "track": 2})).unwrap();
        assert_eq!((insert_of(&s, &third), s.project.mixer[6].name.as_str()), (6, "Vox"));
        // Unlinked, or with its mixer track deleted, the track places as any other.
        s.execute("playlist.track", &json!({"track": 2, "insert": null})).unwrap();
        assert_eq!(s.project.tracks[2].insert, None);
        s.execute("playlist.track", &json!({"track": 2, "insert": 6})).unwrap();
        s.execute("mixer.removeInsert", &json!({"insert": 6})).unwrap();
        assert_eq!(s.project.tracks[2].insert, None);
        let before = s.project.clone();
        for bad in [json!({"track": 2, "insert": 9999}), json!({"track": 2, "insert": -1}), json!({"track": 2, "insert": "x"})] {
            assert!(s.execute("playlist.track", &bad).is_err(), "{bad}");
        }
        assert_eq!(*s.project, *before);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// Windows that quit together all write their files at once, into one folder.
    #[test]
    fn files_written_at_the_same_time_never_share_a_name() {
        let dir = std::env::temp_dir().join(format!("loopcraft-same-time-{}", std::process::id()));
        let start = std::sync::Barrier::new(8);
        let write = &|window: u8| {
            start.wait();
            let write = |_| Session::keep_bytes_in(&dir, &[window; 4096], |n| format!("pad edit {n}.wav")).unwrap();
            (window, (0..50).map(write).collect::<Vec<_>>())
        };
        let written: Vec<_> = std::thread::scope(|s| {
            let windows: Vec<_> = (0..8).map(|window| s.spawn(move || write(window))).collect();
            windows.into_iter().map(|window| window.join().unwrap()).collect()
        });
        for (window, paths) in &written {
            assert!(paths.iter().all(|path| std::fs::read(path).unwrap() == [*window; 4096]), "window {window} has its own audio");
        }
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 400);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn an_unsaved_project_records_into_the_user_data_folder() {
        assert!(Session::default().recordings_dir().unwrap().ends_with("recordings"));
    }

    /// A session at 120 BPM (250 frames a tick at 48 kHz), and silence with a click at `at`.
    fn timed(name: &str) -> (Session, PathBuf) {
        let (mut s, dir) = session(name);
        s.execute("transport.tempo", &json!({"bpm": 120})).unwrap();
        (s, dir)
    }

    fn click(frames: usize, at: usize) -> AudioBuffer {
        let mut channel = vec![0.0; frames];
        channel[at] = 0.9;
        AudioBuffer { sample_rate: 48000, channels: vec![channel] }
    }

    /// The frame the last take's click is at, and the tick its clip starts at.
    fn landed(s: &Session) -> (Option<usize>, u32) {
        let (ch, clip) = (s.project.channels.last().unwrap(), s.project.clips.last().unwrap());
        (s.sample(&ch.plugin.sample).unwrap().channels[0].iter().position(|x| *x != 0.0), clip.start)
    }

    #[test]
    fn a_take_is_moved_earlier_by_its_compensation_to_the_sample() {
        let (mut s, dir) = timed("latency");
        // Capture began at the first beat; the second beat (24000 frames on) was played to what
        // was heard 480 frames late and came in 256 frames later again.
        let (beat, late) = (96 * 250, 480 + 256);
        s.commit_take(click(48000, beat + late), 96, &Take::default()).unwrap();
        assert_eq!(landed(&s), (Some(beat + late), 96), "uncompensated, it is late by exactly the round trip");
        let out = s.commit_take(click(48000, beat + late), 96, &Take { compensation: late as i64, ..Take::default() }).unwrap();
        assert_eq!((landed(&s), &out["compensation"]), ((Some(beat), 96), &json!(late)), "compensated, it is on the beat");
        assert_eq!(s.sample(out["path"].as_str().unwrap()).unwrap().frames(), 48000 - late);
        // A take from the very start of the song is trimmed where it stands, never moved before it.
        s.commit_take(click(48000, beat + late), 0, &Take { compensation: late as i64, ..Take::default() }).unwrap();
        assert_eq!(landed(&s), (Some(beat), 0));
        // An offset the other way puts silence before it (no more than a second, whatever is asked).
        s.commit_take(click(48000, beat), 96, &Take { compensation: -100, ..Take::default() }).unwrap();
        assert_eq!(landed(&s), (Some(beat + 100), 96));
        s.commit_take(click(48000, beat), 96, &Take { compensation: i64::MIN, ..Take::default() }).unwrap();
        assert_eq!(landed(&s), (Some(beat + 48000), 96));
        // A take the latency swallows whole is an error, and nothing is written for it.
        let (channels, files) = (s.project.channels.len(), std::fs::read_dir(dir.join("recordings")).unwrap().count());
        for all in [48000, 48001, i64::MAX] {
            let gone = s.commit_take(click(48000, beat), 96, &Take { compensation: all, ..Take::default() }).unwrap_err();
            assert!(gone.to_string().contains("shorter than the latency"), "{gone}");
        }
        assert_eq!((s.project.channels.len(), std::fs::read_dir(dir.join("recordings")).unwrap().count()), (channels, files));

        // Another rate than the output's: compensated in its own frames, then kept at the output's.
        let mut heard = click(44100, 22050 + 441);
        heard.sample_rate = 44100;
        let out = s.commit_take(heard, 0, &Take { compensation: 441, rate: 48000, ..Take::default() }).unwrap();
        let kept = s.sample(out["path"].as_str().unwrap()).unwrap().clone();
        let loudest = kept.channels[0].iter().enumerate().max_by(|a, b| a.1.abs().total_cmp(&b.1.abs())).unwrap().0;
        assert_eq!((kept.sample_rate, kept.frames(), loudest), (48000, (44100 - 441) * 160 / 147, 24000));
        let disk = loopcraft_audiofile::decode(std::fs::read(out["path"].as_str().unwrap()).unwrap(), Some("wav")).unwrap();
        assert_eq!((disk.sample_rate, disk.frames()), (48000, kept.frames()));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// A take whose every frame says which frame it is.
    fn counted(frames: usize) -> AudioBuffer {
        AudioBuffer { sample_rate: 48000, channels: vec![(0..frames).map(|n| n as f32 / 1e6).collect()] }
    }

    /// Each clip from `from` on: its start, whether it is muted, its length in frames and the frame of the take it begins with.
    fn takes(s: &Session, from: usize) -> Vec<(u32, bool, usize, usize)> {
        let of = |clip: &loopcraft_project::Clip| {
            let ClipSource::Audio { channel } = clip.source else { panic!("not audio") };
            let kept = s.sample(&s.project.channels.iter().find(|ch| ch.id == channel).unwrap().plugin.sample).unwrap();
            (clip.start, clip.muted, kept.frames(), (kept.channels[0][0] * 1e6).round() as usize)
        };
        s.project.clips[from..].iter().map(of).collect()
    }

    #[test]
    fn the_takes_of_a_clip_are_only_those_over_it_on_its_track() {
        let (mut s, dir) = timed("comp");
        // Three passes of a two-beat loop, cut through the whole stack at the second beat.
        s.commit_take(counted(48000 * 3 + 100), 0, &Take { lap: Some((0, 192)), stack: true, ..Take::default() }).unwrap();
        s.execute("playlist.split", &json!({"clips": [0], "tick": 96})).unwrap();
        // A clip on another track grouped with them: not a take of any of them.
        let elsewhere = loopcraft_project::Clip { track: 1, group: 0, ..s.project.clips[0].clone() };
        s.edit().clips.push(elsewhere);
        s.execute("playlist.group", &json!({"clips": [0, 6]})).unwrap();
        let group = s.project.clips[0].group;
        let other = s.project.clips[6].clone();
        assert!(group != 0 && other.group == group && s.project.clips[..6].iter().all(|c| c.group == group && c.track == 0));
        let half = |s: &Session, first: bool| -> Vec<(usize, bool)> {
            let on = |c: &loopcraft_project::Clip| c.track == 0 && (c.start < 96) == first;
            s.project.clips.iter().enumerate().filter(|(_, c)| on(c)).map(|(i, c)| (i, c.muted)).collect()
        };
        let (first, second) = (half(&s, true), half(&s, false));
        assert_eq!((first.len(), second.len()), (3, 3), "the cut goes through the whole stack");

        // Choosing a take of the first half leaves the second half and the other track as they were.
        s.execute("playlist.useTake", &json!({"clip": first[0].0})).unwrap();
        assert_eq!(half(&s, true).iter().filter(|(_, muted)| !muted).count(), 1);
        assert_eq!(half(&s, false), second);
        assert_eq!(s.project.clips.last(), Some(&other));
        // Deleting its other takes deletes only those.
        let kept = half(&s, true).iter().find(|(_, muted)| !muted).unwrap().0;
        let out = s.execute("playlist.deleteOtherTakes", &json!({"clip": kept})).unwrap();
        let first = half(&s, true);
        assert_eq!((first.len(), first[0].0, first[0].1), (1, out["clip"].as_u64().unwrap() as usize, false));
        assert_eq!(s.project.clips[first[0].0].group, 0);
        assert_eq!(half(&s, false).iter().map(|(_, muted)| *muted).collect::<Vec<_>>(), second.iter().map(|(_, muted)| *muted).collect::<Vec<_>>());
        assert_eq!(s.project.clips.last(), Some(&other));
        // A grouped clip with no take over it is not one of several takes.
        let alone = s.project.clips.len() - 1;
        assert!(s.execute("playlist.useTake", &json!({"clip": alone})).unwrap_err().to_string().contains("not one of several takes"));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_punched_take_keeps_only_the_region_and_a_looped_one_is_a_take_per_pass() {
        let (mut s, dir) = timed("punch");
        // Three seconds from the start of the song, punched between the second and the third beat.
        let punch = Take { punch: Some((96, 192)), ..Take::default() };
        s.commit_take(counted(144_000), 0, &punch).unwrap();
        assert_eq!(takes(&s, 0), [(96, false, 24000, 24000)]);
        // Begun inside the region, it starts where it began; begun past it, nothing is kept.
        s.commit_take(counted(144_000), 144, &punch).unwrap();
        assert_eq!(takes(&s, 1), [(144, false, 12000, 0)]);
        let none = s.commit_take(counted(144_000), 192, &punch).unwrap_err();
        assert!(none.to_string().contains("punch region") && s.project.clips.len() == 2, "{none}");

        // Round a loop of two beats, begun a beat before it: the way in and the first pass, two
        // whole passes, and a moment after the last wrap that is no take.
        let lap = Take { lap: Some((96, 288)), stack: true, ..Take::default() };
        let (steps, channels) = (s.history().0.len(), s.project.channels.len());
        let out = s.commit_take(counted(72000 + 48000 + 48000 + 1000), 0, &lap).unwrap();
        assert_eq!(takes(&s, 2), [(0, true, 72000, 0), (96, true, 48000, 72000), (96, false, 48000, 120_000)]);
        assert_eq!(out["takes"], json!([2, 3, 4]));
        let group = s.project.clips[2].group;
        assert!(group != 0 && s.project.clips[2..].iter().all(|clip| clip.group == group && clip.track == s.project.clips[2].track));
        assert_eq!(s.history().0.len(), steps + 1, "the passes are one undo step");
        s.execute("edit.undo", &json!({})).unwrap();
        assert_eq!((s.project.clips.len(), s.project.channels.len()), (2, channels));
        s.execute("edit.redo", &json!({})).unwrap();

        // Any of them can be the one that plays; the others can go, and it is a clip like any other again.
        assert!(s.execute("playlist.useTake", &json!({"clip": 0})).unwrap_err().to_string().contains("not one of several takes"));
        assert!(s.execute("playlist.useTake", &json!({"clip": 99})).is_err() && s.execute("playlist.useTake", &json!({})).is_err());
        // (The one that plays takes the last place: the playlist draws it over the others.)
        assert_eq!(s.execute("playlist.useTake", &json!({"clip": 3})).unwrap()["clip"], 4);
        assert_eq!(takes(&s, 2), [(96, true, 48000, 120_000), (0, true, 72000, 0), (96, false, 48000, 72000)]);
        // The take after the one that plays, round to the first, and back to the one before.
        s.execute("playlist.useTake", &json!({"clip": 2, "step": 1})).unwrap();
        assert_eq!(takes(&s, 2), [(0, true, 72000, 0), (96, true, 48000, 72000), (96, false, 48000, 120_000)]);
        s.execute("playlist.useTake", &json!({"clip": 2, "step": 1})).unwrap();
        assert_eq!(takes(&s, 2), [(96, true, 48000, 72000), (96, true, 48000, 120_000), (0, false, 72000, 0)]);
        s.execute("playlist.useTake", &json!({"clip": 2, "step": -1})).unwrap();
        assert_eq!(takes(&s, 2).last(), Some(&(96, false, 48000, 120_000)));
        s.execute("playlist.useTake", &json!({"clip": 2, "step": -1})).unwrap();
        assert_eq!(takes(&s, 2).last(), Some(&(96, false, 48000, 72000)));
        assert_eq!(s.execute("playlist.deleteOtherTakes", &json!({"clip": 4})).unwrap()["clip"], 2);
        assert_eq!(takes(&s, 2), [(96, false, 48000, 72000)]);
        assert_eq!(s.project.clips[2].group, 0);

        // Loop recording off keeps the first pass alone; punched to the loop, that is the loop.
        s.commit_take(counted(200_000), 0, &Take { stack: false, ..lap }).unwrap();
        assert_eq!(takes(&s, 3), [(0, false, 72000, 0)]);
        s.commit_take(counted(200_000), 0, &Take { punch: lap.lap, ..lap }).unwrap();
        assert_eq!(takes(&s, 4), [(96, true, 48000, 24000), (96, true, 48000, 72000), (96, true, 48000, 120_000), (96, false, 32000, 168_000)]);
        // A loop the take began past, or one of no length, is no loop to the take; a very long
        // take over a very short loop keeps its last passes and ends.
        s.commit_take(counted(1000), 300, &lap).unwrap();
        s.commit_take(counted(1000), 0, &Take { lap: Some((96, 96)), ..lap }).unwrap();
        assert_eq!(takes(&s, 8), [(300, false, 1000, 0), (0, false, 1000, 0)]);
        s.commit_take(counted(48000 * 60), 0, &Take { lap: Some((0, 1)), ..lap }).unwrap();
        assert_eq!(s.project.clips.len(), 10 + MAX_PASSES);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn choosing_a_take_keeps_the_takes_in_order_for_stepping() {
        let (mut s, dir) = timed("take-order");
        let lap = Take { lap: Some((0, 192)), stack: true, ..Take::default() };
        s.commit_take(counted(48000 * 4), 0, &lap).unwrap();
        let order = |s: &Session| -> Vec<(usize, bool)> { takes(s, 0).into_iter().map(|(_, muted, _, frame)| (frame, muted)).collect() };
        let (t1, t2, t3, t4) = (0, 48_000, 96_000, 144_000);
        assert_eq!(order(&s), [(t1, true), (t2, true), (t3, true), (t4, false)]);

        // Choosing take 2 keeps the cyclic order (3 -> 4 -> 1 -> 2) with take 2 playing on top.
        assert_eq!(s.execute("playlist.useTake", &json!({"clip": 1})).unwrap()["clip"], 3);
        assert_eq!(order(&s), [(t3, true), (t4, true), (t1, true), (t2, false)]);

        // Stepping forward cycles 3 -> 4 -> 1 -> 2.
        for expected in [
            [(t4, true), (t1, true), (t2, true), (t3, false)],
            [(t1, true), (t2, true), (t3, true), (t4, false)],
            [(t2, true), (t3, true), (t4, true), (t1, false)],
            [(t3, true), (t4, true), (t1, true), (t2, false)],
        ] {
            s.execute("playlist.useTake", &json!({"clip": 0, "step": 1})).unwrap();
            assert_eq!(order(&s), expected);
        }

        // Choosing the already-playing take leaves the order and playing take unchanged.
        assert_eq!(s.execute("playlist.useTake", &json!({"clip": 3})).unwrap()["clip"], 3);
        assert_eq!(order(&s), [(t3, true), (t4, true), (t1, true), (t2, false)]);

        // Stepping backward cycles 1 -> 4 -> 3 -> 2.
        for expected in [
            [(t2, true), (t3, true), (t4, true), (t1, false)],
            [(t1, true), (t2, true), (t3, true), (t4, false)],
            [(t4, true), (t1, true), (t2, true), (t3, false)],
            [(t3, true), (t4, true), (t1, true), (t2, false)],
        ] {
            s.execute("playlist.useTake", &json!({"clip": 0, "step": -1})).unwrap();
            assert_eq!(order(&s), expected);
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_take_goes_to_the_armed_track_under_its_name_and_into_its_mixer_track() {
        let (mut s, dir) = timed("armed");
        let arm = |s: &mut Session, p: Value| s.execute("playlist.armTrack", &p);
        let steps = s.history().0.len();
        assert_eq!(arm(&mut s, json!({"track": 2})).unwrap()["armed"], 2);
        assert_eq!(s.inspect()["options"]["record_track"], 2);
        assert_eq!(s.history().0.len(), steps, "arming is no change to the project");
        // An unnamed track gives the take the name it shows.
        let out = s.commit_take(sine(4800), 96, &Take::default()).unwrap();
        assert_eq!((out["track"].as_u64(), s.project.channels.last().unwrap().name.as_str()), (Some(2), "Track 3 take 1"));
        // Named, and with what it holds playing into mixer track 3, the next take follows both.
        s.execute("playlist.track", &json!({"track": 2, "name": " Lead/Vox ", "insert": 5})).unwrap();
        let first = s.project.channels.len() - 1;
        s.execute("channel.set", &json!({"channel": first, "insert": 3})).unwrap();
        s.commit_take(sine(4800), 480, &Take::default()).unwrap();
        let (ch, clip) = (s.project.channels.last().unwrap(), s.project.clips.last().unwrap());
        assert_eq!((ch.name.as_str(), ch.insert, clip.track, clip.start), ("Lead_Vox take 1", 3, 2, 480));
        assert!(dir.join("recordings").join("Lead_Vox take 1.wav").exists());
        // Two mixer tracks under one playlist track: neither is the track's, and the take keeps its own.
        s.execute("channel.set", &json!({"channel": first, "insert": 7})).unwrap();
        s.commit_take(sine(4800), 960, &Take::default()).unwrap();
        assert!(![3, 7].contains(&s.project.channels.last().unwrap().insert));

        // One track at a time; the light goes off the way it went on; a locked track cannot be armed.
        assert_eq!(arm(&mut s, json!({"track": 4})).unwrap()["armed"], 4);
        assert_eq!(arm(&mut s, json!({"track": 2, "on": false})).unwrap()["armed"], 4, "another track's light is not this one's");
        assert_eq!(arm(&mut s, json!({})).unwrap()["armed"], Value::Null);
        s.execute("playlist.track", &json!({"track": 5, "locked": true})).unwrap();
        assert!(arm(&mut s, json!({"track": 5})).unwrap_err().to_string().contains("locked") && arm(&mut s, json!({"track": 9999})).is_err());
        // Locked after it was armed, the track is passed over: the take is kept all the same.
        arm(&mut s, json!({"track": 4})).unwrap();
        s.execute("playlist.track", &json!({"track": 4, "locked": true})).unwrap();
        let out = s.commit_take(sine(4800), 0, &Take::default()).unwrap();
        assert!(out["track"] != 4 && s.project.channels.last().unwrap().name.starts_with("Take "));

        // Monitoring is a switch of the session, off until asked for, and the renderer follows it.
        assert!(!s.monitor_input && s.checked("options.monitorInput") == Some(false) && s.checked("options.punch") == Some(false));
        assert_eq!(s.execute("options.monitorInput", &json!({})).unwrap()["on"], true);
        assert_eq!(s.execute("options.punch", &json!({})).unwrap()["on"], true);
        assert!(s.inspect()["options"]["monitor_input"] == true && s.inspect()["options"]["punch"] == true);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// Two sessions recording into one folder may pick the same free name before either take
    /// begins: each still gets a file of its own, and a disk that fills under one does not cut
    /// the other's take, nor does letting it go take the other's file with it.
    #[test]
    fn two_takes_given_one_name_each_keep_a_file_of_their_own() {
        let (s, dir) = session("twotakes");
        let (mut one, mut other) = (s.take_file().unwrap(), s.take_file().unwrap());
        assert_eq!(one.path(), other.path(), "both picked the free name before either began");
        other.begin(1, 48000);
        one.begin(1, 48000);
        assert_ne!(one.path(), other.path());
        let played: Vec<f32> = (0..4800).map(|i| (i as f32 * 0.01).sin() * 0.5).collect();
        other.write(&played);
        other.out.as_mut().unwrap().flush().unwrap();
        one.write(&[0.25; 480]);
        one.out.as_mut().unwrap().flush().unwrap();
        one.fail(&std::io::Error::other("the disk is full"));
        assert_eq!(one.read().unwrap().frames(), 480);
        drop(one);
        assert_eq!(other.read().unwrap().channels[0], played, "the other take is whole");
        let path = other.path().to_path_buf();
        drop(other);
        assert!(!path.exists());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// A take whose own file finds no room on the disk (here, a folder that takes no new file) is
    /// kept in the file it was captured into: the playlist gets its clip, which plays the take,
    /// and the file stays once the capture is let go.
    #[cfg(unix)]
    #[test]
    fn a_take_with_no_room_for_a_file_of_its_own_is_kept_in_the_one_it_was_captured_into() {
        use std::os::unix::fs::PermissionsExt;
        let (mut s, dir) = session("noroom");
        let mut capture = s.take_file().unwrap();
        capture.begin(2, 48000);
        let played = sine(4800);
        let interleaved: Vec<f32> = (0..4800).flat_map(|i| played.channels.iter().map(move |c| c[i])).collect();
        capture.write(&interleaved);
        let audio = capture.read().unwrap();
        let recordings = capture.path().parent().unwrap().to_path_buf();
        std::fs::set_permissions(&recordings, std::fs::Permissions::from_mode(0o555)).unwrap();
        // (Root writes anywhere: then there is nothing to show.)
        let room = std::fs::write(recordings.join("probe"), b"").is_ok();
        let committed = s.commit_captured_take(audio, 0, &Take::default(), &mut capture);
        let at = capture.path().to_str().unwrap().to_string();
        drop(capture);
        std::fs::set_permissions(&recordings, std::fs::Permissions::from_mode(0o755)).unwrap();
        if room {
            std::fs::remove_dir_all(&dir).unwrap();
            return;
        }
        let out = committed.unwrap_or_else(|e| panic!("the take is not placed: {e}"));
        assert_eq!((out["path"].as_str(), s.project.channels.last().unwrap().plugin.sample.as_str()), (Some(at.as_str()), at.as_str()));
        assert!(s.project.clips.len() == 1 && matches!(s.project.clips[0].source, ClipSource::Audio { .. }), "the take has its clip");
        let kept = loopcraft_audiofile::decode(std::fs::read(&at).unwrap(), Some("wav")).unwrap();
        assert_eq!(kept.frames(), played.frames());
        for (kept, played) in kept.channels.iter().zip(&played.channels) {
            assert!(kept.iter().zip(played).all(|(k, p)| (k - p).abs() < 1e-4), "the file plays the take");
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// A recordings folder that takes no new file, as a full disk does; whether it really refuses
    /// one (root writes anywhere: then a test has nothing to show).
    #[cfg(unix)]
    fn refuse_new_files(recordings: &Path, refuse: bool) -> bool {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(recordings, std::fs::Permissions::from_mode(if refuse { 0o555 } else { 0o755 })).unwrap();
        refuse && std::fs::write(recordings.join("probe"), b"").is_err()
    }

    /// A take captured from a mono input that the full disk cut short, kept in two channels (Mono
    /// files off) and so larger than its capture: with no room for a file of its own it is still
    /// kept in the one it was captured into, in one channel, and says the disk cut it short.
    #[cfg(unix)]
    #[test]
    fn a_mono_take_kept_in_two_channels_with_no_room_is_kept_in_its_capture() {
        let (mut s, dir) = session("noroom-mono");
        let mut capture = s.take_file().unwrap();
        capture.begin(1, 48000);
        let played: Vec<f32> = (0..4800).map(|i| (i as f32 * 0.01).sin() * 0.5).collect();
        capture.write(&played);
        capture.out.as_mut().unwrap().flush().unwrap();
        capture.fail(&std::io::Error::other("the disk is full"));
        let audio = capture.read().unwrap();
        let audio = AudioBuffer { sample_rate: audio.sample_rate, channels: vec![audio.channels[0].clone(), audio.channels[0].clone()] };
        let recordings = capture.path().parent().unwrap().to_path_buf();
        let refused = refuse_new_files(&recordings, true);
        let committed = s.commit_captured_take(audio, 0, &Take::default(), &mut capture);
        let at = capture.path().to_path_buf();
        let trouble = capture.trouble().unwrap_or_default().to_string();
        drop(capture);
        refuse_new_files(&recordings, false);
        if refused {
            committed.unwrap_or_else(|e| panic!("the take is not placed: {e}"));
            assert_eq!(s.project.clips.len(), 1, "the take has its clip");
            let kept = loopcraft_audiofile::decode(std::fs::read(&at).unwrap(), Some("wav")).unwrap();
            assert!(
                kept.channels[0].len() == played.len() && kept.channels[0].iter().zip(&played).all(|(k, p)| (k - p).abs() < 1e-4),
                "the file plays the take"
            );
            assert!(trouble.contains("What was recorded before that is kept"), "{trouble}");
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// A take with no room for a file of its own that no track would take (every one locked) is
    /// not written over the file it was captured into: that stays the take as recorded, byte for
    /// byte, though its latency would have cut its head, and the refusal says why.
    #[cfg(unix)]
    #[test]
    fn a_take_no_track_takes_leaves_its_capture_as_recorded_on_a_full_disk() {
        let (mut s, dir) = session("noroom-locked");
        // (A take already there gives its channel the id the next one would get were ids counted.)
        s.commit_take(sine(4800), 0, &Take::default()).unwrap();
        let next = u32::try_from(s.project.channels.len()).unwrap();
        assert!(s.project.clips.iter().any(|c| c.source == ClipSource::Audio { channel: next }), "the case this guards");
        for track in &mut s.edit().tracks {
            track.locked = true;
        }
        let mut capture = s.take_file().unwrap();
        capture.begin(1, 48000);
        capture.write(&(0..4800).map(|i| i as f32 / 4800.0).collect::<Vec<_>>());
        let audio = capture.read().unwrap();
        let raw = std::fs::read(capture.path()).unwrap();
        let recordings = capture.path().parent().unwrap().to_path_buf();
        let refused = refuse_new_files(&recordings, true);
        let committed = s.commit_captured_take(audio, 0, &Take { compensation: 480, ..Take::default() }, &mut capture);
        let (after, handed) = (std::fs::read(capture.path()).unwrap(), capture.handed_over());
        drop(capture);
        refuse_new_files(&recordings, false);
        if refused {
            let Err(Error::Io(e)) = committed else { panic!("not refused for want of disk: {committed:?}") };
            assert!(e.contains("locked"), "{e}");
            assert!(!handed && after == raw, "the capture is the take as recorded");
            assert_eq!(s.project.clips.len(), 1, "nothing is placed");
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// A take a negative recording offset makes longer than its capture, with no room for a file
    /// of its own, is still kept in its capture: the silence the offset put at its head is left
    /// out of the file and the clip starts later instead, so what was played plays where it was.
    #[cfg(unix)]
    #[test]
    fn a_take_a_negative_offset_makes_too_long_for_its_capture_still_plays_where_it_was() {
        let (mut s, dir) = session("noroom-offset");
        let mut capture = s.take_file().unwrap();
        capture.begin(1, 48000);
        let played: Vec<f32> = (0..4800).map(|i| (i + 1) as f32 / 4800.0).collect();
        capture.write(&played);
        let audio = capture.read().unwrap();
        let recordings = capture.path().parent().unwrap().to_path_buf();
        let refused = refuse_new_files(&recordings, true);
        let committed = s.commit_captured_take(audio, 0, &Take { compensation: -12000, ..Take::default() }, &mut capture);
        let at = capture.path().to_path_buf();
        drop(capture);
        refuse_new_files(&recordings, false);
        if refused {
            committed.unwrap_or_else(|e| panic!("the take is not placed: {e}"));
            let clip = s.project.clips.first().expect("the take has its clip").clone();
            let kept = loopcraft_audiofile::decode(std::fs::read(&at).unwrap(), Some("wav")).unwrap();
            // (The clip starts on a tick: up to one before where the take was played, so all of it plays.)
            let heard = song_secs(&s.project, f64::from(clip.start)) * 48000.0;
            let tick = song_secs(&s.project, 1.0) * 48000.0;
            assert!(clip.start > 0 && heard <= 12000.0 && 12000.0 - heard < tick, "the take plays from frame {heard}, not 12000");
            assert!(kept.channels[0] == played, "the file is the take as it was recorded");
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// What the song plays, rendered: its first channel.
    #[cfg(unix)]
    fn rendered(s: &Session) -> Vec<f32> {
        let song = loopcraft_audio::render_span(s.project.clone(), s.bank(), 48000, loopcraft_audio::PlayMode::Song, None, 1.0);
        song.0.channels[0].clone()
    }

    /// The frames of `heard` above and below silence.
    #[cfg(unix)]
    fn signs(heard: &[f32]) -> (usize, usize) {
        (heard.iter().filter(|x| **x > 1e-4).count(), heard.iter().filter(|x| **x < -1e-4).count())
    }

    /// Two passes of a loop that a full disk cut short, with no room for a file of either: the
    /// project plays the file it was captured into, each pass a clip of its own part of it, the
    /// last one playing, so either can be chosen. Each plays all of its pass and nothing of the
    /// other, through its release, at the tempo it was recorded at and at another. Captured at
    /// half the rate it is played at, so the last frame of the first pass is read between two.
    #[cfg(unix)]
    #[test]
    fn loop_passes_with_no_room_for_their_files_play_their_own_parts_of_their_capture() {
        let (mut s, dir) = timed("noroom-passes");
        let lap = (song_secs(&s.project, 384.0) * 24000.0).round() as usize;
        let mut capture = s.take_file().unwrap();
        capture.begin(1, 24000);
        let played: Vec<f32> = (0..2 * lap).map(|i| if i < lap { 0.25 } else { -0.5 }).collect();
        capture.write(&played);
        capture.out.as_mut().unwrap().flush().unwrap();
        capture.fail(&std::io::Error::other("the disk is full"));
        let audio = capture.read().unwrap();
        let recordings = capture.path().parent().unwrap().to_path_buf();
        let refused = refuse_new_files(&recordings, true);
        let take = Take { lap: Some((0, 384)), stack: true, ..Take::default() };
        let committed = s.commit_captured_take(audio, 0, &take, &mut capture);
        let at = capture.path().to_str().unwrap().to_string();
        let trouble = capture.trouble().unwrap_or_default().to_string();
        drop(capture);
        refuse_new_files(&recordings, false);
        if refused {
            let out = committed.unwrap_or_else(|e| panic!("the passes are not placed: {e}"));
            assert!(trouble.contains("What was recorded before that is kept"), "{trouble}");
            assert!(out["notice"].as_str().is_some_and(|n| n.contains(&at)), "{out}");
            let clips = s.project.clips.clone();
            assert_eq!(clips.len(), 2, "a clip for each pass");
            assert!(clips[0].group != 0 && clips[0].group == clips[1].group && clips[0].muted && !clips[1].muted, "one take group, the last pass playing");
            for clip in &clips {
                let ClipSource::Audio { channel } = clip.source else { panic!("not an audio clip") };
                assert_eq!(s.project.channels.iter().find(|c| c.id == channel).unwrap().plugin.sample, at, "played from the capture");
            }
            let all = lap * 9 / 10;
            // Read between two frames through two points and through four.
            for (cubic, bpm) in [(0.0, 120), (0.0, 60), (1.0, 120)] {
                for ch in s.edit().channels.iter_mut().filter(|ch| ch.plugin.sample == at) {
                    ch.plugin.set(sampler::INTERPOLATION, cubic);
                }
                s.execute("transport.tempo", &json!({"bpm": bpm})).unwrap();
                let (up, down) = signs(&rendered(&s));
                assert!(down > all && up == 0, "at {bpm} BPM the second pass plays itself alone: {up} {down}");
                s.execute("playlist.useTake", &json!({"clip": 0})).unwrap();
                let (up, down) = signs(&rendered(&s));
                assert!(up > all && down == 0, "at {bpm} BPM the first pass plays itself alone, its release too: {up} {down}");
                s.execute("playlist.useTake", &json!({"clip": 0})).unwrap();
            }
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// A take with no room for a file of its own plays from its capture the inputs it was recorded
    /// from and no other: any of them, alone (on both sides) or as a pair, and so again once the
    /// project is opened again.
    #[cfg(unix)]
    #[test]
    fn a_take_played_from_its_capture_plays_the_inputs_it_was_recorded_from() {
        // (Each input has a level of its own: the sign each side plays says which input it is.)
        let levels = [0.1f32, -0.2, 0.4];
        for (n, input, sides) in [(0, (1, 1), [-1, -1]), (1, (2, 1), [1, 1]), (2, (1, 2), [-1, 1])] {
            let (mut s, dir) = timed(&format!("noroom-inputs{n}"));
            let mut capture = s.take_file().unwrap();
            capture.begin(3, 48000);
            capture.write(&(0..9600 * 3).map(|i| levels[i % 3]).collect::<Vec<_>>());
            let read = capture.read().unwrap();
            let audio = AudioBuffer { sample_rate: 48000, channels: (0..2).map(|side| read.channels[input.0 + side.min(input.1 - 1)].clone()).collect() };
            let recordings = capture.path().parent().unwrap().to_path_buf();
            let refused = refuse_new_files(&recordings, true);
            let committed = s.commit_captured_take(audio, 0, &Take { input, ..Take::default() }, &mut capture);
            drop(capture);
            refuse_new_files(&recordings, false);
            if refused {
                committed.unwrap_or_else(|e| panic!("the take is not placed: {e}"));
                // Saved and opened again in a session of its own: the capture is read from the disk as the project names it.
                let saved = dir.join("reopened.loopproj");
                s.execute("file.save", &json!({"path": saved.to_str().unwrap()})).unwrap();
                let mut opened = Session::default();
                assert_eq!(opened.execute("file.open", &json!({"path": saved.to_str().unwrap()})).unwrap()["warnings"], json!([]));
                for s in [&s, &opened] {
                    let song = loopcraft_audio::render_span(s.project.clone(), s.bank(), 48000, loopcraft_audio::PlayMode::Song, None, 1.0).0;
                    for (heard, sign) in song.channels.iter().zip(sides) {
                        let (up, down) = signs(heard);
                        let (wanted, other) = if sign > 0 { (up, down) } else { (down, up) };
                        assert!(wanted > 9000 && other == 0, "inputs {input:?}: the other inputs are heard ({up} {down})");
                    }
                }
            }
            std::fs::remove_dir_all(&dir).unwrap();
        }
    }

    /// `capture`, read back, made `frames` frames long, as though it had been recorded for that
    /// long: its header says so, and what follows what was written is silence (sparse: no disk).
    #[cfg(unix)]
    fn lengthen(capture: &mut TakeFile, frames: u64) {
        capture.samples = frames * u64::from(capture.channels);
        let bytes = capture.samples * 4;
        let mut file = std::fs::OpenOptions::new().write(true).open(capture.path()).unwrap();
        file.set_len(WAV_HEAD + bytes).unwrap();
        file.write_all(&float_wav_head(capture.channels, capture.rate, u32::try_from(bytes).unwrap())).unwrap();
    }

    /// A take with no room for a file of its own whose capture is too large to read whole (more
    /// inputs than the take was made of, for a long time) is placed all the same, and plays from the
    /// project opened again in a session of its own: it is decoded as it is read.
    #[cfg(unix)]
    #[test]
    fn a_capture_too_large_to_read_whole_is_placed_and_plays_again_when_opened() {
        let (mut s, dir) = session("noroom-vast");
        let mut capture = s.take_file().unwrap();
        capture.begin(3, 48000);
        capture.write(&[0.5; 4800 * 3]);
        let read = capture.read().unwrap();
        let audio = AudioBuffer { sample_rate: 48000, channels: read.channels[..2].to_vec() };
        // (A frame past the limit, and the header says so.)
        lengthen(&mut capture, crate::MAX_FILE_BYTES / 12 + 1);
        assert!(std::fs::metadata(capture.path()).unwrap().len() > crate::MAX_FILE_BYTES);
        let recordings = capture.path().parent().unwrap().to_path_buf();
        let refused = refuse_new_files(&recordings, true);
        // Its print is taken as it is decoded: any other look at the file would fail.
        crate::tests::PRINTS_FAIL.with(|fails| fails.set(u32::MAX));
        let committed = s.commit_captured_take(audio, 0, &Take::default(), &mut capture);
        crate::tests::PRINTS_FAIL.with(|fails| fails.set(0));
        let handed = capture.handed_over();
        drop(capture);
        refuse_new_files(&recordings, false);
        if refused {
            let path = committed.unwrap_or_else(|e| panic!("the take is not placed: {e}"))["path"].as_str().unwrap().to_string();
            assert!(handed && s.project.clips.len() == 1, "the take is placed");
            let file_print = crate::print_of(std::fs::File::open(&path).unwrap()).ok();
            assert!(file_print.is_some() && s.bank.prints.get(&path).copied() == file_print, "known by the bytes decoded");
            let saved = dir.join("reopened.loopproj");
            s.execute("file.save", &json!({"path": saved.to_str().unwrap()})).unwrap();
            let mut opened = Session::default();
            assert_eq!(opened.execute("file.open", &json!({"path": saved.to_str().unwrap()})).unwrap()["warnings"], json!([]));
            let heard = |s: &Session| loopcraft_audio::render_span(s.project.clone(), s.bank(), 48000, loopcraft_audio::PlayMode::Song, None, 1.0).0;
            let (now, again) = (heard(&s), heard(&opened));
            let loud = |song: &AudioBuffer| song.channels.iter().flatten().filter(|x| x.abs() > 0.1).count();
            assert!(loud(&now) > 4000, "the take plays");
            assert_eq!(loud(&again), loud(&now), "the project opened again plays the take as it did");
            // Another file in its place is read when the project is opened again.
            let revision = s.sample_revision(&path);
            std::fs::write(&path, encode_wav(&AudioBuffer { sample_rate: 48000, channels: vec![vec![0.05; 4800]; 2] }, WavFormat::Pcm16)).unwrap();
            s.execute("file.open", &json!({"path": saved.to_str().unwrap()})).unwrap();
            assert!(s.sample_revision(&path) > revision && loud(&heard(&s)) == 0, "the new file plays");
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// A take with no room for a file of its own, captured at a rate above the one it is kept at
    /// for longer than a file decodes to at its own rate (though within the longest take the
    /// recorder keeps): it is placed, plays for as long as it was played and plays the same from the
    /// project opened again in a session of its own.
    #[cfg(unix)]
    #[test]
    fn a_capture_longer_than_a_file_decodes_to_is_placed_and_plays_again_when_opened() {
        let (mut s, dir) = session("noroom-long");
        let mut capture = s.take_file().unwrap();
        capture.begin(1, 96000);
        capture.write(&[0.5; 9600]);
        let audio = capture.read().unwrap();
        let frames = loopcraft_audiofile::MAX_FRAMES as u64 + 1;
        assert!(frames as f64 / 96000.0 < longest_take_secs(48000.0), "a take the recorder keeps");
        lengthen(&mut capture, frames);
        let recordings = capture.path().parent().unwrap().to_path_buf();
        let refused = refuse_new_files(&recordings, true);
        let committed = s.commit_captured_take(audio, 0, &Take { rate: 48000, ..Take::default() }, &mut capture);
        let handed = capture.handed_over();
        drop(capture);
        refuse_new_files(&recordings, false);
        if refused {
            committed.unwrap_or_else(|e| panic!("the take is not placed: {e}"));
            assert!(handed && s.project.clips.len() == 1, "the take is placed");
            let saved = dir.join("reopened.loopproj");
            s.execute("file.save", &json!({"path": saved.to_str().unwrap()})).unwrap();
            let mut opened = Session::default();
            assert_eq!(opened.execute("file.open", &json!({"path": saved.to_str().unwrap()})).unwrap()["warnings"], json!([]));
            let heard = |s: &Session| loopcraft_audio::render_span(s.project.clone(), s.bank(), 48000, loopcraft_audio::PlayMode::Song, None, 1.0).0;
            let (now, again) = (heard(&s), heard(&opened));
            let loud = |song: &AudioBuffer| song.channels[0].iter().filter(|x| x.abs() > 0.1).count();
            // (A tenth of a second at 48 kHz: neither sped up nor slowed by the rate it was read at.)
            assert!(loud(&now).abs_diff(4800) < 100, "the take plays for as long as it was played: {}", loud(&now));
            assert_eq!(loud(&again), loud(&now), "the project opened again plays the take as it did");
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// A capture is read past the limits of a file a block at a time and brought to a lower rate as
    /// it is read, coming out as it would read whole; only a file with the very header the recorder
    /// writes is read so, and any other (a float WAV whose header says more, the size its own) keeps
    /// the limit.
    #[test]
    fn a_capture_is_read_in_blocks_as_it_would_read_whole_and_no_other_file_is() {
        let dir = std::env::temp_dir().join(format!("loopcraft-blocks-{}", std::process::id()));
        let mut capture = TakeFile::new(dir.join("capture.wav"), 3600.0);
        capture.begin(2, 96000);
        let frames = 3 * READ_BLOCK as usize + 1234;
        let signal: Vec<f32> = (0..frames * 2).map(|n| ((n as f32 * 0.37).sin() * 0.5 + (n % 7) as f32 * 0.05).clamp(-1.0, 1.0)).collect();
        capture.write(&signal);
        let whole = capture.read().unwrap();
        let mut file = std::fs::File::open(capture.path()).unwrap();
        let read = read_capture(&mut file, (2, 96000, frames as u64), frames as u64 / 2).unwrap();
        let wanted = loopcraft_dsp::resample(&whole, 48000);
        assert_eq!((read.sample_rate, read.frames()), (48000, wanted.frames()), "brought to the rate at which it fits");
        let off = read.channels.iter().flatten().zip(wanted.channels.iter().flatten()).map(|(a, b)| (a - b).abs()).fold(0.0, f32::max);
        assert!(off < 1e-5, "it reads as it would whole: {off}");
        let mut file = std::fs::File::open(capture.path()).unwrap();
        assert_eq!(read_capture(&mut file, (2, 96000, frames as u64), frames as u64).unwrap().channels, whole.channels, "at its own rate when it fits");
        // (The same header but for one byte: a format, or a place for the samples, not the recorder's.)
        let mut head = [0u8; WAV_HEAD as usize];
        head.copy_from_slice(&float_wav_head(2, 96000, 4000));
        assert!(capture_format(&head, 1 << 40).is_some_and(|format| format.2 == 500));
        for at in [16, 20, 34, 36] {
            let mut other = head;
            other[at] ^= 1;
            assert!(capture_format(&other, 1 << 40).is_none(), "byte {at} changed");
        }
        drop(capture);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A header that says it is a capture is not trusted for what it reads: a rate or a count of
    /// inputs no recorder writes is refused unread.
    #[cfg(unix)]
    #[test]
    fn a_capture_header_no_recorder_writes_is_refused_unread() {
        let dir = std::env::temp_dir().join(format!("loopcraft-hostile-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("capture.wav");
        let frames: u64 = 536_870_913;
        let mut file = std::fs::File::create(&path).unwrap();
        file.write_all(&float_wav_head(1, 300_000_001, u32::try_from(frames * 4).unwrap())).unwrap();
        file.set_len(WAV_HEAD + frames * 4).unwrap();
        drop(file);
        assert!(read_large_capture(&path).is_none(), "not read as a capture");
        assert!(crate::read_audio(path.to_str().unwrap(), Some("wav")).is_err(), "and too large to read whole");
        let mut head = [0u8; WAV_HEAD as usize];
        head.copy_from_slice(&float_wav_head(CAPTURE_CHANNELS + 1, 48_000, 4000));
        assert!(capture_format(&head, 1 << 40).is_none(), "more inputs than are read");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// A capture at any rate an input device runs at (every one the audio library tries a device at,
    /// and an odd one) is read past a file's limits: its header is taken, and one with more frames
    /// than a file decodes to is brought to a rate at which it has no more, a bounded block at a time.
    #[test]
    fn a_capture_at_any_rate_a_device_runs_at_is_read_past_a_files_limits() {
        // (cpal's `COMMON_SAMPLE_RATES`.)
        let device_rates = [
            5512, 8000, 11025, 12000, 16000, 22050, 24000, 32000, 44100, 48000, 64000, 88200, 96000, 176400, 192000, 352800, 384000, 705600, 768000, 1411200,
            1536000, 2822400, 3072000, 5644800, 6144000, 11289600, 12288000, 22579200, 24576000,
        ];
        let most = loopcraft_audiofile::MAX_FRAMES as u64;
        for rate in device_rates.into_iter().chain([44_101]) {
            for channels in [1, 2, CAPTURE_CHANNELS] {
                let mut head = [0u8; WAV_HEAD as usize];
                head.copy_from_slice(&float_wav_head(channels, rate, 4000));
                assert!(capture_format(&head, 1 << 40).is_some(), "{channels} inputs at {rate} Hz are taken");
                let to = read_rate(most + 1, rate, most).unwrap_or_else(|| panic!("{rate} Hz is not brought down"));
                assert!(to < rate && (most + 1) * u64::from(to) / u64::from(rate) <= most, "{rate} Hz to {to} Hz fits");
                for to in [rate, to] {
                    assert!(read_steps(channels, rate, to).is_some(), "{channels} inputs at {rate} Hz to {to} Hz in a bounded block");
                }
            }
        }
        // A stereo take at 64 kHz past 2 GiB (70 minutes): the reviewer's example.
        let bytes: u64 = 2_150_400_044;
        let mut head = [0u8; WAV_HEAD as usize];
        head.copy_from_slice(&float_wav_head(2, 64_000, u32::try_from(bytes - WAV_HEAD).unwrap()));
        let (channels, rate, frames) = capture_format(&head, bytes).unwrap();
        assert!(bytes > crate::MAX_FILE_BYTES && frames > most, "past both limits");
        let to = read_rate(frames, rate, most).unwrap();
        assert!(frames * u64::from(to) / u64::from(rate) <= most && read_steps(channels, rate, to).is_some(), "read at {to} Hz");
    }

    /// A sample that is no regular file (a pipe no one writes to) is refused before it is opened,
    /// never a project that waits for ever to open.
    #[cfg(unix)]
    #[test]
    fn a_pipe_named_as_a_sample_is_refused_unopened() {
        let dir = std::env::temp_dir().join(format!("loopcraft-pipe-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let pipe = dir.join("sample.wav");
        assert!(std::process::Command::new("mkfifo").arg(&pipe).status().unwrap().success());
        let (tx, rx) = std::sync::mpsc::channel();
        let at = pipe.to_str().unwrap().to_string();
        std::thread::spawn(move || {
            let _ = tx.send(crate::read_audio(&at, Some("wav")).is_err());
        });
        let refused = rx.recv_timeout(std::time::Duration::from_secs(10));
        if refused.is_err() {
            // (Opened for writing, the pipe lets the waiting read go, so the test ends.)
            let _ = std::fs::OpenOptions::new().write(true).open(&pipe);
        }
        std::fs::remove_dir_all(&dir).unwrap();
        assert_eq!(refused, Ok(true), "the pipe is refused at once");
    }

    /// A take on a disk that takes no write at all (no new file, nor a byte of its capture): the
    /// project still plays the capture, which is left as it was, byte for byte.
    #[cfg(unix)]
    #[test]
    fn a_take_on_a_disk_that_takes_no_write_still_plays() {
        use std::os::unix::fs::PermissionsExt;
        let (mut s, dir) = timed("noroom-nowrite");
        let mut capture = s.take_file().unwrap();
        capture.begin(1, 48000);
        capture.write(&[0.5; 9600]);
        let audio = capture.read().unwrap();
        let raw = std::fs::read(capture.path()).unwrap();
        std::fs::set_permissions(capture.path(), std::fs::Permissions::from_mode(0o444)).unwrap();
        let recordings = capture.path().parent().unwrap().to_path_buf();
        let refused = refuse_new_files(&recordings, true) && std::fs::OpenOptions::new().write(true).open(capture.path()).is_err();
        let committed = s.commit_captured_take(audio, 0, &Take { compensation: 480, ..Take::default() }, &mut capture);
        let at = capture.path().to_path_buf();
        drop(capture);
        refuse_new_files(&recordings, false);
        if refused {
            committed.unwrap_or_else(|e| panic!("the take is not placed: {e}"));
            assert_eq!(std::fs::read(&at).unwrap(), raw, "the capture is as it was recorded");
            let (up, down) = signs(&rendered(&s));
            assert!(up > 9000 - 480 - 200 && down == 0, "the take plays, less its latency: {up}");
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// A pass that is nothing once brought to the rate it is kept at is an error, and leaves no
    /// empty file behind as though it were kept.
    #[test]
    fn a_take_with_nothing_left_at_its_kept_rate_is_no_file() {
        let (mut s, dir) = session("emptywav");
        let one = AudioBuffer { sample_rate: 96000, channels: vec![vec![0.5]] };
        assert!(s.commit_take(one, 0, &Take { rate: 48000, ..Take::default() }).is_err());
        assert!(s.project.clips.is_empty());
        assert_eq!(std::fs::read_dir(dir.join("recordings")).map_or(0, Iterator::count), 0, "no file is left");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    fn ticks_secs(s: &Session, ticks: Tick) -> f64 {
        loopcraft_audio::ticks_to_secs(&s.project, ticks)
    }

    /// A take from an input at a lower rate than the output, with no room for a file of its own,
    /// whose WAV at the output's rate is larger than its capture: it is kept in the capture at its
    /// own rate, and plays as long as it was.
    #[cfg(unix)]
    #[test]
    fn a_take_larger_at_the_output_rate_than_its_capture_is_kept_there_at_its_own() {
        let (mut s, dir) = session("noroom-rate");
        let mut capture = s.take_file().unwrap();
        capture.begin(1, 44100);
        let played: Vec<f32> = (0..4410).map(|i| (i as f32 * 0.03).sin() * 0.5 + 0.25).collect();
        capture.write(&played);
        let audio = capture.read().unwrap();
        let recordings = capture.path().parent().unwrap().to_path_buf();
        let refused = refuse_new_files(&recordings, true);
        let committed = s.commit_captured_take(audio, 0, &Take { rate: 96000, ..Take::default() }, &mut capture);
        let at = capture.path().to_path_buf();
        drop(capture);
        refuse_new_files(&recordings, false);
        if refused {
            committed.unwrap_or_else(|e| panic!("the take is not placed: {e}"));
            let clip = s.project.clips.first().expect("the take has its clip").clone();
            let kept = loopcraft_audiofile::decode(std::fs::read(&at).unwrap(), Some("wav")).unwrap();
            assert!(kept.sample_rate == 44100 && kept.frames() == played.len(), "kept at its own rate");
            assert!(kept.channels[0].iter().zip(&played).all(|(k, p)| (k - p).abs() < 1e-3), "the file plays the take");
            assert!((ticks_secs(&s, clip.len) - 0.1).abs() <= ticks_secs(&s, 1), "the clip lasts as long as the take");
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// A take played from its capture is renamed like a take, but never over a file another
    /// session made under that name meanwhile: then it keeps the name it was captured under.
    #[test]
    fn a_take_played_from_its_capture_is_never_renamed_over_another_file() {
        let (s, dir) = session("handover-taken");
        let mut capture = s.take_file().unwrap();
        capture.begin(1, 48000);
        capture.write(&[0.5; 4800]);
        capture.read().unwrap();
        let (captured, to) = (capture.path().to_path_buf(), dir.join("recordings").join("Take 1.wav"));
        let raw = std::fs::read(&captured).unwrap();
        std::fs::write(&to, b"another session's take").unwrap();
        let kept = capture.play_as_recorded(&to).unwrap();
        drop(capture);
        assert_eq!(std::fs::read(&to).unwrap(), b"another session's take");
        assert_eq!((kept.as_path(), std::fs::read(&captured).unwrap()), (captured.as_path(), raw));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// Records a take of `frames` frames, written `block` samples at a time (0: all at once), in a
    /// child process that may write no more than `blocks` of 512 bytes to a file, which stands in
    /// for a disk that fills up; what the child said.
    #[cfg(unix)]
    fn take_cut_short(channels: u16, frames: usize, block: usize, blocks: u32) -> String {
        take_cut_short_at(channels, frames, block, blocks, 600.0)
    }

    /// [`take_cut_short`], of a take whose longest is `longest` seconds.
    #[cfg(unix)]
    fn take_cut_short_at(channels: u16, frames: usize, block: usize, blocks: u32, longest: f64) -> String {
        let exe = std::env::current_exe().unwrap();
        let script = r#"trap '' XFSZ; ulimit -f "$1"; exec "$0" --exact recording::tests::take_on_a_full_disk --ignored --nocapture"#;
        let out = std::process::Command::new("sh")
            .arg("-c")
            .arg(script)
            .arg(&exe)
            .arg(blocks.to_string())
            .env("LOOPCRAFT_TAKE_CHANNELS", channels.to_string())
            .env("LOOPCRAFT_TAKE_FRAMES", frames.to_string())
            .env("LOOPCRAFT_TAKE_BLOCK", block.to_string())
            .env("LOOPCRAFT_TAKE_ROOM", (u64::from(blocks) * 512).to_string())
            .env("LOOPCRAFT_TAKE_LONGEST", longest.to_string())
            .output()
            .unwrap();
        let text = String::from_utf8_lossy(&out.stdout).into_owned() + &String::from_utf8_lossy(&out.stderr);
        assert!(out.status.success() && text.contains("1 passed"), "{text}");
        text
    }

    /// The disk fills part-way through a take: what reached it before is kept and reads back, in
    /// whole frames, and the file left on disk is a WAV whose header says how long it is.
    #[cfg(unix)]
    #[test]
    fn a_take_cut_short_by_a_full_disk_keeps_what_was_recorded() {
        // (A mebibyte less the header is an odd number of samples: the stereo take ends mid-frame.)
        take_cut_short(1, 48_000 * 20, 4800, 2048);
        take_cut_short(2, 48_000 * 20, 4800, 2048);
        // Twenty seconds handed over at once: the disk fills after some of that one block reached it.
        take_cut_short(2, 48_000 * 20, 0, 2048);
    }

    /// A take short enough to wait whole in memory meets the full disk only when it stops: what
    /// reached the disk is kept all the same, cut mid-frame, or nothing at all.
    #[cfg(unix)]
    #[test]
    fn a_take_that_meets_a_full_disk_when_it_stops_keeps_what_was_recorded() {
        take_cut_short(2, 24_000, 4800, 100);
        take_cut_short(2, 24_000, 4800, 0);
    }

    /// A take reaches its longest while what came before still waits in memory, and the disk fills
    /// as that is written: what reached the disk is kept all the same.
    #[cfg(unix)]
    #[test]
    fn a_take_at_its_longest_that_meets_a_full_disk_keeps_what_was_recorded() {
        take_cut_short_at(2, 48_000, 4800, 100, 0.5);
    }

    /// The disk was full before the take's first frame reached it: an empty take, not an error.
    #[cfg(unix)]
    #[test]
    fn a_take_on_a_disk_already_full_reads_back_empty() {
        take_cut_short(2, 48_000 * 20, 4800, 0);
    }

    #[test]
    #[ignore = "run by take_cut_short under a file size limit"]
    fn take_on_a_full_disk() {
        let var = |name: &str| std::env::var(name).unwrap().parse::<u64>().unwrap();
        let (channels, room) = (var("LOOPCRAFT_TAKE_CHANNELS") as usize, var("LOOPCRAFT_TAKE_ROOM"));
        let (length, block) = (var("LOOPCRAFT_TAKE_FRAMES") as usize, var("LOOPCRAFT_TAKE_BLOCK") as usize);
        let dir = std::env::temp_dir().join(format!("loopcraft-recording-fulldisk-{}", std::process::id()));
        let path = dir.join("take.wav");
        let longest: f64 = std::env::var("LOOPCRAFT_TAKE_LONGEST").unwrap().parse().unwrap();
        let mut take = TakeFile::new(path.clone(), longest);
        take.begin(channels as u16, 48_000);
        // A quiet tone, in blocks as an input delivers them.
        let signal: Vec<f32> = (0..length * channels).map(|i| (i as f32 * 0.05).sin() * 0.25).collect();
        for block in signal.chunks(if block == 0 { signal.len() } else { block }) {
            take.write(block);
        }
        let read = take.read();
        let trouble = take.trouble().map(str::to_string);
        let cut = take.cut_short();
        let bytes = std::fs::read(&path).unwrap();
        let frames = take.frames() as usize;
        drop(take);
        std::fs::remove_dir_all(&dir).unwrap();
        // (Even for a take that reached its longest first: the disk cut it shorter still.)
        assert!(
            cut && trouble.as_ref().is_some_and(|t| t.contains("File too large") && t.contains("What was recorded before that is kept")),
            "the full disk is reported: {trouble:?}"
        );
        let audio = read.unwrap_or_else(|e| panic!("the take is lost ({frames} frames): {e}"));
        let whole = ((room.saturating_sub(WAV_HEAD) / 4) as usize / channels).min((longest * 48_000.0) as usize);
        assert_eq!(frames, whole, "every whole frame that reached the disk is kept, and no more");
        assert!(audio.channels.iter().all(|c| c.len() == frames));
        for (i, s) in signal.iter().take(frames * channels).enumerate() {
            assert_eq!(audio.channels[i % channels][i / channels], *s);
        }
        if frames > 0 {
            let word = |at: usize| u32::from_le_bytes(bytes[at..at + 4].try_into().unwrap()) as usize;
            assert_eq!(bytes.len(), WAV_HEAD as usize + frames * channels * 4, "no part of a frame is left in the file");
            assert_eq!((word(4), word(40)), (bytes.len() - 8, frames * channels * 4), "the header says how long the take is");
        }
    }
}
