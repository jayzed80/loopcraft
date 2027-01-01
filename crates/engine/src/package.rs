//! Export: rendering the project to audio files under one set of [`RenderOptions`], and
//! self-contained project packages. A package is a `.zip` holding `project.loopproj` plus every
//! sampler sample under `samples/`, with the sample paths in the packaged project pointing at
//! those entries, so it opens on a machine that has none of the original files.

use std::io::Read;
use std::path::Path;

use loopcraft_audio::{PlayMode, song_secs, ticks_to_secs};
use loopcraft_audiofile::{
    MP3_BITRATES, MP3_RATES, OGG_BITRATES, WavFormat, dither, encode_flac, encode_mp3, encode_ogg, encode_wav, mark_wav, try_encode_wav, zip,
};
use loopcraft_dsp::{AudioBuffer, db_to_gain};
use loopcraft_project::{ClipSource, Plugin, Project};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::commands::{Command, cmd, flag, no_history, path_of};
use crate::destination::Destination;
use crate::jobs::{self, Part, RenderJob, Source};
use crate::unpack::Unpack;
use crate::{Error, Result, Session};

/// The parameters of every export command: `path` and the fields of [`RenderOptions`].
pub(crate) const EXPORT_PARAMS: &str = "path (a folder when split), format? (wav|flac|mp3|ogg|midi; file.export goes by the extension of path without it), mode? (song|pattern|loop), sample_rate? (MP3 32000|44100|48000), \
     bits? (16|24|32; FLAC 16|24), bitrate? (MP3 kbit/s: 128|160|192|256|320 and the format's others; Ogg Vorbis 64–500, about), dither? (at 16 bits), tail_mode? (cut|leave|wrap), tail? (seconds), normalize? (peak in dBFS, -60–0), channels? (WAV: stereo|mono|left|right), split? (single|tracks|channels|lanes), \
     include_master? (include the full mix with mixer tracks, default true), master_fx? (false bypasses the master effects), \
     insert_fx? (false bypasses the effects of every insert but the master), \
     expand? (MIDI: true writes what is heard), one_track? (MIDI: true writes one track for all channels), \
     markers? (WAV of the song: true writes the playlist markers as cue points), background? (audio only: true answers at once with {job}: see job.list)";

pub const COMMANDS: &[Command] = &[
    cmd("file.exportFlac", "FLAC file…", "File/Export/FLAC file…", "", EXPORT_PARAMS, |s, p| export(s, p, Format::Flac, Split::Single)),
    cmd("file.exportMp3", "MP3 file…", "File/Export/MP3 file…", "", EXPORT_PARAMS, |s, p| export(s, p, Format::Mp3, Split::Single)),
    cmd("file.exportOgg", "OGG file…", "File/Export/OGG file…", "", EXPORT_PARAMS, |s, p| export(s, p, Format::Ogg, Split::Single)),
    cmd("file.exportZip", "Zipped loop package…", "File/Export/Zipped loop package…", "", "path", |s, p| export_zip(s, p, MAX_PACKAGE_BYTES)),
    no_history(cmd("file.openZip", "Open zipped loop package…", "File/Open zipped loop package…", "", "path", |s, p| open_zip(s, p, MAX_PACKAGE_BYTES))),
];

/// The project inside a package (`project.` + [`crate::PROJECT_EXTENSION`]).
const PROJECT_ENTRY: &str = "project.loopproj";
/// Where a package keeps its samples. Only entries below it are ever unpacked.
const SAMPLES: &str = "samples/";
// A stored entry can take as much memory as the package while its checksum is checked.
pub(crate) const MAX_PACKAGE_BYTES: u64 = 256 << 20;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Format {
    #[default]
    Wav,
    Flac,
    /// Lossy, at [`RenderOptions::bitrate`]: `bits` and `dither` do not apply.
    Mp3,
    /// Ogg Vorbis: lossy, at about [`RenderOptions::bitrate`]; `bits` and `dither` do not apply.
    Ogg,
    /// The notes rather than the sound: of the options only `mode` applies.
    Midi,
}

impl Format {
    /// The format whose extension the file name `path` ends in.
    fn named_by(path: &str) -> Option<Self> {
        let extension = Path::new(path).extension()?.to_str()?.to_ascii_lowercase();
        Some(match extension.as_str() {
            "wav" => Format::Wav,
            "flac" => Format::Flac,
            "mp3" => Format::Mp3,
            "ogg" => Format::Ogg,
            "mid" | "midi" => Format::Midi,
            _ => return None,
        })
    }
}

/// What of the project is exported.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Range {
    /// The song when there is an arrangement, else the selected pattern.
    #[default]
    Auto,
    Song,
    /// The selected pattern.
    Pattern,
    /// The loop region of the song ([`Session::loop_range`]).
    Loop,
}

/// What becomes of the sound that outlasts the range (reverb and delay tails, releases).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Tail {
    /// The file ends where the range does.
    Cut,
    /// The file runs on until silence, for at most [`RenderOptions::tail`] seconds.
    #[default]
    Leave,
    /// The remainder is mixed into the start, so the file loops seamlessly.
    Wrap,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Split {
    #[default]
    Single,
    /// One file per mixer insert: its own output, after its effects and fader, with what reaches
    /// it over sends and without the master's effects. The master's file is the whole mix.
    Tracks,
    /// One file per channel.
    Channels,
    /// One file per playlist track: only its clips, from the start of the range, so the files line
    /// up. Of the song only.
    Lanes,
}

/// The channels of an exported WAV file.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Channels {
    #[default]
    Stereo,
    /// One channel: the two sides mixed at half level each.
    Mono,
    /// One channel: the left side only.
    Left,
    /// One channel: the right side only.
    Right,
}

/// How an export renders. One struct for every export command, the export dialog and the CLI; as
/// JSON its fields are the commands' parameters.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct RenderOptions {
    pub format: Format,
    pub mode: Range,
    pub sample_rate: u32,
    /// Bits per sample: 16, 24 or (WAV only) 32-bit float.
    pub bits: u8,
    /// Kilobits per second of an MP3 file, one of [`MP3_BITRATES`]; other formats ignore it.
    pub bitrate: u32,
    /// Triangular dither when writing 16 bits.
    pub dither: bool,
    pub tail_mode: Tail,
    /// The longest tail, in seconds.
    pub tail: f32,
    /// Peak level each file is brought to, in dBFS; `None` leaves the level as mixed.
    pub normalize: Option<f32>,
    /// The channels of a WAV file; other formats are written in stereo.
    pub channels: Channels,
    pub split: Split,
    /// Off renders without the master insert's effects.
    pub master_fx: bool,
    /// Off renders without the effects of every insert but the master.
    pub insert_fx: bool,
    /// Include the full mix when exporting mixer tracks.
    pub include_master: bool,
    /// A MIDI file holds what is heard (arpeggios, echoes, layers, swing played out) instead of
    /// what is written; audio formats ignore it.
    pub expand: bool,
    /// A MIDI file holds one track for all channels (a format 0 file); audio formats ignore it.
    pub one_track: bool,
    /// A WAV file of the song or loop region holds the playlist markers in its range as cue
    /// points; other formats and patterns ignore it.
    pub markers: bool,
}

impl Default for RenderOptions {
    fn default() -> Self {
        RenderOptions {
            format: Format::Wav,
            mode: Range::Auto,
            sample_rate: 44100,
            bits: 24,
            bitrate: 192,
            dither: false,
            tail_mode: Tail::Leave,
            tail: 4.0,
            normalize: None,
            channels: Channels::Stereo,
            split: Split::Single,
            master_fx: true,
            insert_fx: true,
            include_master: true,
            expand: false,
            one_track: false,
            markers: false,
        }
    }
}

/// A parameter that names one of an enum's variants; `default` when it is left out.
pub(crate) fn choice<T: serde::de::DeserializeOwned>(p: &Value, key: &str, default: T) -> Result<T> {
    match p.get(key).filter(|v| !v.is_null()) {
        None => Ok(default),
        Some(v) => serde_json::from_value(v.clone()).map_err(|e| Error::BadParam(format!("'{key}': {e}"))),
    }
}

impl RenderOptions {
    /// These options with the ones in a command's parameters laid over them. Rates and tails are
    /// brought into range; anything else that is off is refused. Public so that a caller with work
    /// to do before the export (the CLI) can have its options refused first.
    pub fn with(mut self, p: &Value) -> Result<Self> {
        self.format = choice(p, "format", self.format)?;
        self.mode = choice(p, "mode", self.mode)?;
        self.tail_mode = choice(p, "tail_mode", self.tail_mode)?;
        self.split = choice(p, "split", self.split)?;
        self.channels = choice(p, "channels", self.channels)?;
        // A number given as anything else is refused rather than exported at the default.
        let number = |key: &str| match p.get(key).filter(|v| !v.is_null()) {
            None => Ok(None),
            Some(v) => v.as_f64().map(Some).ok_or_else(|| Error::BadParam(format!("'{key}' must be a number, not {v}"))),
        };
        self.sample_rate = number("sample_rate")?.map_or(self.sample_rate, |r| r.clamp(8000.0, 384_000.0) as u32);
        self.tail = number("tail")?.map_or(self.tail, |t| t.clamp(0.0, 60.0) as f32);
        self.bits = number("bits")?.map_or(self.bits, |b| b as u8);
        self.bitrate = number("bitrate")?.map_or(self.bitrate, |b| b as u32);
        self.dither = flag(p, "dither")?.unwrap_or(self.dither);
        if p.get("include_master").is_some_and(|v| !v.is_null()) {
            self.include_master = flag(p, "include_master")?.unwrap_or(self.include_master);
        }
        self.master_fx = flag(p, "master_fx")?.unwrap_or(self.master_fx);
        self.insert_fx = flag(p, "insert_fx")?.unwrap_or(self.insert_fx);
        self.expand = flag(p, "expand")?.unwrap_or(self.expand);
        self.one_track = flag(p, "one_track")?.unwrap_or(self.one_track);
        self.markers = flag(p, "markers")?.unwrap_or(self.markers);
        if let Some(v) = p.get("normalize").filter(|v| !v.is_null()) {
            let peak = v.as_f64().filter(|db| (-60.0..=0.0).contains(db));
            self.normalize = Some(peak.ok_or_else(|| Error::BadParam(format!("'normalize' must be -60 to 0 dBFS, not {v}")))? as f32);
        }
        match (self.format, self.bits) {
            (Format::Midi, _) if self.split == Split::Lanes => Err(Error::BadParam("playlist stems require an audio format".into())),
            (Format::Midi, _) if self.mode == Range::Loop => Err(Error::BadParam("a MIDI file holds the whole song or one pattern".into())),
            (Format::Mp3, _) if !MP3_BITRATES.contains(&self.bitrate) => Err(Error::BadParam(format!("'bitrate' must be one of {MP3_BITRATES:?} kbit/s"))),
            (Format::Mp3, _) if !MP3_RATES.contains(&self.sample_rate) => {
                Err(Error::BadParam("an MP3 file holds 32000, 44100 or 48000 Hz: set 'sample_rate' to one of them".into()))
            }
            (Format::Ogg, _) if !(OGG_BITRATES.0..=OGG_BITRATES.1).contains(&self.bitrate) => {
                Err(Error::BadParam(format!("'bitrate' must be {} to {} kbit/s", OGG_BITRATES.0, OGG_BITRATES.1)))
            }
            (Format::Ogg, _) if cfg!(target_arch = "wasm32") => Err(Error::BadParam("Ogg Vorbis files are exported by the desktop app".into())),
            (Format::Midi | Format::Mp3 | Format::Ogg, _) | (_, 16 | 24) | (Format::Wav, 32) => Ok(self),
            (Format::Flac, _) => Err(Error::BadParam("'bits' must be 16 or 24".into())),
            (Format::Wav, _) => Err(Error::BadParam("'bits' must be 16, 24 or 32".into())),
        }
    }

    /// What plays and, for the loop region, from which tick to which.
    fn span(&self, s: &Session) -> Result<(PlayMode, Option<(u32, u32)>)> {
        match self.mode {
            Range::Song => Ok((PlayMode::Song, None)),
            Range::Auto if !s.project.clips.is_empty() => Ok((PlayMode::Song, None)),
            Range::Auto | Range::Pattern => Ok((PlayMode::Pattern(s.pattern), None)),
            Range::Loop => match s.loop_range.filter(|(start, end)| end > start) {
                Some(region) => Ok((PlayMode::Song, Some(region))),
                None => Err(Error::BadParam("there is no loop region to export: set one first (transport.loop)".into())),
            },
        }
    }

    /// How long the exported range is, in seconds, before any tail; an error when there is no
    /// such range.
    pub fn seconds(&self, s: &Session) -> Result<f64> {
        let song = |tick: u32| song_secs(&s.project, f64::from(tick));
        Ok(match self.span(s)? {
            (_, Some((start, end))) => song(end) - song(start),
            (PlayMode::Song, None) => song(s.project.song_len()),
            (PlayMode::Pattern(i), None) => ticks_to_secs(&s.project, s.project.pattern_len(i)),
        })
    }

    /// The longest tail a render under these options has, in seconds.
    fn tail_secs(&self) -> f32 {
        if self.tail_mode == Tail::Cut { 0.0 } else { self.tail }
    }

    /// A rendered range, of which `body` frames are the range itself, with the tail, channels and
    /// level these options ask for.
    pub(crate) fn shape(&self, mut audio: AudioBuffer, body: usize) -> AudioBuffer {
        if self.tail_mode == Tail::Wrap && body > 0 {
            for channel in &mut audio.channels {
                let rest = channel.split_off(body.min(channel.len()));
                // A tail longer than the range laps it.
                for (i, sample) in rest.into_iter().enumerate() {
                    if let Some(first) = channel.get_mut(i % body) {
                        *first += sample;
                    }
                }
            }
        }
        if self.format == Format::Wav && self.channels != Channels::Stereo {
            // A render is stereo; a mono one stands for both sides.
            let mut sides = std::mem::take(&mut audio.channels).into_iter();
            let (mut left, right) = (sides.next().unwrap_or_default(), sides.next());
            let one = match (self.channels, right) {
                (Channels::Right, Some(right)) => right,
                (Channels::Mono, Some(right)) => {
                    left.iter_mut().zip(right).for_each(|(l, r)| *l = (*l + r) * 0.5);
                    left
                }
                _ => left,
            };
            audio.channels = vec![one];
        }
        let peak = audio.peak();
        let gain = self.normalize.filter(|_| peak > 1e-9).map_or(1.0, |target| db_to_gain(target) / peak);
        if gain != 1.0 || peak > 1.0 {
            for sample in audio.channels.iter_mut().flatten() {
                *sample = (*sample * gain).clamp(-1.0, 1.0);
            }
        }
        audio
    }

    /// `audio` as a file in the format and depth of these options; a WAV file holds `cues` (frames)
    /// as cue points.
    pub(crate) fn encode(&self, mut audio: AudioBuffer, cues: &[usize]) -> Result<Vec<u8>> {
        if self.dither && self.bits == 16 && !matches!(self.format, Format::Mp3 | Format::Ogg) {
            dither(&mut audio, 16);
        }
        Ok(match self.format {
            Format::Flac => encode_flac(&audio, u64::from(self.bits)),
            Format::Mp3 => encode_mp3(&audio, self.bitrate).map_err(Error::Io)?,
            Format::Ogg => encode_ogg(&audio, self.bitrate).map_err(Error::Io)?,
            _ => mark_wav(encode_wav(&audio, WavFormat::from_bits(u64::from(self.bits)).unwrap_or_default()), cues)
                .map_err(|e| Error::Io(format!("the WAV file could not be made: {e}")))?,
        })
    }
}

/// Refuses a render of `secs` at `rate` that is longer than the session lets one be
/// ([`Session::render_limit`]): it would take hours and more memory than there may be.
pub(crate) fn check_length(s: &Session, secs: f64, rate: u32) -> Result<()> {
    let limit = s.render_limit as f64 / f64::from(rate.max(1));
    // (A length that is no number is refused too.)
    if secs <= limit {
        return Ok(());
    }
    Err(Error::BadParam(format!(
        "{:.0} minutes at {rate} Hz is more than is rendered at once ({:.0} minutes): render a shorter range or at a lower sample rate",
        secs / 60.0,
        limit / 60.0
    )))
}

/// `file.export`: without a `format`, a single file is what its extension says, and WAV when that
/// says nothing. The path of a split export is a folder, so its name decides nothing.
pub(crate) fn export_as_named(s: &mut Session, p: &Value) -> Result<Value> {
    let single = choice(p, "split", Split::Single)? == Split::Single;
    let format = Format::named_by(path_of(p)?).filter(|_| single).unwrap_or_default();
    export(s, p, format, Split::Single)
}

/// Every export of sound or notes; `format` and `split` are what the command exports when its
/// parameters do not say. Split, `path` is a folder that gets one file per mixer insert or channel
/// that sounds ([`Split`]), so effects and levels are as heard.
pub(crate) fn export(s: &mut Session, p: &Value, format: Format, split: Split) -> Result<Value> {
    let path = path_of(p)?;
    s.may_write(path)?;
    let o = RenderOptions { format, split, ..RenderOptions::default() }.with(p)?;
    if o.split == Split::Single {
        s.destination(path)?;
    }
    if o.format == Format::Midi {
        if flag(p, "background")? == Some(true) {
            return Err(Error::BadParam("background export requires an audio format".into()));
        }
        let mode = if o.mode == Range::Auto { Value::Null } else { json!(o.mode) };
        // (A file's `split` is of mixer tracks and channels; a MIDI file's own is `file.exportMidi`'s.)
        let split = if o.one_track { "single" } else { "byChannel" };
        let notes = json!({"path": path, "mode": mode, "expand": o.expand, "split": split});
        // Without a `format` the name is replaced, as by audio; asking for MIDI writes through a link.
        let publish: crate::midiio::Publish = if p["format"].is_null() { Destination::replace } else { Destination::write };
        return crate::midiio::export_midi_with(s, &notes, publish);
    }
    let (mode, span) = o.span(s)?;
    if o.split == Split::Lanes && !matches!(mode, PlayMode::Song) {
        return Err(Error::BadParam("playlist tracks are split from the song: set 'mode' to song or loop".into()));
    }
    let seconds = o.seconds(s)?;
    check_length(s, seconds, o.sample_rate)?;
    let label = format!("Export {}", Path::new(path).file_name().and_then(|name| name.to_str()).unwrap_or(path));
    let made = jobs::run(s, p, label, None, |s| {
        let mut project = (*s.project).clone();
        if !o.insert_fx {
            // Only the render's copy: the master's own effects are `master_fx`'s to leave out.
            project.mixer.iter_mut().skip(1).for_each(|insert| insert.effects.clear());
        }
        if !o.master_fx
            && o.split == Split::Single
            && let Some(master) = project.mixer.first_mut()
        {
            master.effects.clear();
        }
        let (parts, folder) = if o.split == Split::Single {
            (vec![Part { file: path.to_string(), ..Part::default() }], None)
        } else {
            (stems(&project, &o, path), Some(path.to_string()))
        };
        let source = Source { project, bank: s.bank(), sample_rate: o.sample_rate, mode, span: Some(span), tail: o.tail_secs(), seconds };
        RenderJob::export(s, source, o, parts, folder)
    })?;
    Ok(made.value)
}

/// The files of a split export: one per channel, mixer insert or playlist track that sounds.
fn stems(project: &Project, o: &RenderOptions, path: &str) -> Vec<Part> {
    let extension = match o.format {
        Format::Flac => "flac",
        Format::Mp3 => "mp3",
        Format::Ogg => "ogg",
        _ => "wav",
    };
    let file = |number: usize, name: &str| {
        // File names come from channel, insert and track names: keep only what every file system accepts.
        let name: String = name.chars().map(|c| if c.is_alphanumeric() || c == ' ' || c == '-' || c == '_' { c } else { '_' }).collect();
        format!("{path}/{number:02} {}.{extension}", name.trim())
    };
    if o.split == Split::Lanes {
        // An unmuted track with a clip that plays sound (not only automation) gets a file.
        let sounds = |lane: usize| project.clips.iter().any(|c| c.track == lane && !c.muted && !matches!(c.source, ClipSource::Automation { .. }));
        return project
            .tracks
            .iter()
            .enumerate()
            .filter(|(i, _)| project.track_audible(*i) && sounds(*i))
            .map(|(i, track)| {
                let name = if track.name.is_empty() { format!("Track {}", i + 1) } else { track.name.clone() };
                Part { file: file(i + 1, &name), lane: Some(i), ..Part::default() }
            })
            .collect();
    }
    let channels = project.channels.iter().enumerate().filter(|(i, _)| project.channel_audible(*i));
    if o.split == Split::Channels {
        return channels.map(|(i, c)| Part { file: file(i + 1, &c.name), solo: Some(vec![i]), ..Part::default() }).collect();
    }
    // Follow every audio send: even one stored at zero may open during the render.
    // The job discards files that stay silent throughout the exported range.
    let mut sounding = vec![false; project.mixer.len()];
    let mut pending: Vec<_> = channels.map(|(_, c)| c.insert).collect();
    let has_channels = !pending.is_empty();
    while let Some(i) = pending.pop() {
        if i == 0 || !project.insert_audible(i) || sounding[i] {
            continue;
        }
        sounding[i] = true;
        pending.extend(project.mixer[i].sends.iter().filter(|s| !s.sidechain).map(|s| s.to));
    }
    if let Some(master) = sounding.first_mut() {
        *master = o.include_master && has_channels && project.insert_audible(0);
    }
    project
        .mixer
        .iter()
        .enumerate()
        .filter(|(i, _)| sounding[*i])
        .map(|(i, _)| Part { file: file(i, &insert_name(project, i)), insert: Some(i), ..Part::default() })
        .collect()
}

/// What mixer track `i` is called: its name, else `Master` or `Insert <i>`.
pub(crate) fn insert_name(project: &Project, i: usize) -> String {
    match project.mixer.get(i) {
        Some(insert) if !insert.name.is_empty() => insert.name.clone(),
        _ if i == 0 => "Master".into(),
        _ => format!("Insert {i}"),
    }
}

/// The path of every file a plugin plays: a sampler's sample, a SoundFont, each pad of a kit, a
/// convolution reverb's impulse response.
fn samplers(project: &mut Project) -> impl Iterator<Item = &mut String> {
    project.plugins_mut().flat_map(Plugin::files_mut)
}

/// The loaded audio of the file `path` as a float WAV, which loses nothing: the markers it was
/// loaded with go into it as cue points. None where no audio of it is loaded.
pub(crate) fn loaded_wav(s: &Session, path: &str) -> Option<std::result::Result<Vec<u8>, String>> {
    let markers = s.bank.markers.get(path).map_or(&[][..], |at| &at[..]);
    s.sample(path).map(|audio| try_encode_wav(audio, WavFormat::Float32).and_then(|wav| mark_wav(wav, markers)).map_err(|e| e.to_string()))
}

/// Points at `target` each sample that named the member `name` in the packaged project. It goes by
/// what the samples were, not what they are now: with a relative package path, a sample already
/// pointed at its unpacked file can read like a later member's name.
fn point<'a>(samples: impl Iterator<Item = &'a mut String>, packaged: &[String], name: &str, target: &str) {
    samples.zip(packaged).filter(|(_, was)| *was == name).for_each(|(sample, _)| *sample = target.to_owned());
}

fn export_zip(s: &mut Session, p: &Value, limit: u64) -> Result<Value> {
    let mut path = path_of(p)?.to_string();
    if Path::new(&path).extension().is_none() {
        path += ".zip";
    }
    // What the plugins' own editors changed since they loaded, as Save keeps it, in a copy: the
    // open project is not edited (no undo step, no unsaved work).
    let mut project = (*s.project).clone();
    let (_, too_large) = s.with_renderer(|r| r.hosts()).store_or_name(&mut project);
    let mut entries: Vec<(String, Vec<u8>)> = vec![(PROJECT_ENTRY.to_string(), Vec::new())];
    // original path → packaged name: a sample several channels share is packed once.
    let mut packed = std::collections::HashMap::<String, String>::new();
    // A plugin whose state is more than a project keeps goes with the one it kept last.
    let mut warnings = crate::hosting::too_large_warnings(&project, &too_large, "package");
    for sample in samplers(&mut project) {
        if let Some(name) = packed.get(sample.as_str()) {
            sample.clone_from(name);
            continue;
        }
        // File names come from the user's disk: keep only what every file system and unzipper accepts.
        let mut file: String = Path::new(sample.as_str())
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("sample")
            .chars()
            .map(|c| if c.is_alphanumeric() || " -_.".contains(c) { c } else { '_' })
            .collect();
        if let Err(refused) = s.may_export(sample) {
            warnings.push(format!("{refused} (left out of the package)"));
            continue;
        }
        // The file as it is on disk. A sample that only lives in memory (the web app), or whose
        // file has gone since it was loaded, or may not be read, is written as it was loaded.
        let from_disk = s.may_read(sample.as_str()).map_err(|e| e.to_string()).and_then(|()| crate::read_file(sample.as_str()).map_err(|e| e.to_string()));
        let bytes = from_disk.or_else(|unread| {
            file += ".wav";
            loaded_wav(s, sample).unwrap_or(Err(unread))
        });
        let bytes = match bytes {
            Ok(bytes) => bytes,
            Err(e) => {
                warnings.push(format!("{sample}: {e} (left out of the package)"));
                continue;
            }
        };
        let mut name = format!("{SAMPLES}{file}");
        let mut copy = 1;
        while entries.iter().any(|(used, _)| *used == name) {
            copy += 1;
            name = format!("{SAMPLES}{copy}_{file}");
        }
        entries.push((name.clone(), bytes));
        packed.insert(std::mem::replace(sample, name.clone()), name);
    }
    if let Some((_, json)) = entries.first_mut() {
        *json = serde_json::to_vec_pretty(&project).map_err(|e| Error::Io(e.to_string()))?;
    }
    let bytes = zip::write(&entries).map_err(|e| Error::Io(format!("{path}: {e}")))?;
    check_package_size(bytes.len() as u64, limit).map_err(|e| Error::Io(format!("{path}: {e}")))?;
    s.destination(&path)?.write(&bytes)?;
    Ok(json!({"path": path, "samples": entries.len() - 1, "bytes": bytes.len(), "warnings": warnings}))
}

fn check_package_size(size: u64, limit: u64) -> std::io::Result<()> {
    if size > limit {
        return Err(std::io::Error::new(std::io::ErrorKind::InvalidData, format!("package exceeds {limit} bytes")));
    }
    Ok(())
}

fn read_package(path: &Path, limit: u64) -> std::io::Result<Vec<u8>> {
    let meta = std::fs::metadata(path)?;
    if !meta.is_file() {
        return Err(std::io::Error::new(std::io::ErrorKind::InvalidInput, "not a file"));
    }
    check_package_size(meta.len(), limit)?;
    let mut bytes = Vec::with_capacity(meta.len() as usize);
    // Bound the read even if the file grows after the metadata check.
    std::fs::File::open(path)?.take(limit + 1).read_to_end(&mut bytes)?;
    check_package_size(bytes.len() as u64, limit)?;
    Ok(bytes)
}

pub(crate) fn open_zip(s: &mut Session, p: &Value, limit: u64) -> Result<Value> {
    let path = path_of(p)?;
    let io = |e: &dyn std::fmt::Display| Error::Io(format!("{path}: {e}"));
    s.may_read(path)?;
    let bytes = read_package(Path::new(path), limit).map_err(|e| io(&e))?;
    let mut archive = zip::open_validated(&bytes).map_err(|e| io(&e))?;
    let json = archive.read(PROJECT_ENTRY).map_err(|e| io(&e))?.ok_or_else(|| io(&format_args!("not a LoopCraft package (no {PROJECT_ENTRY} inside)")))?;
    let mut project = Project::from_json(&json).map_err(|e| io(&format_args!("the packaged project is damaged: {e}")))?;
    drop(json);
    let stem = Path::new(path).file_stem().and_then(|n| n.to_str()).unwrap_or("package");
    let mut unpack: Option<Unpack> = None;
    let mut unpacked = Vec::new();
    let names: Vec<String> = archive.names().iter().filter(|name| name.starts_with(SAMPLES)).cloned().collect();
    let packaged: Vec<String> = samplers(&mut project).map(|sample| sample.clone()).collect();
    let written = names.iter().try_for_each(|name| -> Result<()> {
        // Only unpack samples the project uses.
        if !packaged.contains(name) {
            return Ok(());
        }
        let data = archive.read(name).map_err(|e| io(&e))?.unwrap_or_default();
        let into = match &mut unpack {
            Some(into) => into,
            None => {
                s.may_write(crate::autosave::folder_of(Path::new(path)).unwrap_or(Path::new(path)))?;
                unpack.insert(Unpack::new(Path::new(path), stem).map_err(|e| io(&format_args!("cannot make a folder to unpack into: {e}")))?)
            }
        };
        let target = into.write(name, &data).map_err(|e| io(&format_args!("cannot unpack {name}: {e}")))?.to_string_lossy().into_owned();
        point(samplers(&mut project), &packaged, name, &target);
        unpacked.push(target);
        Ok(())
    });
    let written = written.and_then(|()| unpack.as_ref().map_or(Ok(()), |into| into.check().map_err(|e| io(&e))));
    if let Err(e) = written {
        // Nothing is removed: what is in the new folder is this open's or was put there since, and
        // only the user can tell which.
        return Err(match &unpack {
            Some(into) => Error::Io(format!("{e}; what it unpacked is left in {}", into.folder().display())),
            None => e,
        });
    }
    // Only a folder this open made: with no sample to unpack it makes none.
    let folder = unpack.as_ref().map(|into| into.folder().to_string_lossy().into_owned());
    drop(archive);
    drop(bytes);
    // A path read before in this session may hold other bytes now: the folder it was in can have
    // been removed, and this open made a new one by the same name.
    s.forget_files(&unpacked);
    // Save asks for a place: the package itself is not a project file to overwrite.
    let warnings = s.replace_project(project, None)?;
    Ok(json!({"folder": folder, "samples": unpacked.len(), "warnings": warnings}))
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use loopcraft_audio::render_span;
    use loopcraft_project::{Plugin, PluginKind};

    use super::*;
    use loopcraft_project::{Channel, Clip, Marker, MarkerKind, PPQ, Pattern};

    fn run(s: &mut Session, id: &str, p: Value) -> Value {
        s.execute(id, &p).unwrap_or_else(|e| panic!("{id} {p}: {e}"))
    }

    fn temp(name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("loopcraft-package-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn tone(hz: f32) -> AudioBuffer {
        AudioBuffer { sample_rate: 22050, channels: vec![(0..4000).map(|i| (i as f32 * hz * std::f32::consts::TAU / 22050.0).sin() * 0.5).collect()] }
    }

    fn sampler(s: &mut Session, sample: &str, step: u32) {
        let added = run(s, "channel.add", json!({"kind": "sampler", "sample": sample}));
        assert_eq!(added["warnings"], json!([]));
        run(s, "channel.step", json!({"channel": added["channel"], "step": step}));
    }

    fn render(s: &Session) -> AudioBuffer {
        render_span(s.project.clone(), s.bank(), 22050, PlayMode::Pattern(0), None, 0.5).0
    }

    #[test]
    fn a_package_round_trips_the_project_and_its_samples() {
        let dir = temp("round-trip");
        // Two different files with the same name, one of them used twice, and a sample that only lives in memory.
        for (folder, hz) in [("a", 220.0), ("b", 330.0)] {
            std::fs::create_dir_all(dir.join(folder)).unwrap();
            std::fs::write(dir.join(folder).join("tone.wav"), encode_wav(&tone(hz), WavFormat::Pcm16)).unwrap();
        }
        let (a, b) = (dir.join("a").join("tone.wav"), dir.join("b").join("tone.wav"));
        let mut s = Session::default();
        s.add_sample("memory: only?", tone(440.0));
        for (sample, step) in [(a.to_str().unwrap(), 0), (b.to_str().unwrap(), 4), (a.to_str().unwrap(), 8), ("memory: only?", 12)] {
            sampler(&mut s, sample, step);
        }
        run(&mut s, "channel.step", json!({"channel": 0, "step": 2}));
        let (before, revision) = (s.project.clone(), s.revision);

        let out = run(&mut s, "file.exportZip", json!({"path": dir.join("song").to_str().unwrap()}));
        let zip_path = out["path"].as_str().unwrap();
        assert!(zip_path.ends_with("song.zip") && out["samples"] == 3 && out["warnings"] == json!([]), "{out}");
        assert!(*s.project == *before && s.revision == revision, "exporting changes nothing");
        // The package is self-describing: relative sample names inside the packaged project.
        let bytes = std::fs::read(zip_path).unwrap();
        let entries = zip::read(&bytes).unwrap();
        let names: Vec<&str> = entries.iter().map(|(n, _)| n.as_str()).collect();
        assert_eq!(names, ["project.loopproj", "samples/tone.wav", "samples/2_tone.wav", "samples/memory_ only_.wav"]);
        let packaged: Project = serde_json::from_slice(&entries[0].1).unwrap();
        let paths = |p: &Project| p.channels.iter().map(|c| c.plugin.sample.clone()).filter(|s| !s.is_empty()).collect::<Vec<_>>();
        assert_eq!(paths(&packaged), ["samples/tone.wav", "samples/2_tone.wav", "samples/tone.wav", "samples/memory_ only_.wav"]);

        // Opening works without the original files.
        std::fs::remove_dir_all(dir.join("a")).unwrap();
        std::fs::remove_dir_all(dir.join("b")).unwrap();
        let mut t = Session::default();
        let opened = run(&mut t, "file.openZip", json!({"path": zip_path}));
        assert!(opened["samples"] == 3 && opened["warnings"] == json!([]), "{opened}");
        let folder = dir.join("song_unpacked");
        assert_eq!(opened["folder"], folder.to_str().unwrap());
        assert!(t.path.is_none() && !t.dirty && !t.can_undo());
        for path in paths(&t.project) {
            assert!(Path::new(&path).starts_with(folder.join("samples")) && Path::new(&path).is_file(), "{path}");
        }
        let without_paths = |p: &Project| {
            let mut p = p.clone();
            samplers(&mut p).for_each(String::clear);
            p
        };
        assert_eq!(without_paths(&t.project), without_paths(&before));
        let (original, reopened) = (render(&s), render(&t));
        assert!(original.peak() > 0.1 && original == reopened, "the audio is identical");
        // File ▸ Open takes the package too, over another project: untitled, and the same audio plays.
        let mut u = Session::default();
        run(&mut u, "channel.step", json!({"step": 3}));
        run(&mut u, "file.open", json!({"path": zip_path}));
        assert!(u.path.is_none() && !u.dirty && !u.can_undo() && render(&u) == original);
        // A project saved under a `.zip` name is no package: it reopens as the project it is.
        let named = dir.join("named.zip");
        run(&mut u, "file.saveAs", json!({"path": named.to_str().unwrap()}));
        let mut v = Session::default();
        run(&mut v, "file.open", json!({"path": named.to_str().unwrap()}));
        assert!(*v.project == *u.project && v.path.as_deref() == named.to_str());

        // A sample that can't be found is reported and left out; the rest still exports.
        let missing = dir.join("missing.wav");
        assert_eq!(run(&mut t, "channel.add", json!({"kind": "sampler", "sample": missing.to_str().unwrap()}))["warnings"].as_array().unwrap().len(), 1);
        let out = run(&mut t, "file.exportZip", json!({"path": dir.join("again.zip").to_str().unwrap()}));
        assert!(out["samples"] == 3 && out["warnings"].as_array().unwrap().len() == 1, "{out}");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_convolution_reverb_echoes_its_impulse_response_file_which_packages_carry() {
        let dir = temp("impulse");
        // The response is one echo a tenth of a second late, at a rate of its own.
        let mut echo = vec![0.0f32; 1600];
        echo[800] = 0.5;
        let file = dir.join("echo.wav");
        std::fs::write(&file, encode_wav(&AudioBuffer { sample_rate: 8000, channels: vec![echo] }, WavFormat::Float32)).unwrap();
        let mut s = Session::default();
        let mut click = vec![0.0f32; 64];
        click[0] = 0.5;
        s.add_sample("click", AudioBuffer { sample_rate: 22050, channels: vec![click] });
        sampler(&mut s, "click", 0);
        let dry = render(&s);
        run(&mut s, "mixer.addEffect", json!({"insert": 0, "kind": "convolution"}));
        let slot = s.project.mixer[0].effects.len() - 1;
        run(&mut s, "mixer.effect", json!({"insert": 0, "slot": slot, "param": "mix", "value": 1.0}));
        let hall = render(&s);
        let loaded = run(&mut s, "mixer.effect", json!({"insert": 0, "slot": slot, "sample": file.to_str().unwrap()}));
        assert_eq!(loaded["warnings"], json!([]));
        let wet = render(&s);
        let loudest =
            |audio: &AudioBuffer| audio.channels[0].iter().enumerate().max_by(|a, b| a.1.abs().total_cmp(&b.1.abs())).map(|(i, s)| (i, s.abs())).unwrap();
        let ((click_at, click_peak), (echo_at, echo_peak)) = (loudest(&dry), loudest(&wet));
        // Fully wet: nothing but the echo, 2205 frames after the click, about as loud.
        assert!(
            echo_at.abs_diff(click_at + 2205) <= 2 && echo_peak > click_peak * 0.4 && echo_peak < click_peak * 1.2,
            "{click_at} {click_peak} {echo_at} {echo_peak}"
        );
        assert!(wet.channels[0][..click_at + 2150].iter().all(|x| x.abs() < click_peak * 0.05) && wet != hall);

        // The package holds the response and the reverb points at it.
        let out = run(&mut s, "file.exportZip", json!({"path": dir.join("song.zip").to_str().unwrap()}));
        assert!(out["samples"] == 2 && out["warnings"] == json!([]), "{out}");
        let entries = zip::read(&std::fs::read(dir.join("song.zip")).unwrap()).unwrap();
        assert!(entries.iter().any(|(name, _)| name == "samples/echo.wav"));
        let packaged: Project = serde_json::from_slice(&entries[0].1).unwrap();
        assert_eq!(packaged.mixer[0].effects[slot].plugin.sample, "samples/echo.wav");
        std::fs::remove_file(&file).unwrap();
        let mut t = Session::default();
        let opened = run(&mut t, "file.openZip", json!({"path": dir.join("song.zip").to_str().unwrap()}));
        assert!(opened["samples"] == 2 && opened["warnings"] == json!([]), "{opened}");
        assert!(Path::new(&t.project.mixer[0].effects[slot].plugin.sample).is_file() && render(&t) == wet, "the same echo, from the unpacked file");

        // A response whose file is gone opens with a warning and plays the synthesised space.
        let mut u = Session::default();
        let warnings = u.replace_project((*s.project).clone(), None).unwrap();
        assert!(warnings.iter().any(|w| w.contains("echo.wav")), "{warnings:?}");
        u.add_sample("click", s.sample("click").unwrap().as_ref().clone());
        assert!(render(&u) == hall, "the synthesised hall instead");
        // Only an effect that plays a file takes one.
        run(&mut s, "mixer.addEffect", json!({"insert": 0, "kind": "reverb"}));
        let other = json!({"insert": 0, "slot": slot + 1, "sample": file.to_str().unwrap()});
        assert!(matches!(s.execute("mixer.effect", &other), Err(Error::BadParam(_))));
        assert!(matches!(s.execute("mixer.effect", &json!({"insert": 0, "slot": slot, "sample": 3})), Err(Error::BadParam(_))));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_sample_whose_file_has_gone_is_packaged_with_its_markers() {
        let dir = temp("cues");
        let file = dir.join("loop.wav");
        let audio = AudioBuffer { sample_rate: 8000, channels: vec![(0..16000).map(|i| (i as f32 * 0.05).sin() * 0.5).collect()] };
        std::fs::write(&file, mark_wav(encode_wav(&audio, WavFormat::Pcm16), &[2000, 6000]).unwrap()).unwrap();
        let mut s = Session::default();
        run(&mut s, "channel.add", json!({"kind": "slicer", "sample": file.to_str().unwrap()}));
        run(&mut s, "channel.param", json!({"param": "mode", "value": 2}));
        let cuts = s.slice_frames(&s.project.channels[s.channel].plugin);
        assert_eq!(cuts, [(0, 2000), (2000, 6000), (6000, 16000)]);
        // The file goes: the package is written from the audio held in memory, markers and all.
        std::fs::remove_file(&file).unwrap();
        let out = run(&mut s, "file.exportZip", json!({"path": dir.join("song.zip").to_str().unwrap()}));
        assert!(out["warnings"] == json!([]), "{out}");
        let mut t = Session::default();
        run(&mut t, "file.openZip", json!({"path": dir.join("song.zip").to_str().unwrap()}));
        let slicer = t.project.channels.iter().find(|c| c.plugin.kind == PluginKind::Slicer).unwrap();
        assert_eq!(t.slice_frames(&slicer.plugin), cuts);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn export_and_open_share_the_inclusive_package_size_limit() {
        let dir = temp("package-size");
        let path = dir.join("sample.zip");
        let params = json!({"path": path});
        let mut s = Session::default();
        s.add_sample("tone", tone(220.0));
        sampler(&mut s, "tone", 0);
        run(&mut s, "file.exportZip", params.clone());
        let size = std::fs::metadata(&path).unwrap().len();

        assert_eq!(export_zip(&mut s, &params, size).unwrap()["bytes"], size);
        let mut opened = Session::default();
        assert_eq!(open_zip(&mut opened, &params, size).unwrap()["samples"], 1);
        assert!(open_zip(&mut opened, &params, size - 1).unwrap_err().to_string().contains("exceeds"));

        std::fs::write(&path, b"previous destination").unwrap();
        assert!(export_zip(&mut s, &params, size - 1).unwrap_err().to_string().contains("exceeds"));
        assert_eq!(std::fs::read(&path).unwrap(), b"previous destination");
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn corrupt_later_and_unused_entries_preserve_unpacked_files() {
        let dir = temp("unpack-checksums");
        let folder = dir.join("song_unpacked/samples");
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(folder.join("first.wav"), b"previous unpack").unwrap();
        let path = dir.join("song.zip");
        for used in [true, false] {
            let mut project = Project::default();
            for name in ["samples/first.wav", "samples/last.wav"].into_iter().take(if used { 2 } else { 1 }) {
                project.add_channel(Channel { plugin: Plugin { sample: name.into(), ..Plugin::new(PluginKind::Sampler) }, ..Channel::default() }).unwrap();
            }
            let json = serde_json::to_vec(&project).unwrap();
            let mut bytes =
                zip::write(&[(PROJECT_ENTRY, json.as_slice()), ("samples/first.wav", b"new sample"), ("samples/last.wav", b"last payload")]).unwrap();
            let at = bytes.windows(12).position(|w| w == b"last payload").unwrap();
            bytes[at] ^= 1;
            std::fs::write(&path, bytes).unwrap();
            assert!(Session::default().execute("file.openZip", &json!({"path": path})).is_err());
            assert_eq!(std::fs::read(folder.join("first.wav")).unwrap(), b"previous unpack");
            assert!(!folder.join("last.wav").exists());
        }
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// A package at `path` whose project plays each of `samples`, with its bytes.
    fn package_of(path: &Path, samples: &[(&str, &[u8])]) {
        let mut project = Project::default();
        for (name, _) in samples {
            project.add_channel(Channel { plugin: Plugin { sample: (*name).into(), ..Plugin::new(PluginKind::Sampler) }, ..Channel::default() }).unwrap();
        }
        let json = serde_json::to_vec(&project).unwrap();
        let entries: Vec<(&str, &[u8])> = std::iter::once((PROJECT_ENTRY, json.as_slice())).chain(samples.iter().copied()).collect();
        std::fs::write(path, zip::write(&entries).unwrap()).unwrap();
    }

    #[test]
    fn an_open_unpacks_into_a_new_folder_and_leaves_what_was_there() {
        let dir = temp("unpack-fresh");
        let path = dir.join("song.zip");
        let (a, b) = (encode_wav(&tone(220.0), WavFormat::Pcm16), encode_wav(&tone(330.0), WavFormat::Pcm16));
        package_of(&path, &[("samples/a.wav", a.as_slice()), ("samples/b.wav", b.as_slice())]);
        // A folder by that name, with a file the user keeps where a.wav would go and, on Unix, a
        // link to a file outside it where b.wav would go.
        let samples = dir.join("song_unpacked/samples");
        std::fs::create_dir_all(&samples).unwrap();
        std::fs::write(samples.join("a.wav"), b"the user's own").unwrap();
        let outside = dir.join("outside.wav");
        std::fs::write(&outside, b"outside").unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(&outside, samples.join("b.wav")).unwrap();
        let open = || run(&mut Session::default(), "file.openZip", json!({"path": path}));
        for n in [2, 3] {
            let opened = open();
            let folder = dir.join(format!("song_unpacked_{n}"));
            assert!(opened["folder"] == folder.to_str().unwrap() && opened["samples"] == 2, "{opened}");
            assert_eq!((std::fs::read(folder.join("samples/a.wav")).unwrap(), std::fs::read(folder.join("samples/b.wav")).unwrap()), (a.clone(), b.clone()));
        }
        assert_eq!(std::fs::read(samples.join("a.wav")).unwrap(), b"the user's own");
        assert_eq!(std::fs::read(&outside).unwrap(), b"outside");
        // A link in the folder's place is a name taken too: nothing is written through it.
        #[cfg(unix)]
        {
            let elsewhere = dir.join("elsewhere");
            std::fs::create_dir(&elsewhere).unwrap();
            std::os::unix::fs::symlink(&elsewhere, dir.join("song_unpacked_4")).unwrap();
            assert_eq!(open()["folder"], dir.join("song_unpacked_5").to_str().unwrap());
            assert_eq!(std::fs::read_dir(&elsewhere).unwrap().count(), 0);
        }
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_sample_is_pointed_at_by_what_it_named_in_the_package() {
        // Unpacked beside a relative package, the first sample's new path is also a later member's name.
        let packaged = ["samples/a.wav", "samples/song_unpacked/samples/a.wav"].map(String::from);
        let mut samples = packaged.to_vec();
        point(samples.iter_mut(), &packaged, "samples/a.wav", "samples/song_unpacked/samples/a.wav");
        point(samples.iter_mut(), &packaged, "samples/song_unpacked/samples/a.wav", "samples/song_unpacked/samples/song_unpacked/samples/a.wav");
        assert_eq!(samples, ["samples/song_unpacked/samples/a.wav", "samples/song_unpacked/samples/song_unpacked/samples/a.wav"]);
    }

    #[test]
    fn a_path_unpacked_again_after_its_folder_was_removed_plays_the_new_bytes() {
        let dir = temp("unpack-again");
        let path = dir.join("song.zip");
        let mut s = Session::default();
        let mut open = |hz: f32| {
            let wav = encode_wav(&tone(hz), WavFormat::Pcm16);
            package_of(&path, &[("samples/a.wav", wav.as_slice())]);
            let opened = run(&mut s, "file.openZip", json!({"path": path}));
            assert_eq!(opened["folder"], dir.join("song_unpacked").to_str().unwrap(), "{opened}");
            let i = s.project.channels.iter().position(|ch| ch.plugin.sample.ends_with("a.wav")).unwrap();
            let sample = s.project.channels[i].plugin.sample.clone();
            let heard = s.sample(&sample).unwrap().channels.clone();
            assert_eq!(heard, loopcraft_audiofile::decode(wav, Some("wav")).unwrap().channels);
            // What the audio editor holds of the sample (edits, a gain envelope, marks, a selection)
            // was made on the old bytes, so the open drops it.
            let editor = &s.view.audio_editor;
            let fresh = editor.edits.is_empty() && editor.envelope.is_empty() && editor.markers.is_empty() && editor.selection.is_none();
            assert!(s.editing.work.is_none() && fresh, "nothing made on the old bytes is left");
            run(&mut s, "audio.edit", json!({"channel": i}));
            run(&mut s, "audio.op", json!({"op": "reverse"}));
            run(&mut s, "audio.envelope", json!({"points": [[0, -60]]}));
            run(&mut s, "audio.marker", json!({"at": 300}));
            run(&mut s, "audio.select", json!({"from": 100, "to": 200}));
            assert!(!s.view.audio_editor.markers.is_empty() && s.view.audio_editor.selection.is_some());
            std::fs::remove_dir_all(dir.join("song_unpacked")).unwrap();
            let revision = s.sample_revision(&sample);
            (sample, revision)
        };
        let (first, before) = open(220.0);
        let (again, after) = open(330.0);
        assert_eq!(first, again, "the second open reuses the freed path");
        assert!(after > before, "a picture of the sample is redrawn");
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_package_with_no_sample_to_unpack_names_no_folder() {
        let dir = temp("no-samples");
        let mut s = Session::default();
        run(&mut s, "file.exportZip", json!({"path": dir.join("song.zip").to_str().unwrap()}));
        // A folder by the name an open would use, made by something else.
        std::fs::create_dir(dir.join("song_unpacked")).unwrap();
        let mut t = Session::default();
        let opened = run(&mut t, "file.openZip", json!({"path": dir.join("song.zip").to_str().unwrap()}));
        assert!(opened["folder"].is_null() && opened["samples"] == 0, "{opened}");
        assert!(!dir.join("song_unpacked_2").exists(), "no folder is made");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn an_open_that_fails_after_writing_a_sample_leaves_it_and_names_its_folder() {
        let dir = temp("unpack-partial");
        let path = dir.join("song.zip");
        // A valid package whose second sample can't be written: no file system takes a name that long.
        let long = format!("samples/{}.wav", "x".repeat(300));
        package_of(&path, &[("samples/a.wav", &b"first"[..]), (long.as_str(), &b"second"[..])]);
        let mut s = Session::default();
        run(&mut s, "channel.step", json!({"step": 3}));
        let before = s.project.clone();
        let error = s.execute("file.openZip", &json!({"path": path})).unwrap_err().to_string();
        let folder = dir.join("song_unpacked");
        assert!(error.contains(&format!("cannot unpack {long}")) && error.ends_with(&format!("what it unpacked is left in {}", folder.display())), "{error}");
        assert!(*s.project == *before);
        // The first sample stays where it was unpacked.
        assert_eq!(std::fs::read(folder.join("samples/a.wav")).unwrap(), b"first");
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// A sample whose whole path the system could not open again is not unpacked: the open fails
    /// and keeps the open project.
    #[cfg(unix)]
    #[test]
    fn a_sample_too_deep_to_load_again_fails_the_open_and_keeps_the_project() {
        let dir = temp("unpack-deep");
        let path = dir.join("song.zip");
        let deep = format!("samples/{}x.wav", format!("{}/", "d".repeat(200)).repeat(25));
        package_of(&path, &[("samples/a.wav", &b"first"[..]), (deep.as_str(), &b"deep"[..])]);
        let mut s = Session::default();
        run(&mut s, "channel.step", json!({"step": 3}));
        let before = s.project.clone();
        let error = s.execute("file.openZip", &json!({"path": path})).unwrap_err().to_string();
        assert!(error.contains("longer than") && error.contains("what it unpacked is left in"), "{error}");
        assert!(*s.project == *before);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn samples_whose_names_differ_only_by_case_each_open_with_their_own_bytes() {
        let dir = temp("unpack-case");
        let path = dir.join("song.zip");
        package_of(&path, &[("samples/Kick.wav", &b"upper"[..]), ("samples/kick.wav", &b"lower"[..])]);
        let mut s = Session::default();
        let opened = run(&mut s, "file.openZip", json!({"path": path}));
        assert_eq!(opened["samples"], 2, "{opened}");
        let paths: Vec<String> = s.project.channels.iter().map(|c| c.plugin.sample.clone()).filter(|p| !p.is_empty()).collect();
        // Two names a case-insensitive file system tells apart, each with the bytes packaged under its name.
        assert_ne!(paths[0].to_lowercase(), paths[1].to_lowercase());
        assert_eq!(paths.iter().map(|p| std::fs::read(p).unwrap()).collect::<Vec<_>>(), [b"upper".to_vec(), b"lower".to_vec()]);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn malformed_and_hostile_packages_are_errors_and_write_nothing() {
        let dir = temp("hostile").join("inner");
        std::fs::create_dir_all(&dir).unwrap();
        let project = |sample: &str| {
            let mut p = Project::default();
            p.add_channel(Channel { plugin: Plugin { sample: sample.to_string(), ..Plugin::new(PluginKind::Sampler) }, ..Channel::default() }).unwrap();
            serde_json::to_vec(&p).unwrap()
        };
        // The writer refuses names that leave their folder, so a hostile entry is written under a
        // placeholder of the same length and renamed in the local header and the directory.
        let package = |sample: &str| {
            let placeholder = "Q".repeat(sample.len());
            let mut bytes = zip::write(&[(PROJECT_ENTRY, project(sample)), (placeholder.as_str(), encode_wav(&tone(220.0), WavFormat::Pcm16))]).unwrap();
            let (from, to) = (placeholder.as_bytes(), sample.as_bytes());
            let mut at = 0;
            while let Some(found) = bytes[at..].windows(from.len()).position(|w| w == from) {
                bytes[at + found..at + found + from.len()].copy_from_slice(to);
                at += found + from.len();
            }
            bytes
        };
        let open = |s: &mut Session, name: &str, bytes: &[u8]| {
            let path = dir.join(name);
            std::fs::write(&path, bytes).unwrap();
            s.execute("file.openZip", &json!({"path": path.to_str().unwrap()}))
        };
        let good = package("samples/a.wav");
        let mut corrupt = good.clone();
        let at = corrupt.windows(4).position(|w| w == b"RIFF").unwrap();
        corrupt[at + 60] ^= 1;
        let absolute = dir.join("evil.wav");
        // A sample that deflates a thousandfold: refused, never expanded in memory.
        let mut bomb = zip::CraftZipWriter::new();
        bomb.add(PROJECT_ENTRY, &project("samples/a.wav"), zip::Compression::Stored).unwrap();
        bomb.add("samples/a.wav", &vec![0u8; 16 << 20], zip::Compression::Deflated).unwrap();
        let cases = [
            ("compressed", bomb.finish().unwrap()),
            ("garbage", vec![0x42; 5000]),
            ("empty", Vec::new()),
            ("truncated", good[..good.len() / 2].to_vec()),
            ("cut short", good[..good.len() - 1].to_vec()),
            ("checksum", corrupt),
            ("no project", zip::write(&[("samples/a.wav", b"x")]).unwrap()),
            ("not json", zip::write(&[(PROJECT_ENTRY, b"{ not json")]).unwrap()),
            ("parent", package("../evil.wav")),
            ("nested parent", package("samples/../../evil.wav")),
            ("backslash", package("samples\\..\\..\\evil.wav")),
            ("drive", package("C:/evil.wav")),
            ("absolute", package(absolute.to_str().unwrap())),
            ("rooted", package("/evil.wav")),
        ];
        let mut s = Session::default();
        run(&mut s, "channel.step", json!({"step": 3}));
        let before = s.project.clone();
        for (name, bytes) in &cases {
            assert!(open(&mut s, &format!("{name}.zip"), bytes).is_err(), "{name}");
            assert!(*s.project == *before && s.can_undo(), "{name}: a failed open keeps the open project");
        }
        assert!(s.execute("file.openZip", &json!({"path": dir.join("nowhere.zip").to_str().unwrap()})).is_err());
        assert!(s.execute("file.openZip", &json!({})).is_err());
        // File ▸ Open reports a package without a project the same way and keeps the open one.
        assert!(s.execute("file.open", &json!({"path": dir.join("no project.zip").to_str().unwrap()})).is_err());
        assert!(*s.project == *before && s.can_undo());
        // Nothing was unpacked, inside or outside the folder.
        let files = |d: &Path| std::fs::read_dir(d).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).collect::<Vec<_>>();
        assert!(files(&dir).iter().all(|f| f.ends_with(".zip")), "{:?}", files(&dir));
        assert_eq!(files(dir.parent().unwrap()), ["inner"]);

        // Entries outside samples/ are never unpacked, even when the project asks for them.
        let odd = open(&mut s, "odd.zip", &package("other/a.wav")).unwrap();
        assert!(odd["samples"] == 0 && odd["warnings"].as_array().unwrap().len() == 1 && !dir.join("odd_unpacked").exists(), "{odd}");
        let fine = open(&mut s, "fine.zip", &good).unwrap();
        assert!(fine["samples"] == 1 && fine["warnings"] == json!([]) && dir.join("fine_unpacked").join("samples").join("a.wav").is_file(), "{fine}");
        std::fs::remove_dir_all(dir.parent().unwrap()).unwrap();
    }

    #[test]
    fn flac_export_matches_the_wav_export() {
        let dir = temp("flac");
        let mut s = Session::default();
        run(&mut s, "file.openDemo", json!({}));
        let at = |name: &str| dir.join(name).to_str().unwrap().to_string();
        let params = |name: &str, bits: Option<u32>| json!({"path": at(name), "mode": "pattern", "bits": bits, "sample_rate": 22050, "tail": 0.5});
        let decode = |name: &str| loopcraft_audiofile::decode(std::fs::read(at(name)).unwrap(), name.rsplit('.').next()).unwrap();
        let wav = run(&mut s, "file.export", params("p.wav", Some(16)));
        let flac = run(&mut s, "file.exportFlac", params("p.flac", Some(16)));
        assert!(flac["peak"].as_f64().unwrap() > 0.05 && flac["frames"] == wav["frames"] && flac["seconds"] == wav["seconds"], "{flac}");
        let (w, f) = (decode("p.wav"), decode("p.flac"));
        assert_eq!((f.sample_rate, f.channels.len(), f.frames() as u64), (22050, 2, wav["frames"].as_u64().unwrap()));
        assert!(w == f, "lossless: the same samples as the 16-bit WAV");
        assert!(std::fs::metadata(at("p.flac")).unwrap().len() * 10 < std::fs::metadata(at("p.wav")).unwrap().len() * 8);
        // 24 bits by default; other depths are refused.
        run(&mut s, "file.exportFlac", params("deep.flac", None));
        let deep = std::fs::read(at("deep.flac")).unwrap();
        assert_eq!((decode("deep.flac").frames(), (deep[20] & 1) << 4 | deep[21] >> 4), (w.frames(), 23), "bits per sample, minus one, in STREAMINFO");
        for bits in [32, 12, 0] {
            assert!(s.execute("file.exportFlac", &params("bad.flac", Some(bits))).is_err());
        }
        assert!(s.execute("file.exportFlac", &json!({"path": at("bad.flac"), "mode": "sideways"})).is_err() && !Path::new(&at("bad.flac")).exists());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn ogg_export_decodes_to_the_song_and_refuses_a_bitrate_out_of_range() {
        let (mut s, dir) = demo();
        let at = |name: &str| dir.join(name).to_str().unwrap().to_string();
        let options = json!({"mode": "loop", "sample_rate": 44100, "tail_mode": "cut"});
        let wav = read(export(&mut s, "file.export", &dir.join("l.wav"), &[options.clone(), json!({"bits": 32})])["path"].as_str().unwrap());
        let name = at("l.ogg");
        // The depth and dither of the other formats are not Ogg Vorbis's: they are passed over, not refused.
        let out = export(&mut s, "file.exportOgg", Path::new(&name), &[options.clone(), json!({"bitrate": 160, "bits": 16, "dither": true})]);
        assert!(out["frames"] == wav.frames() && out["peak"].as_f64().unwrap() > 0.05, "{out}");
        let ogg = read(&name);
        assert_eq!((ogg.sample_rate, ogg.channels.len()), (44100, 2));
        assert!(ogg.frames() >= wav.frames() && ogg.frames() <= wav.frames() + 2048);
        // A lossy copy: about 160 kbit/s, far smaller than the 32-bit WAV.
        let (bytes, secs) = (std::fs::metadata(&name).unwrap().len() as f64, wav.frames() as f64 / 44100.0);
        assert!(bytes * 8.0 / secs / 1000.0 < 320.0, "{} kbit/s", bytes * 8.0 / secs / 1000.0);
        for bitrate in [32, 600] {
            assert!(s.execute("file.exportOgg", &json!({"path": at("bad.ogg"), "bitrate": bitrate})).is_err() && !Path::new(&at("bad.ogg")).exists());
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn mp3_export_decodes_to_the_song_at_every_bitrate() {
        let (mut s, dir) = demo();
        let at = |name: &str| dir.join(name).to_str().unwrap().to_string();
        let options = json!({"mode": "loop", "sample_rate": 32000, "tail_mode": "cut"});
        let wav = read(export(&mut s, "file.export", &dir.join("l.wav"), &[options.clone(), json!({"bits": 32})])["path"].as_str().unwrap());
        let delay = loopcraft_audiofile::MP3_DELAY;
        let (mut size, mut last) = (0, 0.0);
        // The depth and dither of the other formats are not MP3's: they are passed over, not refused.
        for (kbps, extra) in
            [(128, json!({"bitrate": 128, "bits": 16, "dither": true})), (192, json!({"bitrate": null})), (320, json!({"bitrate": 320, "bits": 12}))]
        {
            let name = at(&format!("{kbps}.mp3"));
            let out = export(&mut s, "file.exportMp3", Path::new(&name), &[options.clone(), extra]);
            assert!(out["frames"] == wav.frames() && out["peak"].as_f64().unwrap() > 0.05, "{out}");
            let (bytes, mp3) = (std::fs::metadata(&name).unwrap().len(), read(&name));
            // Whole frames of 1152 samples: as many as hold the song behind the decoder's delay.
            assert_eq!((mp3.sample_rate, mp3.channels.len(), mp3.frames()), (32000, 2, (wav.frames() + delay).div_ceil(1152) * 1152));
            assert_eq!(bytes, mp3.frames() as u64 / 1152 * 144 * kbps / 32, "the bitrate is the size of the file");
            let pairs = wav.channels.iter().zip(&mp3.channels).flat_map(|(w, m)| w.iter().zip(&m[delay..]));
            let (signal, error) = pairs.fold((0.0, 0.0), |(s, e), (w, m)| (s + w * w, e + (w - m) * (w - m)));
            let ratio = 10.0 * (signal / error).log10();
            println!("{kbps}: {ratio}");
            assert!(bytes > size && ratio > last && ratio > 15.0, "{kbps} kbit/s: {ratio} dB in {bytes} bytes");
            (size, last) = (bytes, ratio);
        }
        // Stems as MP3, through the one export command.
        let stems = export(&mut s, "file.export", &dir.join("stems"), &[options, json!({"format": "mp3", "split": "channels", "bitrate": 128})]);
        let files: Vec<&str> = stems["files"].as_array().unwrap().iter().map(|f| f.as_str().unwrap()).collect();
        assert!(!files.is_empty() && files.iter().all(|f| f.ends_with(".mp3") && read(f).frames() == read(&at("128.mp3")).frames()), "{stems}");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// The demo song at a low rate, with a loop region over its second bar.
    fn demo() -> (Session, std::path::PathBuf) {
        let mut s = Session::default();
        run(&mut s, "file.openDemo", json!({}));
        let bar = s.project.bar_ticks();
        run(&mut s, "transport.loop", json!({"start": bar, "end": bar * 2}));
        (s, temp(&format!("export-{:?}", std::thread::current().id())))
    }

    /// Runs export command `id` to `path` with every object of `options` as its parameters.
    fn export(s: &mut Session, id: &str, path: &Path, options: &[Value]) -> Value {
        let mut p = json!({"path": path.to_str().unwrap()});
        for o in options {
            p.as_object_mut().unwrap().extend(o.as_object().unwrap().clone());
        }
        run(s, id, p)
    }

    fn read(path: &str) -> AudioBuffer {
        loopcraft_audiofile::decode(std::fs::read(path).unwrap(), path.rsplit('.').next()).unwrap()
    }

    #[test]
    fn a_file_exported_without_a_format_is_what_its_name_says() {
        let (mut s, dir) = demo();
        let options = json!({"mode": "pattern", "sample_rate": 32000, "tail_mode": "cut"});
        let mut start_of = |name: &str, extra: Value| {
            export(&mut s, "file.export", &dir.join(name), &[options.clone(), extra]);
            std::fs::read(dir.join(name)).unwrap()[..4].to_vec()
        };
        let mp3 = start_of("named.mp3", json!({"format": "mp3"}));
        assert_ne!(mp3, b"RIFF");
        for (name, start) in [
            ("a.wav", b"RIFF".as_slice()),
            ("a.flac", b"fLaC"),
            ("a.mp3", &mp3),
            ("A.MP3", &mp3),
            ("a.ogg", b"OggS"),
            ("a.mid", b"MThd"),
            ("a.midi", b"MThd"),
            ("a.take2", b"RIFF"),
            ("mp3", b"RIFF"),
        ] {
            assert_eq!(start_of(name, json!({})), start, "{name}");
            assert_eq!(start_of(name, json!({"format": null, "split": null})), start, "{name}, with nulls");
        }
        assert_eq!(start_of("b.mp3", json!({"format": "wav"})), b"RIFF", "a format given wins over the name");
        // A split export's path is a folder, whatever it is called.
        let stems = export(&mut s, "file.export", &dir.join("stems.mp3"), &[options, json!({"split": "channels"})]);
        let files = stems["files"].as_array().unwrap();
        assert!(!files.is_empty() && files.iter().all(|f| f.as_str().unwrap().ends_with(".wav")), "{stems}");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_midi_export_replaces_the_file_whole() {
        let (mut s, dir) = demo();
        let (path, kept) = (dir.join("song.mid"), dir.join("kept.mid"));
        std::fs::write(&path, b"old").unwrap();
        std::fs::hard_link(&path, &kept).unwrap();
        s.execute("file.export", &json!({"path": path})).unwrap();
        // A new file took the name: a write that failed would have left the old one.
        assert_eq!(std::fs::read(&kept).unwrap(), b"old");
        assert_eq!(&std::fs::read(&path).unwrap()[..4], b"MThd");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// Without a `format` a link at a `.mid` name is replaced, as by the WAV written there before,
    /// and the file behind it kept. Asking for MIDI still writes through the link.
    #[cfg(unix)]
    #[test]
    fn a_midi_export_without_a_format_does_not_write_through_a_link() {
        let (mut s, dir) = demo();
        let (link, behind) = (dir.join("song.mid"), dir.join("behind.mid"));
        std::fs::write(&behind, b"old").unwrap();
        std::os::unix::fs::symlink(&behind, &link).unwrap();
        s.execute("file.export", &json!({"path": link})).unwrap();
        assert!(std::fs::read(&behind).unwrap() == b"old", "the file behind the link was written");
        assert!(!link.symlink_metadata().unwrap().is_symlink());
        assert_eq!(&std::fs::read(&link).unwrap()[..4], b"MThd");

        std::fs::remove_file(&link).unwrap();
        std::os::unix::fs::symlink(&behind, &link).unwrap();
        s.execute("file.export", &json!({"path": link, "format": "midi"})).unwrap();
        assert_eq!(&std::fs::read(&behind).unwrap()[..4], b"MThd");
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 2, "no staging file is left");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn invalid_midi_background_leaves_no_export() {
        let (mut s, dir) = demo();
        let path = dir.join("song.mid");
        for background in [json!("yes"), json!(true), json!(1)] {
            let result = s.execute("file.export", &json!({"format": "midi", "path": path, "background": background}));
            assert!(matches!(result, Err(Error::BadParam(_))), "{background}: {result:?}");
            assert!(!path.exists());
        }
        std::fs::remove_dir(dir).unwrap();
    }

    #[test]
    fn ranges_and_tail_modes_set_the_length() {
        let (mut s, dir) = demo();
        let rate = 8000.0;
        // A range is rendered to the frame that covers its end.
        let frames = |seconds: f64| (seconds * rate - 1e-6).ceil() as u64;
        let seconds = |mode: Range| RenderOptions { mode, ..RenderOptions::default() }.seconds(&s).unwrap();
        let (song, bar, pattern) = (seconds(Range::Auto), seconds(Range::Loop), seconds(Range::Pattern));
        assert!(song > bar * 3.0 && bar > 1.0, "{song} {bar}");
        let mut export = |name: &str, options: Value| {
            let out = export(&mut s, "file.export", &dir.join(name), &[json!({"sample_rate": rate, "bits": 16}), options]);
            (out["frames"].as_u64().unwrap(), read(out["path"].as_str().unwrap()))
        };
        // Cut ends on the range to the frame, whatever still rings.
        let (cut, cut_audio) = export("cut.wav", json!({"tail_mode": "cut"}));
        assert_eq!((cut, cut_audio.frames() as u64), (frames(song), frames(song)));
        // Leave runs on, for no longer than the tail allowed; the default is today's behaviour.
        let (left, _) = export("leave.wav", json!({"tail": 1.5}));
        assert!(left > cut && left <= cut + frames(1.5), "{left} after {cut}");
        assert_eq!(export("leave-named.wav", json!({"tail": 1.5, "tail_mode": "leave", "mode": "song", "split": "single", "format": "wav"})).0, left);
        assert_eq!(export("no-tail.wav", json!({"tail": 0})).0, cut);
        // Wrap is as long as cut, with the remainder mixed into the start.
        let (wrapped, wrapped_audio) = export("wrap.wav", json!({"tail_mode": "wrap", "tail": 0.5}));
        assert_eq!(wrapped, cut);
        // The tail is in the first half second.
        assert!(wrapped_audio.channels[0][..4000] != cut_audio.channels[0][..4000]);
        assert_eq!(wrapped_audio.channels[0][4000..], cut_audio.channels[0][4000..wrapped as usize], "and nowhere after it");
        // The loop region and the pattern are their own lengths.
        let (region, region_audio) = export("loop.wav", json!({"mode": "loop", "tail_mode": "cut"}));
        assert!(region == frames(bar) && region_audio.peak() > 0.05, "{region}");
        assert_eq!(export("pattern.wav", json!({"mode": "pattern", "tail_mode": "cut"})).0, frames(pattern));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// An installed instrument or effect under `name` that no build of the tests loads.
    fn installed(name: &str, uid: u64, instrument: bool) -> Plugin {
        let hosted = loopcraft_project::Hosted {
            format: loopcraft_project::Format::Vst3,
            path: "x.vst3".into(),
            id: name.into(),
            name: name.into(),
            uid,
            ..Default::default()
        };
        Plugin::of_hosted(hosted, instrument)
    }

    /// Adds the channel "Lead", played by an installed instrument that does not load. With
    /// `notes`, it plays every note any channel of the demo plays, so it sounds in the loop.
    fn lead(s: &mut Session, notes: bool) -> usize {
        let project = s.edit();
        let ch = project.add_channel(Channel { name: "Lead".into(), plugin: installed("Surge XT", 901, true), ..Channel::default() }).unwrap();
        let id = project.channels[ch].id;
        for pattern in project.patterns.iter_mut().filter(|_| notes) {
            let all: Vec<_> = pattern.notes.values().flatten().cloned().collect();
            pattern.notes.insert(id, all);
        }
        ch
    }

    /// Adds the installed effect `name` (which does not load) to mixer track 1: its slot.
    fn reverb(s: &mut Session, uid: u64, enabled: bool) -> usize {
        let effects = &mut s.edit().mixer[1].effects;
        effects.push(loopcraft_project::EffectSlot { plugin: installed("Big Verb", uid, false), enabled, ..Default::default() });
        effects.len() - 1
    }

    /// The loop of the demo, cut at its end: what the warnings of these tests are of.
    fn loop_export(s: &mut Session, path: &Path, extra: Value) -> Vec<String> {
        let out = export(s, "file.export", path, &[json!({"mode": "loop", "sample_rate": 8000, "tail_mode": "cut"}), extra]);
        out["warnings"].as_array().unwrap().iter().map(|w| w.as_str().unwrap().to_string()).collect()
    }

    /// The reason a plugin did not load ends the warning, whatever loader the tests have set.
    fn says_why(warning: &str) -> bool {
        warning.ends_with(" installed plugins)") || warning.ends_with("no plugin Surge XT)") || warning.ends_with("no plugin Big Verb)")
    }

    #[test]
    fn mixer_track_render_reports_a_bypassed_effect_after_placement() {
        let (mut s, dir) = demo();
        s.path = Some(dir.join("song.loopproj").to_string_lossy().into_owned());
        reverb(&mut s, 902, true);
        s.jobs.sliced = true;
        run(&mut s, "mixer.renderTracks", json!({"inserts": [1], "background": true}));
        while s.jobs.busy() {
            s.advance_jobs(1 << 20);
        }
        let result = s.jobs.finished.last().unwrap().result.as_ref().unwrap();
        assert_eq!(result["placed"].as_array().unwrap().len(), 1);
        let warning = result["warnings"][0].as_str().unwrap();
        assert!(warning.contains("Big Verb") && warning.contains("passes through") && says_why(warning), "{warning}");
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn an_export_names_the_installed_plugins_that_did_not_load() {
        let (mut s, dir) = demo();
        let ch = lead(&mut s, true);
        let slot = reverb(&mut s, 902, true);
        // Whole mix, and stems of every channel: each plugin is named once, with its place and what it costs.
        for (name, extra) in [("mix.wav", json!({})), ("stems", json!({"split": "channels"}))] {
            let warnings = loop_export(&mut s, &dir.join(name), extra);
            assert_eq!(warnings.len(), 2, "{warnings:?}");
            assert!(
                warnings[0].contains("Lead") && warnings[0].contains("Surge XT") && warnings[0].contains("silent") && says_why(&warnings[0]),
                "{warnings:?}"
            );
            assert!(
                warnings[1].contains(&s.project.mixer[1].name)
                    && warnings[1].contains("Big Verb")
                    && warnings[1].contains("passes through")
                    && says_why(&warnings[1]),
                "{warnings:?}"
            );
        }
        // A muted channel is not heard, so its plugin is not worth a warning.
        run(&mut s, "channel.set", json!({"channel": ch, "muted": true}));
        let effect_warning = loop_export(&mut s, &dir.join("muted.wav"), json!({}));
        assert_eq!(effect_warning.len(), 1);
        assert!(effect_warning[0].contains("Big Verb"));
        run(&mut s, "mixer.set", json!({"insert": 1, "bypass": true}));
        assert!(loop_export(&mut s, &dir.join("bypassed.wav"), json!({})).is_empty());
        run(&mut s, "mixer.set", json!({"insert": 1, "bypass": false}));
        assert_eq!(loop_export(&mut s, &dir.join("restored.wav"), json!({})), effect_warning);
        // Nor is an effect that is switched off.
        run(&mut s, "mixer.effect", json!({"insert": 1, "slot": slot, "enabled": false}));
        assert!(loop_export(&mut s, &dir.join("off.wav"), json!({})).is_empty());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn an_instrument_that_is_not_heard_in_the_export_is_not_blamed() {
        let (mut s, dir) = demo();
        // No notes in the loop: the instrument would have played nothing.
        lead(&mut s, false);
        assert!(loop_export(&mut s, &dir.join("quiet.wav"), json!({})).is_empty());
        // Notes in the loop, routed through a muted mixer track: nothing of it reaches the file.
        let (mut s, _) = demo();
        let ch = lead(&mut s, true);
        let track = s.project.mixer.len() - 1;
        s.edit().channels[ch].insert = track;
        run(&mut s, "mixer.set", json!({"insert": track, "muted": true}));
        assert!(loop_export(&mut s, &dir.join("muted.wav"), json!({})).is_empty());
        // The same track unmuted: now it would have been heard.
        run(&mut s, "mixer.set", json!({"insert": track, "muted": false}));
        assert_eq!(loop_export(&mut s, &dir.join("heard.wav"), json!({})).len(), 1);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn an_instrument_is_blamed_where_a_send_opens_under_its_held_note() {
        let dir = temp("held");
        // One note held four bars by an installed instrument that does not load, on mixer track 1,
        // whose only way out is its send to track 2, shut as the note starts. With `opens`, a curve
        // turns the send up from the second bar, while the note is still held.
        let warnings = |opens: bool| {
            let mut s = Session::default();
            let bar = s.project.bar_ticks();
            let project = s.edit();
            let ch = project.add_channel(Channel { name: "Pad".into(), plugin: installed("Surge XT", 901, true), insert: 1, ..Channel::default() }).unwrap();
            let id = project.channels[ch].id;
            project.patterns[0].notes.insert(id, vec![loopcraft_project::Note { key: 60, start: 0, len: bar * 4, ..Default::default() }]);
            project.mixer[1].to_master = false;
            project.mixer[1].sends = vec![loopcraft_project::Send { to: 2, level: 0.0, sidechain: false }];
            run(&mut s, "playlist.addClip", json!({"pattern": 0, "track": 0, "start": 0, "len": bar * 4}));
            if opens {
                run(&mut s, "automation.add", json!({"target": {"type": "send-level", "insert": 1, "to": 2}, "points": [[0, 1.0]]}));
                let automation = s.project.automation.len() - 1;
                run(&mut s, "playlist.addClip", json!({"automation": automation, "track": 1, "start": bar, "len": bar * 2}));
            }
            let name = dir.join(if opens { "opens.wav" } else { "shut.wav" });
            let out = export(&mut s, "file.export", &name, &[json!({"mode": "song", "sample_rate": 8000, "tail_mode": "cut"})]);
            out["warnings"].as_array().unwrap().iter().map(|w| w.as_str().unwrap().to_string()).collect::<Vec<_>>()
        };
        let opened = warnings(true);
        assert!(opened.len() == 1 && opened[0].contains("Pad") && opened[0].contains("Surge XT"), "{opened:?}");
        // The send never opens: nothing of the instrument would have been heard.
        assert!(warnings(false).is_empty());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn an_instrument_whose_notes_lie_outside_the_export_is_not_blamed() {
        let dir = temp("outside");
        // An installed instrument that does not load plays half a bar at the start of bars 1 and
        // 4 of the song. What is exported is the loop over bar `at` (counting from 1) alone.
        let warnings = |at: u32| {
            let mut s = Session::default();
            let bar = s.project.bar_ticks();
            let project = s.edit();
            let ch = project.add_channel(Channel { name: "Pad".into(), plugin: installed("Surge XT", 901, true), ..Channel::default() }).unwrap();
            let id = project.channels[ch].id;
            project.patterns[0].notes.insert(id, vec![loopcraft_project::Note { key: 60, start: 0, len: bar / 2, ..Default::default() }]);
            for start in [0, bar * 3] {
                run(&mut s, "playlist.addClip", json!({"pattern": 0, "track": 0, "start": start, "len": bar}));
            }
            run(&mut s, "transport.loop", json!({"start": bar * (at - 1), "end": bar * at}));
            let out = export(&mut s, "file.export", &dir.join(format!("bar{at}.wav")), &[json!({"mode": "loop", "sample_rate": 8000, "tail_mode": "cut"})]);
            out["warnings"].as_array().unwrap().iter().map(|w| w.as_str().unwrap().to_string()).collect::<Vec<_>>()
        };
        // Bars 2 and 3 lie between the notes: the instrument would have played nothing there.
        assert_eq!(warnings(2), Vec::<String>::new());
        assert_eq!(warnings(3), Vec::<String>::new());
        // Bars 1 and 4 have them.
        for at in [1, 4] {
            let heard = warnings(at);
            assert!(heard.len() == 1 && heard[0].contains("Pad") && heard[0].contains("Surge XT"), "bar {at}: {heard:?}");
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn an_effect_is_blamed_as_automation_switches_it_in_the_export() {
        let (mut s, dir) = demo();
        let bar = s.project.bar_ticks();
        // A curve on an effect's switch, on a playlist track of its own, from `start` for three bars.
        let switch = |s: &mut Session, slot: usize, on: f32, start: u32| {
            run(s, "automation.add", json!({"target": {"type": "effect-enabled", "insert": 1, "slot": slot}, "points": [[0, on]]}));
            let (automation, track) = (s.project.automation.len() - 1, s.project.tracks.len() - 1);
            run(s, "playlist.addClip", json!({"automation": automation, "track": track, "start": start, "len": bar * 3}));
        };
        // Saved off, switched on for the second half of the loop: it is missed there.
        let slot = reverb(&mut s, 902, false);
        switch(&mut s, slot, 1.0, bar + bar / 2);
        let warnings = loop_export(&mut s, &dir.join("on.wav"), json!({}));
        assert!(warnings.len() == 1 && warnings[0].contains("Big Verb"), "{warnings:?}");
        // Saved on, switched off all through the loop: it was never wanted.
        let (mut s, _) = demo();
        let slot = reverb(&mut s, 902, true);
        switch(&mut s, slot, 0.0, 0);
        assert!(loop_export(&mut s, &dir.join("off.wav"), json!({})).is_empty());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn two_copies_of_one_installed_effect_are_each_named() {
        let (mut s, dir) = demo();
        reverb(&mut s, 902, true);
        reverb(&mut s, 903, true);
        let warnings = loop_export(&mut s, &dir.join("two.wav"), json!({}));
        assert!(warnings.len() == 2 && warnings[0] != warnings[1] && warnings.iter().all(|w| w.contains("Big Verb")), "{warnings:?}");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn playlist_markers_become_cue_points_of_a_wav_file_when_asked() {
        let (mut s, dir) = demo();
        let mut project = (*s.project).clone();
        project.tempo = 120.0;
        let marker = |tick: u32| Marker { tick, name: format!("at {tick}"), ..Marker::default() };
        let bar = project.bar_ticks();
        // Two beats into the song, the loop region's (bar 2) start, a beat into it and end, and one past it.
        project.markers = vec![marker(PPQ), marker(2 * PPQ), marker(bar), marker(bar + PPQ), marker(2 * bar), marker(3 * bar)];
        s.replace_project(project, None).unwrap();
        run(&mut s, "transport.loop", json!({"start": bar, "end": bar * 2}));
        let at = |name: &str| dir.join(name).to_str().unwrap().to_string();
        let base = json!({"sample_rate": 48000, "tail_mode": "cut", "bits": 24});
        let mut export = |name: &str, options: Value| {
            export(&mut s, "file.export", &dir.join(name), &[base.clone(), options]);
            std::fs::read(at(name)).unwrap()
        };
        let marked = export("marked.wav", json!({"mode": "song", "markers": true}));
        assert_eq!(loopcraft_audiofile::wav_markers(&marked), [24000, 48000, 96000, 120_000, 192_000, 288_000]);
        // Off, the default: the same audio and no cue points.
        let (plain, off) = (export("plain.wav", json!({"mode": "song"})), export("off.wav", json!({"mode": "song", "markers": false})));
        assert!(plain == off && loopcraft_audiofile::wav_markers(&plain).is_empty());
        assert!(read(&at("marked.wav")) == read(&at("plain.wav")), "the cue points change nothing that is heard");
        // The loop region's file counts from the region's start and holds only the markers in it:
        // the one on its end is where the file has already ended.
        assert_eq!(loopcraft_audiofile::wav_markers(&export("loop.wav", json!({"mode": "loop", "markers": true}))), [0, 24000]);
        assert_eq!(read(&at("loop.wav")).frames(), 96000);
        // A pattern has no playlist markers, and other formats take none.
        assert!(loopcraft_audiofile::wav_markers(&export("pattern.wav", json!({"mode": "pattern", "markers": true}))).is_empty());
        let flac = export("song.flac", json!({"mode": "song", "markers": true, "format": "flac"}));
        assert!(loopcraft_audiofile::wav_markers(&flac).is_empty());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn cue_points_sit_where_skips_jumps_and_stops_take_the_song() {
        let (mut s, dir) = demo();
        let mut project = (*s.project).clone();
        project.tempo = 120.0;
        let bar = project.bar_ticks();
        let marker = |tick: u32, kind: MarkerKind, to: u32| Marker { tick, kind, to, ..Marker::default() };
        let plain = |tick: u32| marker(tick, MarkerKind::Plain, 0);
        project.markers = vec![
            plain(PPQ),
            // Reached 2 s in, and goes on at the next marker, two bars on, on the same frame.
            marker(bar, MarkerKind::Skip, 0),
            plain(3 * bar),
            // Reached 4 s in, and goes on at bar 6 (no marker there), over the marker at bar 5.
            marker(4 * bar, MarkerKind::Jump, 6 * bar),
            plain(5 * bar),
            plain(7 * bar),
            // The song ends 8 s in, before bar 9.
            marker(8 * bar, MarkerKind::Stop, 0),
            plain(9 * bar),
        ];
        s.replace_project(project, None).unwrap();
        let path = dir.join("song.wav");
        export(&mut s, "file.export", &path, &[json!({"mode": "song", "markers": true, "sample_rate": 48000, "tail_mode": "cut"})]);
        let cues = loopcraft_audiofile::wav_markers(&std::fs::read(&path).unwrap());
        let frames = read(path.to_str().unwrap()).frames();
        // (To the end of the block the stop marker falls in.)
        assert!((384_000..385_024).contains(&frames), "the song stops at the stop marker: {frames}");
        // The stop marker's own cue is there only when the file goes on past it.
        let before_stop: Vec<usize> = cues.iter().copied().filter(|f| *f < 384_000).collect();
        assert_eq!(before_stop, [24000, 96000, 192_000, 288_000]);
        assert!(cues.iter().all(|f| *f < frames) && cues.len() <= 5, "{cues:?} in {frames} frames");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn depths_round_trip_and_normalise_hits_its_peak() {
        let (mut s, dir) = demo();
        let at = |name: &str| dir.join(name).to_str().unwrap().to_string();
        let base = json!({"mode": "loop", "tail_mode": "cut", "sample_rate": 8000});
        let mut export = |id: &str, name: &str, options: Value| export(&mut s, id, &dir.join(name), &[base.clone(), options]);
        let float = export("file.export", "32.wav", json!({"bits": 32}));
        let exact = read(&at("32.wav"));
        assert!((f64::from(exact.peak()) - float["peak"].as_f64().unwrap()).abs() < 1e-6, "32-bit float is the mix itself");
        for (id, name, bits, step) in
            [("file.export", "16.wav", 16, 1.0 / 32767.0), ("file.export", "24.wav", 24, 1.0 / 8_388_607.0), ("file.exportFlac", "16.flac", 16, 1.0 / 32767.0)]
        {
            export(id, name, json!({"bits": bits}));
            let back = read(&at(name));
            let worst = exact.channels.iter().flatten().zip(back.channels.iter().flatten()).map(|(a, b)| (a - b).abs()).fold(0.0, f32::max);
            // Half a step of rounding, and the decoder's scale is a step in full scale off the encoder's.
            assert!(back.frames() == exact.frames() && worst <= step * 1.5, "{name}: {worst}");
        }
        // Dither is noise of a step at most, and only at 16 bits.
        export("file.export", "dithered.wav", json!({"bits": 16, "dither": true}));
        let (plain, dithered) = (read(&at("16.wav")), read(&at("dithered.wav")));
        let differ = plain.channels[0].iter().zip(&dithered.channels[0]).filter(|(a, b)| a != b).count();
        let worst = plain.channels[0].iter().zip(&dithered.channels[0]).map(|(a, b)| (a - b).abs()).fold(0.0, f32::max);
        assert!(differ > plain.frames() / 10 && worst < 2.5 / 32768.0, "{differ} samples differ by up to {worst}");
        export("file.export", "24-dither.wav", json!({"bits": 24, "dither": true}));
        assert!(read(&at("24-dither.wav")) == read(&at("24.wav")));
        // Normalising brings the peak to the level asked for, up or down.
        for (name, target) in [("up.wav", 0.0f32), ("down.wav", -12.0)] {
            let out = export("file.export", name, json!({"bits": 32, "normalize": target}));
            let want = db_to_gain(target);
            assert!((read(&at(name)).peak() - want).abs() < 1e-4 && (out["peak"].as_f64().unwrap() as f32 - want).abs() < 1e-4, "{name}: {out}");
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn wav_channels_keep_both_sides_mix_them_or_keep_one_in_mixes_and_stems() {
        let dir = temp("channels");
        let mut s = Session::default();
        // A low tone hard left on insert 1 at the start, a high one hard right on insert 2 half a bar on.
        for (name, hz, step, pan, insert) in [("low", 220.0, 0, -1.0, 1), ("high", 880.0, 8, 1.0, 2)] {
            s.add_sample(name, tone(hz));
            sampler(&mut s, name, step);
            let channel = s.project.channels.len() - 1;
            run(&mut s, "channel.set", json!({"channel": channel, "pan": pan, "insert": insert}));
        }
        let mut project = (*s.project).clone();
        project.mixer.iter_mut().for_each(|insert| insert.effects.clear());
        s.replace_project(project, None).unwrap();
        let base = json!({"mode": "pattern", "tail_mode": "cut", "sample_rate": 22050, "bits": 16});
        let at = |name: &str| dir.join(name).to_str().unwrap().to_string();
        // The loudest sample of each channel in the first half of the file (the low tone) and in the second (the high one).
        let halves = |audio: &AudioBuffer| {
            let half = audio.frames() / 2;
            let peak = |samples: &[f32]| samples.iter().fold(0.0f32, |m, x| m.max(x.abs()));
            audio
                .channels
                .iter()
                .map(|c| (peak(&c[..half]) > 0.05, peak(&c[half..]) > 0.05, peak(&c[..half]) < 1e-4 || peak(&c[half..]) < 1e-4))
                .collect::<Vec<_>>()
        };
        // The size of a WAV file's audio data, as its data chunk gives it.
        let data = |bytes: &[u8]| {
            let at = bytes.windows(4).position(|w| w == b"data").unwrap() + 4;
            u32::from_le_bytes(bytes[at..at + 4].try_into().unwrap()) as usize
        };
        // The files at `path` (one, or a folder of stems), by name.
        let written = |path: std::path::PathBuf| {
            let mut files: Vec<_> = if path.is_dir() { std::fs::read_dir(&path).unwrap().map(|e| e.unwrap().path()).collect() } else { vec![path] };
            files.sort();
            files.into_iter().map(|f| (f.file_name().unwrap().to_string_lossy().into_owned(), std::fs::read(&f).unwrap())).collect::<Vec<_>>()
        };
        // Exports `name` at once and in the background: the two write the same files.
        std::fs::create_dir_all(dir.join("background")).unwrap();
        s.jobs.sliced = true;
        let both = |s: &mut Session, name: &str, more: Value| {
            export(s, "file.export", &dir.join(name), &[base.clone(), more.clone()]);
            export(s, "file.export", &dir.join("background").join(name), &[base.clone(), more, json!({"background": true})]);
            while s.jobs.busy() {
                s.poll_jobs();
            }
            assert!(s.jobs.finished.last().is_some_and(|ended| ended.result.is_ok()), "{name}");
            let files = written(dir.join(name));
            assert!(files == written(dir.join("background").join(name)), "{name}: the background export differs");
            files
        };
        // Per layout, what each channel of the mix (or master), insert 1 and insert 2 holds: stereo keeps
        // the sides apart, merged mono holds both tones, each side only its own, and a stem whose side is
        // silent is still written, silent.
        let (low, high, silent, both_tones) = ((true, false, true), (false, true, true), (false, false, true), (true, true, false));
        let layouts = [
            ("stereo", [vec![low, high], vec![low, silent], vec![silent, high]]),
            ("mono", [vec![both_tones], vec![low], vec![high]]),
            ("left", [vec![low], vec![low], vec![silent]]),
            ("right", [vec![high], vec![silent], vec![high]]),
        ];
        // Per layout, the frames and audio data size of the mix and of each stem.
        let mut sizes = Vec::new();
        for (layout, holds) in layouts {
            let mix = both(&mut s, &format!("{layout}.wav"), json!({"channels": layout}));
            let stems = both(&mut s, layout, json!({"channels": layout, "split": "tracks"}));
            let names: Vec<&str> = stems.iter().map(|(name, _)| name.as_str()).collect();
            assert_eq!(names, ["00 Master.wav", "01 Insert 1.wav", "02 Insert 2.wav"], "{layout}: every audible insert has a file");
            let want = std::iter::once(&holds[0]).chain(&holds);
            sizes.push(
                mix.iter()
                    .chain(&stems)
                    .zip(want)
                    .map(|((name, bytes), want)| {
                        let audio = loopcraft_audiofile::decode(bytes.clone(), Some("wav")).unwrap();
                        assert_eq!(halves(&audio), *want, "{layout}: {name}");
                        (audio.frames(), data(bytes))
                    })
                    .collect::<Vec<_>>(),
            );
        }
        // A one-channel file is as long as its stereo counterpart, with half its audio data.
        let stereo = &sizes[0];
        assert!(stereo.iter().all(|&(frames, data)| frames > 0 && data == frames * 4), "{stereo:?}");
        for one in &sizes[1..] {
            assert_eq!(*one, stereo.iter().map(|&(frames, data)| (frames, data / 2)).collect::<Vec<_>>());
        }
        // Normalising comes after the channels are chosen: the one side left reaches the peak asked for.
        let out = export(&mut s, "file.export", &dir.join("loud.wav"), &[base.clone(), json!({"channels": "right", "normalize": -1.0, "bits": 32})]);
        assert!((read(&at("loud.wav")).peak() - db_to_gain(-1.0)).abs() < 1e-4, "{out}");
        // Other formats stay stereo.
        export(&mut s, "file.exportFlac", &dir.join("still.flac"), &[base.clone(), json!({"channels": "mono"})]);
        assert_eq!(read(&at("still.flac")).channels.len(), 2);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn stems_add_up_to_the_mix() {
        let (mut s, dir) = demo();
        // No effects, a master too quiet to clip, and two channels on one insert.
        run(&mut s, "channel.set", json!({"channel": 0, "insert": 1}));
        run(&mut s, "channel.set", json!({"channel": 1, "insert": 1}));
        let mut project = (*s.project).clone();
        for insert in &mut project.mixer {
            insert.effects.clear();
        }
        project.mixer[0].volume = 0.25;
        s.replace_project(project, None).unwrap();
        let at = |name: &str| dir.join(name).to_str().unwrap().to_string();
        let options = json!({"mode": "pattern", "tail_mode": "cut", "sample_rate": 8000, "bits": 32});
        let stems = |s: &mut Session, id: &str, name: &str, more: Value| export(s, id, &dir.join(name), &[options.clone(), more]);
        let sum = |out: &Value| {
            let files: Vec<AudioBuffer> = out["files"].as_array().unwrap().iter().map(|f| read(f.as_str().unwrap())).collect();
            let mut mix = vec![0.0f32; files[0].frames()];
            files.iter().for_each(|f| mix.iter_mut().zip(&f.channels[0]).for_each(|(m, x)| *m += x));
            (files.len(), mix)
        };
        stems(&mut s, "file.export", "mix.wav", json!({}));
        let mix = read(&at("mix.wav"));
        let sounding =
            (0..s.project.channels.len()).filter(|i| s.project.patterns[0].notes.get(&s.project.channels[*i].id).is_some_and(|n| !n.is_empty())).count();
        assert!(sounding >= 3 && mix.peak() > 0.05, "{sounding} channels play in the pattern");
        for (id, name, more) in [
            ("file.exportStems", "channels", json!({})),
            ("file.exportStems", "tracks", json!({"split": "tracks"})),
            ("file.export", "also-tracks", json!({"split": "tracks"})),
        ] {
            let out = stems(&mut s, id, name, more);
            // Channel files add up to the mix; of mixer tracks, the master's file is the mix.
            let (files, total) = if name == "channels" {
                sum(&out)
            } else {
                let master = out["files"][0].as_str().unwrap();
                assert!(master.ends_with("00 Master.wav"), "{out}");
                (out["files"].as_array().unwrap().len(), read(master).channels[0].clone())
            };
            let worst = total.iter().zip(&mix.channels[0]).map(|(a, b)| (a - b).abs()).fold(0.0, f32::max);
            assert!(worst < 1e-3, "{name}: the files differ from the mix by {worst}");
            assert!(if name == "channels" { files == sounding } else { files <= sounding && files >= 2 }, "{name}: {out}");
        }
        let tracks: Vec<String> = std::fs::read_dir(at("tracks")).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).collect();
        assert!(tracks.iter().any(|f| f.starts_with("01 ")) && tracks.iter().all(|f| f.ends_with(".wav")), "{tracks:?}");
        // FLAC stems, and a muted channel gets no file.
        run(&mut s, "channel.set", json!({"channel": 0, "muted": true}));
        let out = stems(&mut s, "file.exportStems", "flac", json!({"format": "flac", "bits": 16}));
        let files = out["files"].as_array().unwrap();
        assert!(files.len() == sounding - 1 && files.iter().all(|f| f.as_str().unwrap().ends_with(".flac")), "{out}");
        assert!(!s.project.channels[1].muted && s.project.channels[0].muted, "the project itself is untouched");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn playlist_track_stems_line_up_and_part_lanes_that_share_a_channel() {
        let (mut s, dir) = demo();
        // One channel's notes in two one-bar patterns: on track 1 at bar 1, on track 2 at bar 3.
        let mut project = (*s.project).clone();
        for insert in &mut project.mixer {
            insert.effects.clear();
        }
        project.mixer[0].volume = 0.25;
        let (bar, id) = (project.bar_ticks(), project.channels[0].id);
        let notes = project.patterns[0].notes.get(&id).cloned().unwrap_or_default();
        assert!(!notes.is_empty(), "the demo's first channel plays in its first pattern");
        let first = project.patterns.len();
        for name in ["A", "B"] {
            project.patterns.push(Pattern { name: name.into(), notes: [(id, notes.clone())].into(), bars: 1, ..Pattern::default() });
        }
        let clip = |track: usize, start: u32, index: usize| Clip {
            track,
            start,
            len: bar,
            offset: 0,
            source: ClipSource::Pattern { index },
            muted: false,
            group: 0,
            audio: Default::default(),
        };
        project.clips = vec![clip(0, 0, first), clip(1, 2 * bar, first + 1)];
        // Automation alone makes no file.
        project.automation.push(Default::default());
        project.clips.push(Clip { source: ClipSource::Automation { index: project.automation.len() - 1 }, ..clip(2, 0, 0) });
        project.tracks[0].name = "Lane A".into();
        project.tracks[1].name = String::new();
        project.tracks[2].name = "Moves".into();
        s.replace_project(project, None).unwrap();
        let options = json!({"mode": "song", "tail_mode": "cut", "sample_rate": 8000, "bits": 32});
        export(&mut s, "file.export", &dir.join("mix.wav"), std::slice::from_ref(&options));
        let mix = read(dir.join("mix.wav").to_str().unwrap());
        let lane_options = [options, json!({"split": "lanes"})];
        let out = export(&mut s, "file.export", &dir.join("lanes"), &lane_options);
        let files: Vec<&str> = out["files"].as_array().unwrap().iter().map(|f| f.as_str().unwrap()).collect();
        let names: Vec<&str> = files.iter().map(|f| f.rsplit('/').next().unwrap()).collect();
        assert_eq!(names, ["01 Lane A.wav", "02 Track 2.wav"], "{out}");
        let (a, b) = (read(files[0]), read(files[1]));
        assert!(a.frames() == mix.frames() && b.frames() == mix.frames(), "every file runs from the start of the song");
        let frame = |tick: u32| (song_secs(&s.project, f64::from(tick)) * 8000.0) as usize;
        let peak = |audio: &AudioBuffer, from: u32, to: u32| audio.channels[0][frame(from)..frame(to)].iter().fold(0.0f32, |m, x| m.max(x.abs()));
        assert!(peak(&a, 0, bar) > 0.01 && peak(&b, 2 * bar, 3 * bar) > 0.01, "each lane plays its notes");
        assert!(peak(&b, 0, 2 * bar) < 1e-6 && peak(&a, 2 * bar, 3 * bar) < 1e-3, "and only its own");
        let worst = (0..mix.frames()).map(|i| (a.channels[0][i] + b.channels[0][i] - mix.channels[0][i]).abs()).fold(0.0, f32::max);
        assert!(worst < 1e-3, "the lanes add up to the mix: {worst}");
        assert_eq!(s.project.clips.iter().filter(|c| c.muted).count(), 0, "the project itself is untouched");
        run(&mut s, "mixer.set", json!({"insert": 0, "volume": 1e-6}));
        let quiet = export(&mut s, "file.export", &dir.join("quiet"), &lane_options);
        let quiet_files = quiet["files"].as_array().unwrap();
        assert_eq!(quiet_files.len(), files.len());
        for file in quiet_files {
            let peak = read(file.as_str().unwrap()).peak();
            assert!(peak > 0.0 && peak < 1e-5, "quiet lane peak {peak}");
        }
        // A pattern has no playlist tracks.
        let p = json!({"path": dir.join("pattern").to_str().unwrap(), "mode": "pattern", "split": "lanes"});
        assert!(s.execute("file.export", &p).is_err() && !dir.join("pattern").exists());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn the_master_effects_can_be_left_out() {
        let (mut s, dir) = demo();
        run(&mut s, "mixer.addEffect", json!({"insert": 0, "kind": "reverb"}));
        let effects = s.project.mixer[0].effects.len();
        let at = |name: &str| dir.join(name).to_str().unwrap().to_string();
        let mut peak = |name: &str, master_fx: bool| {
            let p = json!({"path": at(name), "mode": "pattern", "sample_rate": 8000, "bits": 32, "master_fx": master_fx, "tail": 3});
            let out = run(&mut s, "file.export", p);
            (out["frames"].as_u64().unwrap(), read(&at(name)))
        };
        let ((wet_frames, wet), (dry_frames, dry)) = (peak("wet.wav", true), peak("dry.wav", false));
        assert!(wet != dry && wet_frames > dry_frames, "the reverb rings on: {wet_frames} against {dry_frames}");
        assert_eq!(s.project.mixer[0].effects.len(), effects, "the project keeps its effects");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn insert_and_master_effects_are_left_out_independently() {
        let dir = temp(&format!("insert-fx-{:?}", std::thread::current().id()));
        let mut s = Session::default();
        let mut click = vec![0.0f32; 64];
        click[0] = 0.5;
        s.add_sample("click", AudioBuffer { sample_rate: 22050, channels: vec![click] });
        sampler(&mut s, "click", 0);
        let channel = s.project.channels.len() - 1;
        run(&mut s, "channel.set", json!({"channel": channel, "insert": 1}));
        run(&mut s, "mixer.set", json!({"insert": 0, "volume": 1.0}));
        // An echo half a second after the click on the insert, 6 dB less on the master.
        run(&mut s, "mixer.addEffect", json!({"insert": 1, "kind": "delay"}));
        for (param, value) in [("time", 0.5), ("feedback", 0.0), ("wet", 1.0), ("ping_pong", 0.0)] {
            run(&mut s, "mixer.effect", json!({"insert": 1, "slot": 0, "param": param, "value": value}));
        }
        run(&mut s, "mixer.addEffect", json!({"insert": 0, "kind": "widener"}));
        for (param, value) in [("width", 1.0), ("gain", -6.0)] {
            run(&mut s, "mixer.effect", json!({"insert": 0, "slot": 0, "param": param, "value": value}));
        }
        run(&mut s, "playlist.addClip", json!({"start": 0, "pattern": 0}));
        let live = s.project.mixer.clone();
        let mut export = |name: &str, insert_fx: Option<bool>, master_fx: bool| {
            let path = dir.join(name).to_str().unwrap().to_string();
            let mut p = json!({"path": path, "mode": "song", "sample_rate": 8000, "bits": 32, "tail": 1, "master_fx": master_fx});
            if let Some(on) = insert_fx {
                p["insert_fx"] = json!(on);
            }
            run(&mut s, "file.export", p);
            read(&path).channels.swap_remove(0)
        };
        let loud = |x: &[f32]| x.iter().fold(0.0f32, |m, x| m.max(x.abs()));
        let (click, echo) = (|x: &[f32]| loud(&x[..200]), |x: &[f32]| loud(&x[200..]));
        let both = export("both.wav", None, true);
        let inserts = export("inserts.wav", Some(true), false);
        let master = export("master.wav", Some(false), true);
        let neither = export("neither.wav", Some(false), false);
        // The insert effects are on unless left out: the echo follows the click.
        assert_eq!(export("on.wav", Some(true), true), both);
        assert!(echo(&both) > 0.05 && echo(&inserts) > 0.05, "{} {}", echo(&both), echo(&inserts));
        // Without them the click stays dry: nothing follows it.
        for dry in [&master, &neither] {
            assert!(click(dry) > 0.1 && echo(dry) < 1e-4, "{} {}", click(dry), echo(dry));
        }
        // The master's 6 dB come with master processing alone, whatever the inserts do.
        let ratio = click(&master) / click(&neither);
        assert!((ratio - 0.5).abs() < 0.02, "{ratio}");
        let ratio = echo(&both) / echo(&inserts);
        assert!((ratio - 0.5).abs() < 0.02, "{ratio}");
        assert_eq!(s.project.mixer, live, "the live mix is untouched");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn mixer_track_files_are_each_inserts_own_output() {
        let dir = temp(&format!("own-output-{:?}", std::thread::current().id()));
        let mut s = Session::default();
        let mut click = vec![0.0f32; 64];
        click[0] = 0.5;
        s.add_sample("click", AudioBuffer { sample_rate: 22050, channels: vec![click] });
        sampler(&mut s, "click", 0);
        let channel = s.project.channels.len() - 1;
        run(&mut s, "channel.set", json!({"channel": channel, "insert": 1}));
        // The delay return receives the click only through its send.
        run(&mut s, "mixer.set", json!({"insert": 1, "name": "Click"}));
        run(&mut s, "mixer.set", json!({"insert": 2, "name": "Echo"}));
        run(&mut s, "mixer.set", json!({"insert": 0, "volume": 1.0}));
        run(&mut s, "mixer.send", json!({"insert": 1, "to": 2, "level": 1.0}));
        run(&mut s, "mixer.addEffect", json!({"insert": 2, "kind": "delay"}));
        for (param, value) in [("time", 0.5), ("feedback", 0.0), ("wet", 1.0), ("ping_pong", 0.0)] {
            run(&mut s, "mixer.effect", json!({"insert": 2, "slot": 0, "param": param, "value": value}));
        }
        run(&mut s, "mixer.addEffect", json!({"insert": 0, "kind": "distortion"}));
        run(&mut s, "mixer.effect", json!({"insert": 0, "slot": 0, "param": "drive", "value": 1.0}));
        run(&mut s, "playlist.addClip", json!({"start": 0, "pattern": 0}));
        // The stored send is closed. Only its song automation feeds the delay.
        run(&mut s, "automation.add", json!({"target": {"type": "send-level", "insert": 1, "to": 2}, "points": [[0, 1.0]], "place": true}));
        Arc::make_mut(&mut s.project).mixer[1].sends[0].level = 0.0;
        let export = |s: &mut Session, name: &str, master_fx: bool, include_master: bool, expected: &[&str]| {
            let p = json!({"path": dir.join(name).to_str().unwrap(), "split": "tracks", "mode": "song", "sample_rate": 8000, "bits": 32, "tail": 1, "master_fx": master_fx, "include_master": include_master});
            let out = run(s, "file.export", p);
            let files: Vec<&str> = out["files"].as_array().unwrap().iter().map(|f| f.as_str().unwrap()).collect();
            let names: Vec<&str> = files.iter().map(|f| Path::new(f).file_name().unwrap().to_str().unwrap()).collect();
            assert_eq!(names, expected);
            files.iter().map(|f| read(f).channels).collect::<Vec<_>>()
        };
        let names = ["00 Master.wav", "01 Click.wav", "02 Echo.wav"];
        let wet = export(&mut s, "wet", true, true, &names);
        let dry = export(&mut s, "dry", false, true, &names);
        assert_eq!(export(&mut s, "no-master", true, false, &names[1..]), wet[1..]);
        assert!(!dir.join("no-master").join(names[0]).exists());
        let loud = |x: &[f32]| x.iter().fold(0.0f32, |m, x| m.max(x.abs()));
        let differ = |a: &[f32], b: &[f32]| a.iter().zip(b).map(|(a, b)| (a - b).abs()).fold(0.0f32, f32::max);
        let (master, insert, ret) = (&wet[0][0], &wet[1][0], &wet[2][0]);
        // The insert is the click alone: no echo, no distortion, whatever the master does.
        assert!(loud(&insert[..200]) > 0.1 && loud(&insert[200..]) < 1e-4, "{}", loud(&insert[200..]));
        assert!(differ(insert, &dry[1][0]) < 1e-6 && differ(ret, &dry[2][0]) < 1e-6);
        // The return holds its echo.
        assert!(loud(&ret[400..]) > 0.05, "{}", loud(&ret[400..]));
        // The master is the two together, through its distortion when that is asked for.
        let sum: Vec<f32> = insert.iter().zip(ret).map(|(a, b)| a + b).collect();
        assert!(differ(&dry[0][0], &sum) < 1e-3, "{}", differ(&dry[0][0], &sum));
        assert!(differ(master, &sum) > 0.01);
        assert!(s.project.mixer[2].to_master && s.project.mixer[0].effects.len() == 1, "the project itself is untouched");
        let mut previous_master = wet[0].clone();
        for (target, value) in [("insert-volume", 0.45), ("insert-pan", 0.9)] {
            run(&mut s, "automation.add", json!({"target": {"type": target, "insert": 0}, "points": [[0, value]], "place": true}));
            let automated = export(&mut s, target, true, true, &names);
            assert_eq!(automated[1..], wet[1..]);
            assert_ne!(automated[0], previous_master);
            previous_master.clone_from(&automated[0]);
        }
        run(&mut s, "mixer.set", json!({"insert": 0, "muted": true}));
        assert_eq!(export(&mut s, "muted-master", true, true, &names[1..]), wet[1..]);
        run(&mut s, "mixer.set", json!({"insert": 2, "muted": true}));
        let options = RenderOptions { split: Split::Tracks, ..RenderOptions::default() };
        assert!(stems(&s.project, &options, "").iter().all(|part| part.insert != Some(2)));
        assert_eq!(export(&mut s, "muted-return", true, true, &names[1..2]), wet[1..2]);
        run(&mut s, "mixer.set", json!({"insert": 2, "muted": false}));
        assert_eq!(export(&mut s, "restored-return", true, true, &names[1..]), wet[1..]);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn loop_stems_limit_the_click_and_keep_its_delayed_return() {
        let dir = temp("loop-return");
        let mut s = Session::default();
        run(&mut s, "transport.tempo", json!({"bpm": 120}));
        run(&mut s, "transport.loop", json!({"start": 0, "end": 48}));
        s.add_sample("click", AudioBuffer { sample_rate: 8000, channels: vec![vec![0.5; 64]] });
        sampler(&mut s, "click", 0);
        let channel = s.project.channels.len() - 1;
        run(&mut s, "channel.set", json!({"channel": channel, "insert": 1, "volume": 1.0}));
        Arc::make_mut(&mut s.project).mixer[1].volume = 4.0;
        run(&mut s, "playlist.addClip", json!({"start": 0, "pattern": 0}));
        run(&mut s, "mixer.send", json!({"insert": 1, "to": 2, "level": 0.25}));
        run(&mut s, "mixer.set", json!({"insert": 2, "name": "Echo"}));
        run(&mut s, "mixer.addEffect", json!({"insert": 2, "kind": "delay"}));
        for (param, value) in [("time", 1.0), ("feedback", 0.0), ("wet", 1.0), ("ping_pong", 0.0)] {
            run(&mut s, "mixer.effect", json!({"insert": 2, "slot": 0, "param": param, "value": value}));
        }

        let mut options = json!({"path": dir, "split": "tracks", "include_master": true, "mode": "loop", "sample_rate": 8000, "bits": 32, "tail": 1});
        let out = run(&mut s, "file.export", options.clone());
        let files = out["files"].as_array().unwrap();
        assert_eq!(files.len(), 3);
        assert_eq!(read(files[1].as_str().unwrap()).peak(), 1.0);
        let master = read(dir.join("00 Master.wav").to_str().unwrap());
        assert!(master.channels[0].get(4000..4064).is_some_and(|click| click.iter().any(|s| s.abs() > 0.05)));
        let echo = read(dir.join("02 Echo.wav").to_str().unwrap());
        assert!(echo.frames() > 4000 && echo.frames() <= 10000);
        let left = &echo.channels[0];
        assert!(left[2000..4000].iter().all(|s| *s == 0.0));
        // The return receives the original post-fader signal, before the insert WAV is limited.
        assert!(left[4000..].iter().any(|s| s.abs() > 0.25));

        // A one-beat echo folds onto the click when the loop itself is one beat.
        run(&mut s, "transport.loop", json!({"start": 0, "end": 96}));
        run(&mut s, "mixer.send", json!({"insert": 1, "to": 2, "level": 1.0}));
        options["tail_mode"] = json!("wrap");
        options["path"] = json!(dir.join("wrap"));
        run(&mut s, "file.export", options);
        let wrapped = read(dir.join("wrap/02 Echo.wav").to_str().unwrap());
        assert_eq!(wrapped.frames(), 4000);
        assert_eq!(wrapped.peak(), 1.0);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn the_full_mix_beside_the_stems_is_switched_like_the_other_options() {
        for (given, on) in [(json!(0), false), (json!("false"), false), (json!(1), true), (json!("true"), true), (json!(null), true)] {
            let options = RenderOptions::default().with(&json!({"include_master": given})).unwrap();
            assert_eq!(options.include_master, on, "{given}");
        }
        assert!(RenderOptions::default().with(&json!({"include_master": "no thanks"})).is_err());
    }

    #[test]
    fn bad_options_are_refused_and_write_nothing() {
        let (mut s, dir) = demo();
        let path = dir.join("bad").to_str().unwrap().to_string();
        let before = s.project.clone();
        for (id, options) in [
            ("file.export", json!({"bits": 12})),
            ("file.export", json!({"bits": 8})),
            ("file.exportFlac", json!({"bits": 32})),
            ("file.exportStems", json!({"bits": 20})),
            ("file.exportStems", json!({"format": "flac", "bits": 32})),
            ("file.export", json!({"mode": "sideways"})),
            ("file.export", json!({"mode": 3})),
            ("file.export", json!({"tail_mode": "fade"})),
            ("file.export", json!({"split": "stems"})),
            ("file.exportStems", json!({"split": "everything"})),
            ("file.exportMp3", json!({"bitrate": 100})),
            ("file.exportMp3", json!({"bitrate": 0})),
            ("file.export", json!({"format": "mp3", "bitrate": -192})),
            ("file.exportMp3", json!({"sample_rate": 96000})),
            ("file.exportStems", json!({"format": "mp3", "sample_rate": 22050})),
            ("file.export", json!({"format": "aiff"})),
            ("file.export", json!({"normalize": 3})),
            ("file.export", json!({"normalize": -200})),
            ("file.export", json!({"normalize": "loud"})),
            ("file.export", json!({"channels": "surround"})),
            ("file.export", json!({"format": "midi", "mode": "loop"})),
            // A number given as anything else is refused, not exported at the default.
            ("file.export", json!({"bits": "16"})),
            ("file.export", json!({"sample_rate": "32000"})),
            ("file.exportMp3", json!({"bitrate": "320"})),
            ("file.export", json!({"tail": true})),
        ] {
            let mut p = options.clone();
            p["path"] = json!(path);
            assert!(matches!(s.execute(id, &p), Err(Error::BadParam(_))), "{id} {options}");
        }
        let midi_lanes = json!({"path": path, "format": "midi", "split": "lanes"});
        assert!(matches!(s.execute("file.export", &midi_lanes), Err(Error::BadParam(msg)) if msg.contains("playlist stems require an audio format")));
        // No loop region, no loop export.
        run(&mut s, "transport.clearLoop", json!({}));
        for split in ["single", "tracks"] {
            assert!(matches!(s.execute("file.export", &json!({"path": path, "mode": "loop", "split": split})), Err(Error::BadParam(_))));
        }
        assert!(RenderOptions { mode: Range::Loop, ..RenderOptions::default() }.seconds(&s).is_err());
        assert!(matches!(s.execute("file.export", &json!({"bits": 16})), Err(Error::BadParam(_))), "no path");
        assert!(!Path::new(&path).exists() && std::fs::read_dir(&dir).unwrap().next().is_none(), "nothing was written");
        assert!(Arc::ptr_eq(&before, &s.project));
        // The options are the parameters: what the dialog and the CLI send is what a command reads.
        let o = RenderOptions {
            format: Format::Flac,
            mode: Range::Pattern,
            bits: 16,
            tail_mode: Tail::Wrap,
            normalize: Some(-1.0),
            split: Split::Tracks,
            ..RenderOptions::default()
        };
        assert_eq!(RenderOptions::default().with(&json!(o)), Ok(o));
        assert_eq!(RenderOptions::default().with(&json!({"bits": null, "mode": null, "normalize": null})), Ok(RenderOptions::default()));
        // Notes go through the same command.
        let mid = dir.join("song.mid").to_str().unwrap().to_string();
        run(&mut s, "file.export", json!({"path": mid, "format": "midi", "mode": "pattern"}));
        assert!(std::fs::read(&mid).unwrap().starts_with(b"MThd"));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_layered_channel_is_heard_in_a_channel_stem_export() {
        let mut s = Session::default();
        let dir = temp("layer-stems");
        // A layer parent that makes no sound itself (a sampler with no sample), playing a synth under it.
        run(&mut s, "channel.add", json!({"kind": "sampler", "name": "Layer"}));
        let parent = s.project.channels.len() - 1;
        run(&mut s, "channel.add", json!({"kind": "triple-osc", "name": "Pad"}));
        let child = s.project.channels.len() - 1;
        run(&mut s, "channel.layer", json!({"channel": parent, "children": [child]}));
        run(&mut s, "note.add", json!({"channel": parent, "start": 0, "key": 60, "len": 96}));
        let options = json!({"mode": "pattern", "tail_mode": "cut", "sample_rate": 22050});
        let mix = export(&mut s, "file.export", &dir.join("mix.wav"), std::slice::from_ref(&options));
        assert!(mix["peak"].as_f64().unwrap() > 0.01, "the mix has the pad: {mix}");
        let stems = export(&mut s, "file.export", &dir.join("stems"), &[options, json!({"split": "channels"})]);
        let files = stems["files"].as_array().unwrap();
        assert!(!files.is_empty(), "the pad heard in the mix is in no stem: {stems}");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// Channel stems add up to the mix when layers play channels: each sound is in one file, once.
    #[test]
    fn channel_stems_of_layers_add_up_to_the_mix() {
        let synth = |s: &mut Session, name: &str| {
            run(s, "channel.add", json!({"kind": "triple-osc", "name": name}));
            s.project.channels.len() - 1
        };
        let holder = |s: &mut Session, name: &str| {
            run(s, "channel.add", json!({"kind": "sampler", "name": name}));
            s.project.channels.len() - 1
        };
        let note = |s: &mut Session, channel: usize, start: u32, key: u8| {
            run(s, "note.add", json!({"channel": channel, "start": start, "key": key, "len": 96}));
        };
        let layer = |s: &mut Session, parent: usize, children: &[usize]| {
            run(s, "channel.layer", json!({"channel": parent, "children": children}));
        };
        // A child with notes of its own: its notes in its file, the parent's through it in the parent's.
        let own_notes = |s: &mut Session| {
            let (parent, child) = (holder(s, "Layer"), synth(s, "Pad"));
            layer(s, parent, &[child]);
            note(s, parent, 0, 60);
            note(s, child, 192, 67);
        };
        // A layer inside a layer: the top channel's notes reach the synth two levels down.
        let nested = |s: &mut Session| {
            let (top, middle, child) = (holder(s, "Top"), holder(s, "Middle"), synth(s, "Pad"));
            layer(s, top, &[middle]);
            layer(s, middle, &[child]);
            note(s, top, 0, 60);
        };
        // A child the user muted stays silent in every file; its unmuted sibling sounds.
        let muted = |s: &mut Session| {
            let (parent, quiet, loud) = (holder(s, "Layer"), synth(s, "Quiet"), synth(s, "Loud"));
            layer(s, parent, &[quiet, loud]);
            note(s, parent, 0, 60);
            run(s, "channel.set", json!({"channel": quiet, "muted": true}));
        };
        // A child whose own notes make the pattern longer: the parent's stem keeps that length, so the
        // release of the parent's long note through the child is not cut at the end of the first bar.
        let longer = |s: &mut Session| {
            let (parent, child) = (holder(s, "Layer"), synth(s, "Pad"));
            layer(s, parent, &[child]);
            run(s, "note.add", json!({"channel": parent, "start": 0, "key": 60, "len": 372}));
            note(s, child, 768, 67);
        };
        let cases: [(&str, &dyn Fn(&mut Session)); 4] = [("own-notes", &own_notes), ("nested", &nested), ("muted", &muted), ("longer", &longer)];
        for (name, build) in cases {
            let mut s = Session::default();
            build(&mut s);
            // Without effects mixing is a sum, so the stems add up to the mix exactly.
            let mut project = (*s.project).clone();
            project.mixer.iter_mut().for_each(|insert| insert.effects.clear());
            s.replace_project(project, None).unwrap();
            let dir = temp(&format!("layer-sum-{name}"));
            let options = json!({"mode": "pattern", "tail_mode": "cut", "sample_rate": 22050, "bits": 32});
            export(&mut s, "file.export", &dir.join("mix.wav"), std::slice::from_ref(&options));
            let mix = read(dir.join("mix.wav").to_str().unwrap());
            let stems = export(&mut s, "file.export", &dir.join("stems"), &[options, json!({"split": "channels"})]);
            let mut sum = mix.channels.iter().map(|c| vec![0.0f32; c.len()]).collect::<Vec<_>>();
            for file in stems["files"].as_array().unwrap() {
                let stem = read(file.as_str().unwrap());
                let lengths = (stem.channels.first().map(Vec::len), mix.channels.first().map(Vec::len));
                assert_eq!(lengths.0, lengths.1, "{name}: {file} is not as long as the mix");
                for (total, side) in sum.iter_mut().zip(&stem.channels) {
                    total.iter_mut().zip(side).for_each(|(t, x)| *t += x);
                }
            }
            let peak = mix.channels.iter().flatten().fold(0.0f32, |m, x| m.max(x.abs()));
            let off = sum.iter().flatten().zip(mix.channels.iter().flatten()).fold(0.0f32, |m, (a, b)| m.max((a - b).abs()));
            assert!(peak > 0.01 && off < peak * 1e-3, "{name}: the stems differ from the mix by {off} (peak {peak}): {stems}");
            std::fs::remove_dir_all(&dir).unwrap();
        }
    }
}
