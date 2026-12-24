//! The command line as clap derive types. Values arrive typed, so the commands never validate a
//! string; what clap can't say alone is a [`UsageError`], printed and exited like clap's own.

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::str::FromStr;

use clap::error::ErrorKind;
use clap::{ArgGroup, Args, CommandFactory, FromArgMatches, Parser, Subcommand, ValueEnum};

use crate::craft::Bounce;
use crate::paths::{same_target, save_path};

/// The end of `--help` of every command.
const EXIT_STATUS: &str = "Exit status:\n  0  success\n  1  a command failed\n  2  usage error\n\nA process ended by a signal exits 128 + the signal number (130 for Ctrl-C), as in the shell.";

/// The demo songs `--demo` names, First Light without one.
const DEMOS_NOTE: &str = "--demo takes the name of a demo song (first-light, after-hours, rainy-window, tide-pools); First Light without one.";

/// LoopCraft without a window
#[derive(Parser, Debug)]
#[command(name = "loopcraft-cli", version, propagate_version = true, arg_required_else_help = true, after_help = EXIT_STATUS)]
pub(crate) struct Cli {
    #[command(subcommand)]
    pub(crate) command: Command,
}

#[derive(Subcommand, Debug)]
pub(crate) enum Command {
    /// List every command with its parameters
    Commands(CommandsArgs),
    /// Print one command as JSON, with a JSON line to fill in
    Describe(DescribeArgs),
    /// Run a script on a new project (or --project), and bounce or save the result
    ///
    /// A .jsonl file holds one {"id", "params"} object per line (# comments allowed); any other is
    /// a script as `run --script` takes it (see docs/manual/scripts.md). The song is bounced when
    /// there is an arrangement, else (or with --pattern) the selected pattern.
    Script(ScriptArgs),
    /// Build a score whose sections land on the bars of a cue sheet
    ///
    /// The sheet is JSON: {"bpm", "beats_per_bar", "shots": [{"name", "bars"}]}. The score has its
    /// tempo and time signature, drums, bass and a pad, one pattern and marker per shot, and a
    /// final hit. --emit writes it as a JSON-lines script, to edit and run again with `script`.
    Score(ScoreArgs),
    /// Print a project's state as JSON
    #[command(after_help = DEMOS_NOTE)]
    Info(SourceArgs),
    /// Run commands on a project (a new one when none is given)
    ///
    /// A script holds one '<command> [json params]' per line, with variables, repeats and `stop
    /// if` (see docs/manual/scripts.md); each runs whole or not at all. Results are printed as
    /// JSON lines.
    #[command(after_help = DEMOS_NOTE)]
    Run(RunArgs),
    /// Render to a WAV, FLAC or MP3 file, or to one WAV per mixer track
    ///
    /// A FLAC file (16 or 24 bits) when the output ends in .flac, an MP3 file (--kbps kbit/s, 192
    /// unless given; at 32000, 44100 or 48000 Hz) when it ends in .mp3, else WAV. --stems writes
    /// one WAV per mixer track into the folder instead. The song is rendered when the project has
    /// an arrangement, else (or with --pattern) its first pattern.
    #[command(after_help = DEMOS_NOTE)]
    Render(RenderArgs),
    /// Convert audio to WAV, or notes between a MIDI file and a project
    ///
    /// <audio file> <out.wav>: decode WAV, AIFF, FLAC, MP3, Ogg Vorbis, AAC/M4A, ALAC or CAF and
    /// write WAV. <in.mid> <out.loopproj>: make a project of a MIDI file: a channel for each
    /// track (or MIDI channel, or one for all), one pattern (or one every N bars, or from marker
    /// to marker) with its clips, the file's tempo map (unless --no-tempo), time signature and
    /// markers. What the project has no place for is listed as `dropped`, and warnings go to
    /// stderr. <in.loopproj | in.mid> <out.mid>: write a MIDI file of a project (or of another
    /// MIDI file): the song when there is an arrangement, else (or with --what pattern) its first
    /// pattern; a track for each channel, or with --split single one track for all. --expand
    /// writes what is heard (arpeggios, echoes, layers, swing) instead of the notes as written.
    Convert(ConvertArgs),
    /// Serve the Model Context Protocol on stdio
    ///
    /// Headless, or bridged to a running app started with `loopcraft --control <port>` (adds the
    /// UI tools).
    #[command(after_help = DEMOS_NOTE)]
    Mcp(McpArgs),
    /// Send one control-channel request to a running app and print the reply
    Control(ControlArgs),
}

#[derive(Args, Debug)]
pub(crate) struct CommandsArgs {
    /// List only the commands whose id or label contains this
    #[arg(value_name = "FILTER")]
    pub(crate) filter: Option<String>,
    /// Print the list as JSON
    #[arg(long)]
    pub(crate) json: bool,
}

#[derive(Args, Debug)]
pub(crate) struct DescribeArgs {
    /// A command's id, such as `transport.tempo`
    #[arg(value_name = "COMMAND")]
    pub(crate) id: String,
}

#[derive(Args, Debug)]
pub(crate) struct ScriptArgs {
    /// The script: .jsonl, or a .loopscript
    #[arg(value_name = "FILE")]
    pub(crate) file: PathBuf,
    /// Run it on this project instead of a new one
    #[arg(long, value_name = "PROJECT")]
    pub(crate) project: Option<PathBuf>,
    #[command(flatten)]
    pub(crate) made: MadeArgs,
}

#[derive(Args, Debug)]
pub(crate) struct ScoreArgs {
    /// The cue sheet
    #[arg(long, value_name = "SHEET.tempo.json")]
    pub(crate) from_tempo: PathBuf,
    /// The MIDI key of the tonic
    #[arg(long, value_name = "KEY", default_value_t = 45, value_parser = clap::value_parser!(u8).range(0..=127))]
    pub(crate) root: u8,
    /// Write the score as a JSON-lines script
    #[arg(long, value_name = "FILE.jsonl")]
    pub(crate) emit: Option<PathBuf>,
    #[command(flatten)]
    pub(crate) made: MadeArgs,
}

/// What `script` and `score` write of the project they made.
#[derive(Args, Debug)]
pub(crate) struct MadeArgs {
    /// Render to this file: .wav, .flac, .mp3 or .ogg
    #[arg(long, value_name = "FILE")]
    pub(crate) bounce: Option<PathBuf>,
    /// Sample rate of the bounce in Hz (48000)
    #[arg(long, value_name = "HZ", requires = "bounce")]
    pub(crate) rate: Option<u32>,
    /// Bits per sample of the bounce: 16, 24 or (WAV) 32-bit float
    #[arg(long, value_name = "BITS", requires = "bounce", value_parser = wav_bits)]
    pub(crate) bits: Option<u8>,
    /// Seconds effects may ring on after the end (at most 60), `cut` or `wrap`, as for `render`
    #[arg(long, value_name = "SECONDS|cut|wrap", requires = "bounce")]
    pub(crate) tail: Option<TailArg>,
    /// Bring the peak of the bounce to this level in dBFS (-60 to 0)
    #[arg(long, value_name = "DBFS", requires = "bounce", allow_negative_numbers = true, value_parser = peak_level)]
    pub(crate) normalize: Option<f32>,
    /// Bounce the selected pattern, not the song
    #[arg(long, requires = "bounce")]
    pub(crate) pattern: bool,
    /// Save the project, to another file than any that was read
    #[arg(long, value_name = "PATH")]
    pub(crate) save: Option<PathBuf>,
    /// Do not print the result of each command
    #[arg(long)]
    pub(crate) quiet: bool,
}

impl MadeArgs {
    /// The bounce, when there is one.
    pub(crate) fn bounce(&self) -> Option<Bounce<'_>> {
        let path = self.bounce.as_deref()?;
        Some(Bounce { path, rate: self.rate, bits: self.bits, tail: self.tail, normalize: self.normalize, pattern: self.pattern })
    }

    /// Refuses what the exporter would refuse or change, and any output that would replace one of
    /// `inputs` or another output, before anything runs or is written.
    fn check(&self, inputs: &[(&'static str, &Path)], emit: Option<&Path>) -> Result<(), UsageError> {
        if let Some(bounce) = self.bounce() {
            bounce.params().map_err(UsageError::Bounce)?;
        }
        let save = self.save.as_deref().map(|path| save_path(path).ok_or_else(|| UsageError::NotAFile(path.to_owned()))).transpose()?;
        let mut taken = inputs.to_vec();
        for (output, path) in [("--emit", emit), ("--bounce", self.bounce.as_deref()), ("--save", save.as_deref())] {
            let Some(path) = path else { continue };
            if let Some((input, _)) = taken.iter().find(|(_, other)| same_target(path, other)) {
                return Err(UsageError::WouldReplace { output, input, path: path.to_owned(), in_place_helps: false });
            }
            taken.push((output, path));
        }
        Ok(())
    }
}

impl ScriptArgs {
    pub(crate) fn check(&self) -> Result<(), UsageError> {
        let inputs: Vec<_> = std::iter::once(("script", self.file.as_path())).chain(self.project.as_deref().map(|p| ("project", p))).collect();
        self.made.check(&inputs, None)
    }
}

impl ScoreArgs {
    pub(crate) fn check(&self) -> Result<(), UsageError> {
        self.made.check(&[("--from-tempo", &self.from_tempo)], self.emit.as_deref())
    }
}

/// What a subcommand works on: a demo song, a project file, or (for `run`, `mcp`) a new project.
#[derive(Args, Debug)]
pub(crate) struct SourceArgs {
    /// A project file
    #[arg(value_name = "PROJECT", conflicts_with = "demo")]
    pub(crate) project: Option<PathBuf>,
    /// A demo song instead of a project
    #[arg(long, value_name = "NAME", num_args = 0..=1, value_parser = demo_name)]
    pub(crate) demo: Option<Option<String>>,
}

/// One `run` step, in the order on the command line.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Step {
    Command(String),
    Script(PathBuf),
}

#[derive(Args, Debug)]
pub(crate) struct RunArgs {
    #[command(flatten)]
    pub(crate) source: SourceArgs,
    /// Run '<command> [json params]' (repeatable)
    #[arg(short = 'c', value_name = "COMMAND")]
    commands: Vec<String>,
    /// Run a script file (repeatable)
    #[arg(long = "script", value_name = "FILE")]
    scripts: Vec<PathBuf>,
    /// Save the project afterwards, to its own path when none is given
    #[arg(long, value_name = "PATH", num_args = 0..=1)]
    pub(crate) save: Option<Option<PathBuf>>,
    /// Let --save replace the project file that was opened
    #[arg(long, requires = "save")]
    pub(crate) in_place: bool,
    /// `-c` and `--script`, in command-line order. Filled in by [`parse`].
    #[arg(skip)]
    pub(crate) steps: Vec<Step>,
}

#[derive(Args, Debug)]
#[command(group = ArgGroup::new("target").required(true).args(["output", "stems"]))]
pub(crate) struct RenderArgs {
    #[command(flatten)]
    pub(crate) source: SourceArgs,
    /// The file to write: .wav, .flac or .mp3
    #[arg(short = 'o', value_name = "FILE")]
    pub(crate) output: Option<PathBuf>,
    /// A folder to write one WAV per mixer track into
    #[arg(long, value_name = "FOLDER")]
    pub(crate) stems: Option<PathBuf>,
    /// Render the first pattern, not the song
    #[arg(long, conflicts_with = "mode")]
    pub(crate) pattern: bool,
    /// What to render
    #[arg(long, value_enum)]
    pub(crate) mode: Option<RangeArg>,
    /// Sample rate in Hz
    #[arg(long, value_name = "HZ", value_parser = clap::value_parser!(u32).range(1..))]
    pub(crate) rate: Option<u32>,
    /// Bits per sample: 16, 24 or (WAV) 32-bit float
    #[arg(long, value_name = "BITS", value_parser = wav_bits)]
    pub(crate) bits: Option<u8>,
    /// MP3 bit rate in kbit/s
    #[arg(long, value_name = "KBPS", value_parser = clap::value_parser!(u32).range(1..))]
    pub(crate) kbps: Option<u32>,
    /// Seconds effects may ring on after the end (4), `cut` to end on the last bar, or `wrap` to
    /// mix the remainder into the start for a seamless loop
    #[arg(long, value_name = "SECONDS|cut|wrap")]
    pub(crate) tail: Option<TailArg>,
    /// Bring the peak of each file to this level in dBFS (0 or below)
    #[arg(long, value_name = "DBFS", allow_negative_numbers = true, value_parser = peak_level)]
    pub(crate) normalize: Option<f32>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, ValueEnum)]
pub(crate) enum RangeArg {
    Song,
    Pattern,
    Loop,
}

impl RangeArg {
    pub(crate) fn name(self) -> &'static str {
        match self {
            RangeArg::Song => "song",
            RangeArg::Pattern => "pattern",
            RangeArg::Loop => "loop",
        }
    }
}

/// `--tail`: seconds, `cut` or `wrap`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum TailArg {
    Seconds(f32),
    Cut,
    Wrap,
}

#[derive(Debug, PartialEq, thiserror::Error)]
#[error("'{0}' is not a number of seconds, `cut` or `wrap`")]
pub(crate) struct BadTail(String);

impl FromStr for TailArg {
    type Err = BadTail;

    fn from_str(s: &str) -> Result<Self, BadTail> {
        match s {
            "cut" => Ok(TailArg::Cut),
            "wrap" => Ok(TailArg::Wrap),
            _ => s.parse::<f32>().ok().filter(|t| t.is_finite() && *t >= 0.0).map(TailArg::Seconds).ok_or_else(|| BadTail(s.to_string())),
        }
    }
}

#[derive(Debug, PartialEq, thiserror::Error)]
#[error("'{0}' is not 16, 24 or 32")]
pub(crate) struct BadBits(String);

fn wav_bits(s: &str) -> Result<u8, BadBits> {
    s.parse::<u8>().ok().filter(|bits| [16, 24, 32].contains(bits)).ok_or_else(|| BadBits(s.to_string()))
}

#[derive(Debug, PartialEq, thiserror::Error)]
#[error("'{0}' is not a level of 0 dBFS or below")]
pub(crate) struct BadLevel(String);

fn peak_level(s: &str) -> Result<f32, BadLevel> {
    s.parse::<f32>().ok().filter(|level| level.is_finite() && *level <= 0.0).ok_or_else(|| BadLevel(s.to_string()))
}

#[derive(Debug, PartialEq, thiserror::Error)]
#[error("'{name}' is not a demo song (first-light, after-hours, rainy-window, tide-pools)")]
pub(crate) struct UnknownDemo {
    name: String,
}

fn demo_name(s: &str) -> Result<String, UnknownDemo> {
    loopcraft_engine::songs::find(s).map(|_| s.to_string()).ok_or_else(|| UnknownDemo { name: s.to_string() })
}

#[derive(Args, Debug)]
pub(crate) struct ConvertArgs {
    /// An audio file, a MIDI file or a project
    #[arg(value_name = "INPUT")]
    pub(crate) input: PathBuf,
    /// The file to write: .wav, .mid or a project
    #[arg(value_name = "OUTPUT")]
    pub(crate) output: PathBuf,
    /// Audio to WAV: bits per sample, 16, 24 or 32 (float)
    #[arg(long, value_name = "BITS", value_parser = wav_bits)]
    pub(crate) bits: Option<u8>,
    /// MIDI to project: how the tracks become channels; MIDI out: `single` for one track
    #[arg(long, value_name = "SPLIT", value_enum)]
    pub(crate) split: Option<SplitArg>,
    /// MIDI to project: one pattern, one every N bars (`perBars:N`) or from marker to marker
    #[arg(long, value_name = "PATTERNS")]
    pub(crate) patterns: Option<PatternsArg>,
    /// MIDI to project: leave out the file's tempo map
    #[arg(long)]
    pub(crate) no_tempo: bool,
    /// MIDI to project: a grid in ticks
    #[arg(long, value_name = "TICKS")]
    pub(crate) quantize: Option<u32>,
    /// MIDI to project: play every channel on that file's preset of its program
    #[arg(long, value_name = "FILE.sf2")]
    pub(crate) soundfont: Option<PathBuf>,
    /// MIDI out: the song, or the first pattern
    #[arg(long, value_enum)]
    pub(crate) what: Option<WhatArg>,
    /// MIDI out: write what is heard (arpeggios, echoes, layers, swing)
    #[arg(long)]
    pub(crate) expand: bool,
    /// Let OUTPUT replace INPUT
    #[arg(long)]
    pub(crate) in_place: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, ValueEnum)]
pub(crate) enum SplitArg {
    #[value(name = "byTrack")]
    ByTrack,
    #[value(name = "byChannel")]
    ByChannel,
    #[value(name = "single")]
    Single,
}

impl SplitArg {
    pub(crate) fn name(self) -> &'static str {
        match self {
            SplitArg::ByTrack => "byTrack",
            SplitArg::ByChannel => "byChannel",
            SplitArg::Single => "single",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, ValueEnum)]
pub(crate) enum WhatArg {
    Song,
    Pattern,
}

impl WhatArg {
    pub(crate) fn name(self) -> &'static str {
        match self {
            WhatArg::Song => "song",
            WhatArg::Pattern => "pattern",
        }
    }
}

/// `--patterns`: how a MIDI file is cut into patterns.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PatternsArg {
    One,
    PerBars(u32),
    ByMarkers,
}

#[derive(Debug, PartialEq, thiserror::Error)]
#[error("'{0}' is not `one`, `perBars:N` (N from 1) or `byMarkers`")]
pub(crate) struct BadPatterns(String);

impl FromStr for PatternsArg {
    type Err = BadPatterns;

    fn from_str(s: &str) -> Result<Self, BadPatterns> {
        match s {
            "one" => Ok(PatternsArg::One),
            "byMarkers" => Ok(PatternsArg::ByMarkers),
            _ => s
                .strip_prefix("perBars:")
                .and_then(|n| n.parse::<u32>().ok())
                .filter(|n| *n >= 1)
                .map(PatternsArg::PerBars)
                .ok_or_else(|| BadPatterns(s.to_string())),
        }
    }
}

impl PatternsArg {
    /// The engine's spelling.
    pub(crate) fn engine_name(self) -> String {
        match self {
            PatternsArg::One => "one".into(),
            PatternsArg::PerBars(n) => format!("perBars({n})"),
            PatternsArg::ByMarkers => "byMarkers".into(),
        }
    }
}

#[derive(Args, Debug)]
pub(crate) struct ControlAuth {
    /// Sign in to the app with its control token (also LOOPCRAFT_CONTROL_TOKEN)
    #[arg(long, conflicts_with = "control_token_file")]
    pub(crate) control_token: Option<String>,
    /// Read the app's control token from a file (also LOOPCRAFT_CONTROL_TOKEN_FILE)
    #[arg(long, value_name = "FILE")]
    pub(crate) control_token_file: Option<PathBuf>,
}

impl ControlAuth {
    pub(crate) fn token(&self) -> Result<String, crate::error::CliError> {
        loopcraft_automation::client_token(self.control_token.clone(), self.control_token_file.clone()).map_err(crate::error::CliError::Remote)
    }
}

#[derive(Args, Debug)]
pub(crate) struct McpArgs {
    /// Folder the agent can read from (repeat for additional folders)
    #[arg(long, required = true, value_name = "DIR")]
    pub(crate) automation_read_root: Vec<PathBuf>,
    /// Folder the agent can write to (repeat for additional folders)
    #[arg(long, required = true, value_name = "DIR")]
    pub(crate) automation_write_root: Vec<PathBuf>,
    #[command(flatten)]
    pub(crate) auth: ControlAuth,
    #[command(flatten)]
    pub(crate) source: SourceArgs,
    /// Bridge to a running app's control port instead of a headless session
    #[arg(long, value_name = "PORT", conflicts_with_all = ["project", "demo"])]
    pub(crate) bridge: Option<u16>,
}

#[derive(Args, Debug)]
pub(crate) struct ControlArgs {
    #[command(flatten)]
    pub(crate) auth: ControlAuth,
    /// The running app's control port
    #[arg(value_name = "PORT")]
    pub(crate) port: u16,
    /// A control-channel method, such as `engine.inspect`
    #[arg(value_name = "METHOD")]
    pub(crate) method: String,
    /// Parameters as JSON
    #[arg(value_name = "JSON", value_parser = json_params)]
    pub(crate) params: Option<serde_json::Value>,
}

#[derive(Debug, thiserror::Error)]
#[error("not JSON: {0}")]
pub(crate) struct BadJson(serde_json::Error);

fn json_params(s: &str) -> Result<serde_json::Value, BadJson> {
    serde_json::from_str(s).map_err(BadJson)
}

/// A mistake in the command line that clap can't see by itself: a flag the mode doesn't use.
#[derive(Debug, PartialEq, thiserror::Error)]
pub(crate) enum UsageError {
    #[error("{flag} is for {for_what}, and this is {this}")]
    FlagNotUsed { flag: &'static str, for_what: &'static str, this: &'static str },
    #[error("{output} {} is the {input} file, which it would replace: choose another file{}", path.display(), if *in_place_helps { ", or pass --in-place" } else { "" })]
    WouldReplace { output: &'static str, input: &'static str, path: PathBuf, in_place_helps: bool },
    #[error("--bounce: {0}")]
    Bounce(String),
    #[error("--save needs a project file name, not '{}'", .0.display())]
    NotAFile(PathBuf),
}

/// Whether two paths name the same existing file, through links and `.` and `..`.
fn same_file(a: &std::path::Path, b: &std::path::Path) -> bool {
    matches!((std::fs::canonicalize(a), std::fs::canonicalize(b)), (Ok(a), Ok(b)) if a == b)
}

impl UsageError {
    /// The clap error, printed with the usage and exited with 2 like clap's own.
    pub(crate) fn into_clap(self, subcommand: &str) -> clap::Error {
        let mut command = Cli::command();
        // Built, so a subcommand's usage names the program: `loopcraft-cli render`.
        command.build();
        let mut command = command.find_subcommand_mut(subcommand).map_or_else(Cli::command, std::mem::take);
        command.error(ErrorKind::ArgumentConflict, self.to_string())
    }
}

/// What `convert` does, by the extensions of its two files.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Kind {
    Audio,
    Midi,
    Project,
}

impl Kind {
    pub(crate) fn of(path: &std::path::Path) -> Kind {
        match path.extension().and_then(|e| e.to_str()).map(str::to_ascii_lowercase).as_deref() {
            Some("mid" | "midi") => Kind::Midi,
            Some(loopcraft_engine::PROJECT_EXTENSION) => Kind::Project,
            _ => Kind::Audio,
        }
    }
}

impl RunArgs {
    /// `--save` without a path, or onto the project that was opened, replaces it: only `--in-place` allows that.
    pub(crate) fn check(&self) -> Result<(), UsageError> {
        let (Some(save), Some(project)) = (&self.save, &self.source.project) else {
            return if self.in_place {
                Err(UsageError::FlagNotUsed { flag: "--in-place", for_what: "a project file", this: "a new or demo project" })
            } else {
                Ok(())
            };
        };
        let target = save.as_deref().unwrap_or(project);
        let replaces = save.is_none() || same_file(project, target);
        match (replaces, self.in_place) {
            (true, false) => Err(UsageError::WouldReplace { output: "--save", input: "project", path: target.to_owned(), in_place_helps: true }),
            (false, true) => Err(UsageError::FlagNotUsed { flag: "--in-place", for_what: "a --save onto the project", this: "a --save to another file" }),
            _ => Ok(()),
        }
    }
}

impl RenderArgs {
    /// No flag lets a render replace the project it renders.
    pub(crate) fn check(&self) -> Result<(), UsageError> {
        match (&self.output, &self.source.project) {
            (Some(output), Some(project)) if same_file(project, output) => {
                Err(UsageError::WouldReplace { output: "-o", input: "project", path: output.clone(), in_place_helps: false })
            }
            _ => Ok(()),
        }
    }
}

impl ConvertArgs {
    /// Refuses the flags the kind of conversion doesn't use, before any file is read.
    pub(crate) fn check(&self) -> Result<(), UsageError> {
        let (input, output) = (Kind::of(&self.input), Kind::of(&self.output));
        let not = |flag, for_what, this| Err(UsageError::FlagNotUsed { flag, for_what, this });
        let same = same_file(&self.input, &self.output);
        if same && !self.in_place {
            return Err(UsageError::WouldReplace { output: "<OUTPUT>", input: "<INPUT>", path: self.output.clone(), in_place_helps: true });
        }
        if self.in_place && !same {
            return not("--in-place", "an OUTPUT that is the INPUT", "a different OUTPUT");
        }
        if (input, output) == (Kind::Audio, Kind::Audio) {
            for (given, flag) in [
                (self.split.is_some(), "--split"),
                (self.patterns.is_some(), "--patterns"),
                (self.no_tempo, "--no-tempo"),
                (self.quantize.is_some(), "--quantize"),
                (self.soundfont.is_some(), "--soundfont"),
                (self.what.is_some(), "--what"),
                (self.expand, "--expand"),
            ] {
                if given {
                    return not(flag, "notes (a MIDI file or a project)", "audio to WAV");
                }
            }
            return Ok(());
        }
        // Audio on one side only is no conversion at all: it fails with the engine's own message.
        if input == Kind::Audio || output == Kind::Audio {
            return Ok(());
        }
        if self.bits.is_some() {
            return not("--bits", "audio to WAV", "a conversion of notes");
        }
        if input != Kind::Midi {
            for (given, flag) in [
                (self.patterns.is_some(), "--patterns"),
                (self.no_tempo, "--no-tempo"),
                (self.quantize.is_some(), "--quantize"),
                (self.soundfont.is_some(), "--soundfont"),
            ] {
                if given {
                    return not(flag, "a MIDI file as the input", "a project as the input");
                }
            }
        }
        if output != Kind::Midi {
            for (given, flag) in [(self.what.is_some(), "--what"), (self.expand, "--expand")] {
                if given {
                    return not(flag, "a MIDI file as the output", "a project as the output");
                }
            }
            if input != Kind::Midi && self.split.is_some() {
                return not("--split", "a MIDI file as the input or the output", "a project to a project");
            }
        }
        Ok(())
    }
}

/// Parses the arguments (without the program name). Help and the version come back as errors too,
/// which print to stdout and exit 0.
pub(crate) fn parse(args: &[OsString]) -> Result<Cli, clap::Error> {
    let matches = Cli::command().try_get_matches_from(std::iter::once(OsString::from("loopcraft-cli")).chain(args.iter().cloned()))?;
    let mut cli = Cli::from_arg_matches(&matches)?;
    match (&mut cli.command, matches.subcommand()) {
        (Command::Run(run), Some(("run", sub))) => {
            run.check().map_err(|e| e.into_clap("run"))?;
            run.steps = steps(sub, run);
        }
        (Command::Script(script), _) => script.check().map_err(|e| e.into_clap("script"))?,
        (Command::Score(score), _) => score.check().map_err(|e| e.into_clap("score"))?,
        (Command::Render(render), _) => render.check().map_err(|e| e.into_clap("render"))?,
        (Command::Convert(convert), _) => convert.check().map_err(|e| e.into_clap("convert"))?,
        _ => {}
    }
    Ok(cli)
}

/// `-c` and `--script` in the order they were given.
fn steps(sub: &clap::ArgMatches, run: &RunArgs) -> Vec<Step> {
    let commands = sub.indices_of("commands").into_iter().flatten().zip(&run.commands).map(|(at, text)| (at, Step::Command(text.clone())));
    let scripts = sub.indices_of("scripts").into_iter().flatten().zip(&run.scripts).map(|(at, path)| (at, Step::Script(path.clone())));
    let mut all: Vec<_> = commands.chain(scripts).collect();
    all.sort_by_key(|(at, _)| *at);
    all.into_iter().map(|(_, step)| step).collect()
}
