//! Fuzzing the engine from the outside, as an agent or a hostile file would meet it: random
//! sequences of every registered command with parameters made from its own hint string, and
//! mutated and hand-written hostile files of every format the engine reads. After every step the
//! session is held to what must always be true of it (`sound`), and now and then it is rendered.
//!
//! Deterministic (a seed names a run) and small by default: some 4000 commands and 400 damaged
//! files, a couple of seconds. The long run of the commands is `#[ignore]`d:
//! `cargo test -p loopcraft-engine --test fuzz -- --include-ignored --nocapture`, with `FUZZ_SEEDS`
//! (how many seeds, default 24, one thread each), `FUZZ_STEPS` (commands per seed and start,
//! default 20000) and `FUZZ_FIRST_SEED` (default 1000); `FUZZ_FILES` (default 40) is how many
//! damaged files of each kind the file tests try. A finding prints the start, seed, step, command
//! and parameters that made it; `FUZZ_TRACE=1` prints every command before it runs, which is how
//! to find one that never returns.
//!
//! This is its own process, so the preferences, the library and the data folder it scribbles in
//! are not those of the unit tests; everything is kept below one folder in the temp dir (`root`),
//! which is also made the working directory so that even a relative path stays inside.

use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant, SystemTime};

use loopcraft_audio::{PlayMode, SampleBank, fingerprint, render_span};
use loopcraft_audiofile::{WavFormat, encode_flac, encode_mp3, encode_wav};
use loopcraft_dsp::AudioBuffer;
use loopcraft_engine::{COMMANDS, Command, Session, View, autosave};
use loopcraft_project::{ChannelSettings, PluginKind, Project};
use serde_json::{Map, Value, json};

mod formats;
mod pattern_transpose;
mod regressions;
/// The SoundFont writer of `loopcraft-audiofile`'s tests: the one encoder the crate does not export.
#[path = "../../../audiofile/src/sf2_fixture.rs"]
mod sf2_fixture;
mod stack;

/// SplitMix64: small, fast and the same on every machine.
pub struct Rng(pub u64);

impl Rng {
    pub fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }

    pub fn below(&mut self, n: usize) -> usize {
        (self.next() % n.max(1) as u64) as usize
    }

    pub fn chance(&mut self, percent: usize) -> bool {
        self.below(100) < percent
    }

    pub fn pick<'a, T>(&mut self, of: &'a [T]) -> &'a T {
        &of[self.below(of.len())]
    }
}

thread_local! {
    /// While set, a panic on this thread is kept in `PANIC` instead of being printed.
    static QUIET: Cell<bool> = const { Cell::new(false) };
    static PANIC: RefCell<Option<String>> = const { RefCell::new(None) };
}

/// Runs `f`; a panic inside it comes back as its message and place.
pub fn caught<T>(f: impl FnOnce() -> T) -> Result<T, String> {
    static HOOK: OnceLock<()> = OnceLock::new();
    HOOK.get_or_init(|| {
        let default = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |info| if QUIET.get() { PANIC.set(Some(info.to_string())) } else { default(info) }));
    });
    QUIET.set(true);
    let result = catch_unwind(AssertUnwindSafe(f));
    QUIET.set(false);
    result.map_err(|_| PANIC.take().unwrap_or_else(|| "a panic".into()))
}

/// A short tone at `rate`.
pub fn tone(rate: u32, frames: usize) -> AudioBuffer {
    AudioBuffer { sample_rate: rate, channels: vec![(0..frames).map(|i| (i as f32 * 0.3).sin() * 0.5).collect()] }
}

/// Files of every kind the engine reads, by name.
pub fn seeds() -> Vec<(&'static str, Vec<u8>)> {
    // A little of everything a MIDI file holds: two tempos, a signature, markers, a pedal, a bend, drums.
    let midi_notes = |channel: u8, key: u8| (0..8).map(|i| loopcraft_midi::Note { start: i * 240, len: 200, key: key + i as u8, vel: 100, channel }).collect();
    let change = |tick: u32, what: loopcraft_midi::What, value: i16| loopcraft_midi::Change { tick, channel: 0, what, value };
    let smf = loopcraft_midi::Smf {
        ppq: 480,
        tempos: vec![loopcraft_midi::Tempo { tick: 0, bpm: 120.0 }, loopcraft_midi::Tempo { tick: 960, bpm: 90.0 }],
        time_signatures: vec![loopcraft_midi::TimeSignature { tick: 0, beats: 3, unit: 4 }],
        markers: vec![loopcraft_midi::Marker { tick: 0, name: "A".into() }, loopcraft_midi::Marker { tick: 960, name: "B".into() }],
        tracks: vec![
            loopcraft_midi::Track {
                name: "Lead".into(),
                notes: midi_notes(0, 60),
                changes: vec![
                    change(0, loopcraft_midi::What::Program, 81),
                    change(0, loopcraft_midi::What::Control(loopcraft_midi::cc::VOLUME), 90),
                    change(100, loopcraft_midi::What::Control(loopcraft_midi::cc::SUSTAIN), 127),
                    change(300, loopcraft_midi::What::Bend, 1000),
                    change(700, loopcraft_midi::What::Control(loopcraft_midi::cc::SUSTAIN), 0),
                ],
                ..Default::default()
            },
            loopcraft_midi::Track { name: "Drums".into(), notes: midi_notes(loopcraft_midi::DRUMS, 35), ..Default::default() },
        ],
        ..Default::default()
    };
    let mut demo = Session::default();
    demo.execute("file.openDemo", &json!({})).unwrap();
    let project = serde_json::to_vec(&*demo.project).unwrap();
    let state = serde_json::to_vec(&demo.project.mixer[1]).unwrap();
    let zip = loopcraft_audiofile::zip::write(&[("project.loopproj", project.clone()), ("samples/tone.wav", encode_wav(&tone(8000, 400), WavFormat::Pcm16))])
        .unwrap();
    let zone = |pitch: u8, keys: (u8, u8), gens: &[(u16, i16)]| sf2_fixture::Sample {
        data: (0..400).map(|i| ((i as f32 * 0.2).sin() * 20000.0) as i16).collect(),
        rate: 22050,
        pitch,
        gens: [&[(43, sf2_fixture::range(keys.0, keys.1))], gens].concat(),
    };
    let font = sf2_fixture::build(&[zone(60, (0, 63), &[(54, 1), (17, -250), (38, 1200)]), zone(72, (64, 127), &[(58, 70), (51, 1)])], &[(52, 25)], 2);
    vec![
        ("tiny.sf2", font),
        ("tone.wav", encode_wav(&tone(8000, 800), WavFormat::Pcm16)),
        ("tone24.wav", encode_wav(&tone(44100, 300), WavFormat::Pcm24)),
        ("tone.flac", encode_flac(&tone(8000, 800), 16)),
        ("tone.mp3", encode_mp3(&tone(32000, 2400), 128).unwrap()),
        ("song.mid", loopcraft_midi::write(&smf)),
        ("demo.loopproj", project),
        ("track.loopmix", state),
        ("pack.zip", zip),
        ("junk.wav", b"RIFF\xff\xff\xff\xffWAVEfmt junk".to_vec()),
        ("junk.loopproj", b"{\"channels\": [{\"id\": 1}, ".to_vec()),
        ("junk.sf2", b"RIFF\x04\0\0\0sfbk".to_vec()),
        ("empty.wav", Vec::new()),
    ]
}

/// The one folder everything this process writes is kept in. Made once: the data folder and the
/// working directory are set below it, and the seed files written to `seeds/`.
pub fn root() -> &'static Path {
    static ROOT: OnceLock<PathBuf> = OnceLock::new();
    ROOT.get_or_init(|| {
        let temp = std::env::temp_dir();
        // What earlier runs left behind goes, once it is old enough to be nobody's.
        for old in std::fs::read_dir(&temp).into_iter().flatten().flatten().filter(|e| e.file_name().to_string_lossy().starts_with("loopcraft-fuzz-")) {
            let age = old.metadata().and_then(|m| m.modified()).ok().and_then(|at| SystemTime::now().duration_since(at).ok());
            if age.is_some_and(|age| age > Duration::from_secs(3600)) {
                let _ = std::fs::remove_dir_all(old.path());
            }
        }
        let root = temp.join(format!("loopcraft-fuzz-{}", std::process::id()));
        // Three folders down, so that `../..` is still inside.
        let cwd = root.join("a/b/c");
        for dir in [&cwd, &root.join("seeds"), &root.join("out")] {
            std::fs::create_dir_all(dir).unwrap();
        }
        autosave::set_data_dir(root.join("data"));
        std::env::set_current_dir(&cwd).unwrap();
        for (name, bytes) in seeds() {
            std::fs::write(root.join("seeds").join(name), bytes).unwrap();
        }
        root
    })
}

// ---- parameters from a command's hint ----

/// One parameter a command's hint names, and the words its explanation holds (often its choices).
#[derive(Clone)]
struct Param {
    name: String,
    optional: bool,
    words: Vec<String>,
}

/// The parameters in a hint such as `channel?, mode? (song|pattern), to | delta`. Hints are prose
/// for people: the words that join the names (`any of: a, b`, `x — or — y`) are no parameters.
fn params_of(hint: &str) -> Vec<Param> {
    const JOINING: &[&str] = &["any", "one", "of", "or", "then", "and", "the"];
    let (mut out, mut depth, mut fresh, mut i) = (Vec::<Param>::new(), 0usize, true, 0);
    while let Some(c) = hint[i..].chars().next() {
        if c.is_ascii_alphabetic() || c == '_' {
            let end = hint[i..].find(|ch: char| !(ch.is_ascii_alphanumeric() || ch == '_' || ch == '-')).map_or(hint.len(), |n| i + n);
            let word = hint[i..end].to_string();
            if depth == 0 && JOINING.contains(&word.as_str()) {
                (fresh, i) = (true, end);
                continue;
            }
            match out.last_mut() {
                Some(last) if depth > 0 || !fresh => last.words.push(word),
                _ => out.push(Param { name: word, optional: hint[end..].starts_with('?'), words: Vec::new() }),
            }
            (fresh, i) = (false, end);
            continue;
        }
        match c {
            '(' | '{' | '[' => depth += 1,
            ')' | '}' | ']' => depth = depth.saturating_sub(1),
            ',' | '|' | '+' | ';' | '—' if depth == 0 => fresh = true,
            // After a colon comes what the parameters mean together, in words.
            ':' if depth == 0 && !fresh => break,
            _ => {}
        }
        i += c.len_utf8();
    }
    out
}

const TARGETS: &[&str] = &[
    "channel-volume",
    "channel-pan",
    "channel-param",
    "channel-pitch",
    "channel-setting",
    "insert-volume",
    "insert-pan",
    "effect-mix",
    "effect-param",
    "effect-enabled",
    "send-level",
    "channel-plugin-param",
    "effect-plugin-param",
    "tempo",
    "nonsense",
];
const STRINGS: &[&str] = &[
    "",
    " ",
    "a",
    "Ünïcødé 🎹 名前",
    "\0",
    "a/b",
    "..",
    "../../up",
    "CON",
    "#ff8800",
    "#zzzzzz",
    "#ÿÿÿÿ",
    "song",
    "pattern",
    "-1",
    "1e9",
    "null",
    "\u{202e}rtl",
    "%s%n",
    "{}",
    "1 5 6 4",
    "i iv v",
    "6/8",
    "0/0",
    "999/999",
    "Ctrl+Shift+K",
    "file.save",
    "major",
    "Drums",
];
const HUGE: &[f64] = &[
    2_147_483_647.0,
    2_147_483_648.0,
    4_294_967_295.0,
    4_294_967_296.0,
    1e12,
    1.8e19,
    1e300,
    f64::MAX,
    -1.0,
    -1e9,
    -1e300,
    f64::MIN_POSITIVE,
    -0.0,
    65535.0,
    65536.0,
    255.0,
    256.0,
    1e-300,
];
const MODEST: &[f64] =
    &[0.0, 0.5, 1.0, -1.0, 0.001, 0.999, 2.0, -0.5, 48.0, -48.0, 127.0, 130.0, 23.0, 24.0, 96.0, 384.0, 1536.0, 10_000.0, 16.0, 64.0, 8000.0, 44100.0];
const LISTS: &[&str] = &["indexes", "channels", "clips", "children", "select", "favorite_plugins", "hidden_plugins"];
const TEXTS: &[&str] = &["name", "title", "author", "genre", "comments", "query", "group", "search", "progression", "shortcut", "command", "template"];

/// Makes parameters for commands against the session as it is.
struct Maker<'a> {
    rng: &'a mut Rng,
    s: &'a Session,
    /// Every parameter any command names.
    pool: &'a [Param],
    /// Strings the commands of this run have answered with: names and paths that exist by now.
    seen: &'a [String],
}

impl Maker<'_> {
    fn number(&mut self) -> Value {
        let p = &self.s.project;
        let sizes =
            [p.channels.len(), p.patterns.len(), p.mixer.len(), p.tracks.len(), p.clips.len(), p.automation.len(), p.markers.len(), p.controllers.len()];
        match self.rng.below(12) {
            0..=3 => json!(self.rng.below(8)),
            // The last of something, or one past it.
            4 => json!((*self.rng.pick(&sizes) + self.rng.below(2)).saturating_sub(1)),
            5..=6 => json!(*self.rng.pick(MODEST)),
            7 => json!(p.channels.get(self.rng.below(p.channels.len())).map_or(0, |c| c.id)),
            8..=9 => json!(*self.rng.pick(HUGE)),
            10 => json!(self.rng.next() as f64 / u64::MAX as f64),
            _ => json!(self.rng.below(4000) as f64 - 2000.0),
        }
    }

    fn string(&mut self) -> String {
        match self.rng.below(20) {
            0 => "x".repeat(1 + self.rng.below(5000)),
            1..=5 if !self.seen.is_empty() => self.rng.pick(self.seen).clone(),
            // A word some command's hint offers: a scale, a shape, a mode.
            6..=8 => {
                let words = &self.rng.pick(self.pool).words;
                words.get(self.rng.below(words.len())).cloned().unwrap_or_default()
            }
            _ => (*self.rng.pick(STRINGS)).to_string(),
        }
    }

    /// A path below `root`: a file the run writes and reads back, a seed file, or something that cannot be read or written.
    fn path(&mut self) -> String {
        let root = root();
        let seeds = seeds_named();
        let path = match self.rng.below(12) {
            0..=3 => {
                let ext = *self.rng.pick(&[".wav", ".flac", ".mp3", ".mid", ".loopproj", ".zip", ".loopmix", "", ".sf2", ".txt"]);
                root.join("out").join(format!("{}{ext}", self.rng.below(6)))
            }
            4..=7 => root.join("seeds").join(self.rng.pick(seeds)),
            8 => root.join("missing").join("x.wav"),
            // Below a file: nothing can be written there.
            9 => root.join("seeds/tone.wav/under.wav"),
            10 => root.join("out"),
            _ => return self.string(),
        };
        path.to_string_lossy().into_owned()
    }

    fn target(&mut self) -> Value {
        let p = &self.s.project;
        let channel = if self.rng.chance(80) { json!(p.channels.get(self.rng.below(p.channels.len())).map_or(0, |c| c.id)) } else { self.number() };
        let setting =
            if self.rng.chance(50) { json!(self.rng.pick(ChannelSettings::FIELDS).desc.id) } else { json!(self.rng.below(ChannelSettings::FIELDS.len() + 1)) };
        let place = |rng: &mut Rng, n: usize| json!(rng.below(n + 1));
        json!({
            "type": *self.rng.pick(TARGETS), "channel": channel, "insert": place(self.rng, p.mixer.len().min(6)), "slot": place(self.rng, 2),
            "param": place(self.rng, 12), "to": place(self.rng, p.mixer.len().min(6)), "setting": setting,
            "id": place(self.rng, 12),
        })
    }

    fn list(&mut self, of: fn(&mut Self) -> Value) -> Value {
        Value::Array((0..self.rng.below(6)).map(|_| of(self)).collect())
    }

    /// Anything at all.
    fn chaos(&mut self, depth: usize) -> Value {
        match self.rng.below(if depth == 0 { 5 } else { 9 }) {
            0 => Value::Null,
            1 => json!(self.rng.chance(50)),
            2 | 3 => self.number(),
            4 => json!(self.string()),
            5 => Value::Array((0..self.rng.below(5)).map(|_| self.chaos(depth - 1)).collect()),
            6 => Value::Object((0..self.rng.below(4)).map(|_| (self.rng.pick(self.pool).name.clone(), self.chaos(depth - 1))).collect()),
            // Nested deeper than anything reads, and longer than anything wants.
            7 => (0..300).fold(json!(1), |inner, _| json!([inner])),
            _ => json!(vec![0; 20_000]),
        }
    }

    /// A value a parameter of this name plausibly takes: right often enough to get past the
    /// checks and into the work, wrong often enough to meet every check.
    fn plausible(&mut self, param: &Param) -> Value {
        let name = param.name.as_str();
        if name.contains("path") || name.contains("folder") {
            return json!(self.path());
        }
        match name {
            "kind" if self.rng.chance(if param.words.len() > 4 { 20 } else { 80 }) => return json!(self.rng.pick(PluginKind::ALL).id()),
            "target" => return self.target(),
            "points" => return self.list(|m| if m.rng.chance(90) { json!([m.number(), m.number()]) } else { m.chaos(1) }),
            "color" => return json!(if self.rng.chance(80) { format!("#{:06x}", self.rng.below(1 << 24)) } else { self.string() }),
            _ if LISTS.contains(&name) => return self.list(Self::number),
            _ if TEXTS.contains(&name) => return json!(self.string()),
            _ => {}
        }
        if !param.words.is_empty() && self.rng.chance(35) {
            return json!(self.rng.pick(&param.words));
        }
        match self.rng.below(10) {
            0..=6 => self.number(),
            7 => json!(self.rng.chance(50)),
            8 => json!(self.string()),
            _ => self.chaos(2),
        }
    }

    fn params(&mut self, own: &[Param]) -> Value {
        if self.rng.chance(2) {
            return self.chaos(2);
        }
        let mut map = Map::new();
        // A command that takes "any of" a long list gets a few of them.
        let optional = if own.len() <= 8 {
            35
        } else if self.rng.chance(50) {
            12
        } else {
            3
        };
        for param in own {
            if self.rng.chance(if param.optional { optional } else { 93 }) {
                map.insert(param.name.clone(), if self.rng.chance(90) { self.plausible(param) } else { self.chaos(2) });
            }
        }
        if self.rng.chance(8) {
            let extra = self.rng.pick(self.pool).clone();
            map.insert(extra.name.clone(), self.plausible(&extra));
        }
        // A gesture: several of these in a row are one undo step.
        if self.rng.chance(5) {
            map.insert("drag".into(), json!(*self.rng.pick(&["a", "b"])));
        }
        Value::Object(map)
    }
}

fn seeds_named() -> &'static [String] {
    static NAMES: OnceLock<Vec<String>> = OnceLock::new();
    NAMES.get_or_init(|| seeds().into_iter().map(|(name, _)| name.to_string()).collect())
}

// ---- what must always be true ----

/// Whether the project is one the commands may leave behind: it saves and loads back as itself
/// (so no number in it is NaN or infinite, which JSON cannot hold), and the loader's repair pass
/// finds nothing to repair in it (every index in range, every number in its range).
pub fn sound_project(project: &Project) -> Result<(), String> {
    let saved = serde_json::to_string(project).map_err(|e| format!("the project does not serialise: {e}"))?;
    let loaded: Project = serde_json::from_str(&saved).map_err(|e| format!("the saved project does not load: {e}"))?;
    if loaded != *project {
        let (was, is) = (serde_json::to_value(project).unwrap_or_default(), serde_json::to_value(&loaded).unwrap_or_default());
        let fields: Vec<&String> =
            was.as_object().into_iter().flatten().filter(|(key, value)| is.get(key.as_str()) != Some(*value)).map(|(key, _)| key).collect();
        return Err(format!("the project is not what it saves and loads as (differing: {fields:?}; none means a number that is no number)"));
    }
    let mut repaired = project.clone();
    let repairs = repaired.sanitise();
    if !repairs.is_empty() || repaired != *project {
        return Err(format!("the project needs repair: {repairs:?}"));
    }
    Ok(())
}

/// Whether the session is in a state every command may assume.
fn sound(s: &Session) -> Result<(), String> {
    let p = &*s.project;
    sound_project(p)?;
    let within = |what: &str, i: usize, len: usize| if i < len.max(1) { Ok(()) } else { Err(format!("the selected {what} is {i} of {len}")) };
    within("pattern", s.pattern, p.patterns.len())?;
    within("channel", s.channel, p.channels.len())?;
    within("mixer track", s.insert, p.mixer.len())?;
    if let Some(id) = s.view.rack.selected.iter().find(|id| !p.channels.iter().any(|c| c.id == **id)) {
        return Err(format!("the rack's selection holds channel id {id}, which is not there"));
    }
    for (what, range) in [("loop", s.loop_range), ("playlist time selection", s.view.arrange.time), ("piano roll range", s.view.piano.range)] {
        if let Some((start, end)) = range.filter(|(start, end)| start > end) {
            return Err(format!("the {what} runs backwards: {start} to {end}"));
        }
    }
    // What agents see serialises, and the view in it is one that loads (no NaN in it either).
    let seen = caught(|| s.inspect()).map_err(|panic| format!("inspect panicked: {panic}"))?;
    serde_json::from_value::<View>(seen["view"].clone()).map_err(|e| format!("the view in inspect does not load: {e}"))?;
    serde_json::to_string(&seen).map_err(|e| format!("inspect does not serialise: {e}"))?;
    Ok(())
}

/// Renders a short stretch twice: it must be finite, inside full scale and the same both times.
fn sound_render(s: &Session, rng: &mut Rng) -> Result<(), String> {
    rendered(&s.project, &s.bank(), rng)
}

/// How long a render of a few seconds of audio may take, at its fastest of two tries, counted as the
/// calling thread's CPU time (see [`Stopwatch`]). The wall clock also counts the time the other
/// tests of a loaded, instrumented run keep the render off the CPU, so it measures the runner.
const RENDER_BUDGET: Duration = Duration::from_secs(10);

/// How long one command step of the sweep may take, counted the same way as a render. Past it the
/// step is a hang (see `fuzz`).
const STEP_BUDGET: Duration = Duration::from_secs(20);

/// The factor on each budget for a sampled run: one that sets `CRAFT_HOSTILE_DIVISOR` above 1, as the
/// coverage job does for its instrumented build. Its renders measured 12.4 to 15.7 s against the
/// 10 s [`RENDER_BUDGET`], so the budgets are doubled there. The divisor itself is not the factor:
/// it samples cases, it does not make each render or step faster.
const INSTRUMENTED_FACTOR: u32 = 2;

/// `base` on the normal gate, [`INSTRUMENTED_FACTOR`] times it when `CRAFT_HOSTILE_DIVISOR` (the same
/// variable the hostile-input sweeps sample by) is above 1.
fn budget_for(base: Duration) -> Duration {
    let sampled = std::env::var("CRAFT_HOSTILE_DIVISOR").ok().and_then(|v| v.parse::<u32>().ok()).is_some_and(|divisor| divisor > 1);
    if sampled { base * INSTRUMENTED_FACTOR } else { base }
}

/// The CPU time the calling thread has used, on Linux (`CLOCK_THREAD_CPUTIME_ID`). `None` where the
/// platform has no such clock: a [`Stopwatch`] then reads the wall clock.
#[cfg(target_os = "linux")]
fn thread_cpu_time() -> Option<Duration> {
    let time = rustix::time::clock_gettime(rustix::time::ClockId::ThreadCPUTime);
    Some(Duration::new(u64::try_from(time.tv_sec).ok()?, u32::try_from(time.tv_nsec).ok()?))
}

#[cfg(not(target_os = "linux"))]
fn thread_cpu_time() -> Option<Duration> {
    None
}

/// Times a span by the calling thread's CPU time where the platform has that clock, else by the wall
/// clock. Work the span hands to other threads is not counted: the sweep runs its jobs sliced, on
/// the calling thread, so there the whole of a step is counted.
struct Stopwatch {
    began: Instant,
    cpu: Option<Duration>,
}

impl Stopwatch {
    fn start() -> Self {
        Self { began: Instant::now(), cpu: thread_cpu_time() }
    }

    fn elapsed(&self) -> Duration {
        match (self.cpu, thread_cpu_time()) {
            (Some(before), Some(after)) => after.saturating_sub(before),
            _ => self.began.elapsed(),
        }
    }
}

/// As [`sound_render`], for any project: one that was never loaded or repaired must render as safely.
pub fn rendered(project: &Arc<Project>, bank: &Arc<SampleBank>, rng: &mut Rng) -> Result<(), String> {
    let start = if rng.chance(15) { *rng.pick(&[u32::MAX / 2 - 200, u32::MAX - 100, 1 << 24]) } else { rng.below(2000) as u32 };
    // A stretch of the song, or a whole pattern if it is a short one.
    let pattern = rng.below(project.patterns.len() + 2);
    let short = loopcraft_audio::ticks_to_secs(project, project.pattern_len(pattern)) < 20.0;
    let (mode, span) = if short && rng.chance(50) { (PlayMode::Pattern(pattern), None) } else { (PlayMode::Song, Some((start, start.saturating_add(48)))) };
    let render = || {
        let clock = Stopwatch::start();
        let (audio, _) = render_span(project.clone(), bank.clone(), 8000, mode, span, 0.05);
        (audio, clock.elapsed())
    };
    let (first, took) = caught(render).map_err(|panic| format!("rendering {mode:?} {span:?} panicked: {panic}"))?;
    if first.frames() > 8000 * 60 {
        return Err(format!("rendering {mode:?} {span:?} made {} frames", first.frames()));
    }
    if let Some(bad) = first.channels.iter().flatten().find(|x| !x.is_finite() || x.abs() > 1.0) {
        return Err(format!("rendering {mode:?} {span:?} made the sample {bad}"));
    }
    let (second, took_again) = caught(render).map_err(|panic| format!("rendering {mode:?} {span:?} again panicked: {panic}"))?;
    // The faster of the two renders is held to the limit: a render that never ends or runs away is slow
    // both times, while one that the other tests on a loaded or instrumented runner starved once is not.
    let fastest = took.min(took_again);
    let budget = budget_for(RENDER_BUDGET);
    if fastest > budget {
        return Err(format!("rendering {mode:?} {span:?} took {took:?} and then {took_again:?} (budget {budget:?}), and made {} frames", first.frames()));
    }
    if fingerprint(&first) != fingerprint(&second) {
        return Err(format!("rendering {mode:?} {span:?} twice gave two different results"));
    }
    Ok(())
}

// ---- the sessions a run starts from ----

#[derive(Clone, Copy, Debug)]
enum Start {
    Demo,
    Empty,
    Large,
}

fn run(s: &mut Session, id: &str, p: Value) -> Value {
    s.execute(id, &p).unwrap_or_else(|e| panic!("{id} {p}: {e}"))
}

/// A project with one of everything at its extremes: every instrument and effect with each
/// parameter at an end of its range, channels that arpeggiate, echo, cut and layer each other,
/// overlapping, minimal and far-off clips, and automation of every kind of target under every
/// curve shape and LFO.
fn large(rng: &mut Rng) -> Session {
    let mut s = Session::default();
    let mut fx = 0;
    // Its own copy of the tone: the runs beside this one may write over the shared seed files,
    // and each large session made beside this one writes a copy of its own.
    static COPIES: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
    let tone = root().join(format!("large-tone-{}.wav", COPIES.fetch_add(1, std::sync::atomic::Ordering::Relaxed)));
    if let Some((_, bytes)) = seeds().into_iter().find(|(name, _)| *name == "tone.wav") {
        std::fs::write(&tone, bytes).unwrap();
    }
    for kind in PluginKind::ALL {
        let ends = |rng: &mut Rng, i: usize| {
            let d = kind.params()[i];
            *rng.pick(&[d.min, d.max, d.default, (d.min + d.max) / 2.0])
        };
        if kind.is_generator() {
            let channel = run(&mut s, "channel.add", json!({"kind": kind.id(), "sample": tone.to_string_lossy()}))["channel"].clone();
            // A kit plays a file a pad: every other one has the tone.
            for pad in (0..16).step_by(2).filter(|_| *kind == PluginKind::DrumPads) {
                run(&mut s, "pads.load", json!({"channel": channel, "pad": pad, "path": tone.to_string_lossy()}));
            }
            for i in 0..kind.params().len() {
                run(&mut s, "channel.param", json!({"channel": channel, "param": i, "value": ends(rng, i)}));
            }
            for step in [0, 3, 3, 7, 12] {
                run(
                    &mut s,
                    "note.add",
                    json!({"channel": channel, "start": step * 24, "key": 36 + rng.below(60), "len": ([1, 24, 400][rng.below(3)]), "vel": 1}),
                );
            }
        } else {
            let insert = 1 + fx / 4;
            fx += 1;
            let slot = run(&mut s, "mixer.addEffect", json!({"insert": insert, "kind": kind.id()}))["slot"].clone();
            for i in 0..kind.params().len() {
                run(&mut s, "mixer.effect", json!({"insert": insert, "slot": slot, "param": i, "value": ends(rng, i)}));
            }
        }
    }
    let channels = s.project.channels.len();
    for (i, id) in s.project.channels.iter().map(|c| c.id).collect::<Vec<_>>().into_iter().enumerate() {
        run(&mut s, "channel.set", json!({"channel": i, "insert": 1 + i % 12, "volume": 1, "pitch": ([-48, 0, 48][i % 3])}));
        let wild = json!({"channel": i, "arp": i % 5, "arp_range": 4, "arp_rate": 0, "arp_repeat": 8, "echoes": 16, "echo_time": 0, "echo_feedback": 1, "cut": 1 + i % 2, "cut_by": 1,
            "max_voices": ([0, 1, 32][i % 3]), "mono": i % 2, "porta": 2000, "gate": 4, "offset": ([-100, 100][i % 2]), "swing": 1});
        run(&mut s, "channel.settings", wild);
        // Layers of layers: each channel plays the next two (a circle is refused).
        run(&mut s, "channel.layer", json!({"channel": i, "children": (i + 1..channels.min(i + 3)).collect::<Vec<_>>()}));
        for (n, kind) in ["channel-volume", "channel-pan", "channel-pitch"].into_iter().enumerate().filter(|_| i < 4) {
            run(
                &mut s,
                "automation.add",
                json!({"target": {"type": kind, "channel": id}, "points": [[0, n % 2], [96, 1], [97, 0], [400, 0.5]], "place": true}),
            );
        }
        run(&mut s, "automation.add", json!({"target": {"type": "channel-param", "channel": id, "param": 0}, "points": [[0, 0], [48, 1]], "place": true}));
        run(&mut s, "automation.add", json!({"target": {"type": "channel-setting", "channel": id, "setting": "porta"}, "place": i < 3}));
    }
    run(&mut s, "mixer.send", json!({"insert": 1, "to": 2, "level": 1}));
    run(&mut s, "mixer.sidechain", json!({"insert": 3, "to": 2, "on": true}));
    // The Peak Controller drives a send, and the one Maximizer looks ahead (it was set to an end of its range).
    let peak = s
        .project
        .mixer
        .iter()
        .enumerate()
        .find_map(|(i, insert)| Some((i, insert.effects.iter().position(|fx| fx.plugin.kind == PluginKind::PeakController)?)));
    let (insert, slot) = peak.expect("every effect has a slot");
    run(&mut s, "mixer.linkEffect", json!({"insert": insert, "slot": slot, "target": {"type": "send-level", "insert": 1, "to": 2}}));
    for target in [
        json!({"type": "tempo"}),
        json!({"type": "insert-volume", "insert": 0}),
        json!({"type": "insert-pan", "insert": 1}),
        json!({"type": "effect-mix", "insert": 1, "slot": 0}),
        json!({"type": "effect-enabled", "insert": 1, "slot": 1}),
        json!({"type": "effect-param", "insert": 2, "slot": 0, "param": 0}),
        json!({"type": "send-level", "insert": 1, "to": 2}),
    ] {
        run(&mut s, "automation.add", json!({"target": target, "points": [[0, 0], [24, 1], [48, 0], [1000, 1]], "place": true}));
    }
    let (modes, shapes) = (["single", "hold", "smooth", "half-sine", "stairs", "pulse"], ["sine", "triangle", "saw", "square", "random"]);
    for i in 0..s.project.automation.len() {
        run(&mut s, "automation.shape", json!({"automation": i, "mode": modes[i % 6], "tension": ([-1, 0, 1][i % 3]), "steps": ([1, 64][i % 2])}));
        let lfo = json!({"automation": i, "on": i % 4 != 3, "shape": shapes[i % 5], "sync": i % 2 == 0, "beats": ([0.03125, 64.0][i % 2]), "hz": ([0.01, 40.0][i % 2]), "depth": 1, "multiply": i % 3 == 0});
        run(&mut s, "automation.lfo", lfo);
    }
    run(&mut s, "pattern.add", json!({}));
    run(&mut s, "pattern.clone", json!({"pattern": 0}));
    for (track, start, len) in [(0, 0, 384), (0, 0, 384), (1, 100, 1), (2, 383, 2), (3, 0, 1 << 20), (4, u32::MAX / 2, 96)] {
        run(&mut s, "playlist.addClip", json!({"track": track, "start": start, "len": len, "pattern": track % 3}));
    }
    let sampler = s.project.channels.iter().position(|c| c.plugin.kind == PluginKind::Sampler);
    run(&mut s, "playlist.addClip", json!({"track": 5, "start": 10, "audio": sampler}));
    // The third pattern plays the slicer's slices one after the other.
    let slicer = s.project.channels.iter().position(|c| c.plugin.kind == PluginKind::Slicer);
    run(&mut s, "slicer.toPattern", json!({"channel": slicer, "pattern": 2}));
    run(&mut s, "pattern.timeSignature", json!({"numerator": 7, "denominator": 8}));
    run(&mut s, "transport.tempo", json!({"bpm": *rng.pick(&[10, 130, 522])}));
    run(&mut s, "transport.swing", json!({"amount": 1}));
    s
}

fn start(from: Start, rng: &mut Rng) -> Session {
    let mut s = match from {
        Start::Large => large(rng),
        _ => Session::default(),
    };
    match from {
        Start::Demo => run(&mut s, "file.openDemo", json!({})),
        Start::Empty => run(&mut s, "file.newFromTemplate", json!({"template": "empty"})),
        Start::Large => Value::Null,
    };
    // Renders are short enough to fuzz with: a longer range is refused.
    s.render_limit = 200_000;
    // Renders in the background move when the run says so, not when a worker gets to them.
    s.jobs.sliced = true;
    s
}

// ---- the run ----

/// Commands that throw the session's project away for another: taken less often, so that a run
/// gets deep into one project.
fn replaces(command: &Command) -> bool {
    // (Every demo song and starter template has a command of its own under these two ids.)
    matches!(command.id, "file.new" | "file.open" | "file.openZip" | "file.revert" | "file.recover" | "file.restoreBackup")
        || command.id.starts_with("file.newFromTemplate")
        || command.id.starts_with("file.openDemo")
}

/// Collects the short strings in a command's answer.
fn strings(answer: &Value, into: &mut Vec<String>) {
    match answer {
        Value::String(text) if text.len() < 300 => into.push(text.clone()),
        Value::Array(items) => items.iter().take(8).for_each(|item| strings(item, into)),
        Value::Object(fields) => fields.values().take(8).for_each(|field| strings(field, into)),
        _ => {}
    }
}

/// How often each command has succeeded in this process: what a run reached, for the long run to tell.
static TALLY: Mutex<BTreeMap<&str, usize>> = Mutex::new(BTreeMap::new());

/// Runs `steps` random commands from `from` under `seed` and returns what went wrong, each with
/// what reproduces it. After a finding the run goes on from a fresh session.
fn fuzz(from: Start, seed: u64, steps: usize) -> Vec<String> {
    root();
    let mut rng = Rng(seed);
    let hints: Vec<Vec<Param>> = COMMANDS.iter().map(|c| params_of(c.params)).collect();
    let pool: Vec<Param> = hints.iter().flatten().cloned().collect();
    let (mut found, mut seen) = (Vec::new(), Vec::new());
    let mut s = start(from, &mut rng);
    if let Err(what) = sound(&s) {
        return vec![format!("{from:?} is unsound from the start: {what}")];
    }
    let step_budget = budget_for(STEP_BUDGET);
    for step in 0..steps {
        let mut at = rng.below(COMMANDS.len());
        if replaces(&COMMANDS[at]) && rng.chance(85) {
            at = rng.below(COMMANDS.len());
        }
        let command = &COMMANDS[at];
        let params = Maker { rng: &mut rng, s: &s, pool: &pool, seen: &seen }.params(&hints[at]);
        if std::env::var_os("FUZZ_TRACE").is_some() {
            eprintln!("> {from:?} seed {seed} step {step}: {} {}", command.id, params.to_string().chars().take(300).collect::<String>());
        }
        let before = s.project.clone();
        let clock = Stopwatch::start();
        let outcome = caught(|| s.execute(command.id, &params));
        let took = clock.elapsed();
        *TALLY.lock().unwrap().entry(command.id).or_default() += usize::from(matches!(outcome, Ok(Ok(_))));
        if let Ok(Ok(answer)) = &outcome {
            strings(answer, &mut seen);
            let len = seen.len();
            seen.drain(..len.saturating_sub(64));
        }
        // Whether a command that failed left the project as it was, asked before a background
        // render that ends meanwhile places its audio in it.
        let kept = Arc::ptr_eq(&before, &s.project);
        // The host carries the renders in the background on, and they place their audio in whatever the project is by then.
        if rng.chance(15) && caught(|| s.poll_jobs()).is_err() {
            found.push(format!("{from:?} seed {seed} step {step}: carrying the jobs on panicked"));
        }
        // The host writes the recovery copy every few seconds.
        if rng.chance(2) && caught(|| s.autosave()).is_err() {
            found.push(format!("{from:?} seed {seed} step {step}: autosave panicked"));
        }
        let verdict = match outcome {
            Err(panic) => Err(format!("panicked: {panic}")),
            Ok(_) if took > step_budget => Err(format!("took {took:?}, over the {step_budget:?} budget for a step")),
            Ok(Err(_)) if !kept => Err("failed, and left another project behind".into()),
            Ok(_) => sound(&s).and_then(|()| {
                // Taking the step back and making it again leads to the same project.
                let now = s.project.clone();
                let stepped = !Arc::ptr_eq(&before, &now) && s.can_undo();
                if stepped && (s.execute("edit.undo", &json!({})).is_err() || s.execute("edit.redo", &json!({})).is_err() || *s.project != *now) {
                    return Err("undo then redo did not come back to the same project".into());
                }
                if stepped && rng.chance(10) || rng.chance(1) { sound_render(&s, &mut rng) } else { Ok(()) }
            }),
        };
        if let Err(what) = verdict {
            let mut shown = params.to_string();
            if shown.len() > 600 {
                shown = format!("{}… ({} bytes)", shown.chars().take(600).collect::<String>(), shown.len());
            }
            found.push(format!("{from:?} seed {seed} step {step}: {} {shown}\n    {what}", command.id));
            s = start(from, &mut rng);
        }
    }
    found
}

fn report(found: Vec<String>) {
    // One line per kind of finding first, so that a long list reads at a glance.
    let mut kinds: Vec<String> = found.iter().map(|f| f.lines().last().unwrap_or_default().trim().chars().take(160).collect()).collect();
    kinds.sort();
    kinds.dedup();
    assert!(found.is_empty(), "{} findings of {} kinds:\n{}\n\n{}", found.len(), kinds.len(), kinds.join("\n"), found.join("\n"));
}

fn env(name: &str, default: usize) -> usize {
    std::env::var(name).ok().and_then(|v| v.parse().ok()).unwrap_or(default)
}

#[test]
fn hints_name_their_parameters() {
    let names = |hint: &str| params_of(hint).into_iter().map(|p| format!("{}{}", p.name, if p.optional { "?" } else { "" })).collect::<Vec<_>>().join(" ");
    assert_eq!(names("channel?, mode? (song|pattern; toggles when omitted), to"), "channel? mode? to");
    assert_eq!(names("pattern | delta"), "pattern delta");
    assert_eq!(names("target ({type: a-b|c, channel (id) | insert}; more), name?"), "target name?");
    assert_eq!(params_of("mode? (song|pattern)")[0].words, ["song", "pattern"]);
    assert_eq!(names("channel?, then any of: mono, porta (ms)"), "channel? mono porta");
    assert_eq!(names("name, channel? — or — insert?, slot (an effect)"), "name channel? insert? slot");
    assert_eq!(names("index? | indexes?, steps? (1–64, of stairs): the stretch after each point"), "index? indexes? steps?");
    // Every command's hint is understood: one that names nothing takes nothing.
    assert!(COMMANDS.iter().all(|c| c.params.is_empty() || !params_of(c.params).is_empty()));
}

#[test]
fn random_commands_never_break_the_demo() {
    report((0..2).flat_map(|seed| fuzz(Start::Demo, seed, 700)).collect());
}

#[test]
fn random_commands_never_break_an_empty_project() {
    report((0..2).flat_map(|seed| fuzz(Start::Empty, 100 + seed, 700)).collect());
}

#[test]
fn random_commands_never_break_a_large_project() {
    report((0..2).flat_map(|seed| fuzz(Start::Large, 200 + seed, 500)).collect());
}

/// The long run: `FUZZ_SEEDS` seeds of `FUZZ_STEPS` commands from each start, across the cores.
#[test]
#[ignore = "minutes to hours: cargo test -p loopcraft-engine --test fuzz -- --ignored --nocapture"]
fn random_commands_long() {
    let (seeds, steps) = (env("FUZZ_SEEDS", 24) as u64, env("FUZZ_STEPS", 20_000));
    let first = env("FUZZ_FIRST_SEED", 1000) as u64;
    let workers: Vec<_> = (0..seeds)
        .map(|n| {
            std::thread::spawn(move || [Start::Demo, Start::Empty, Start::Large].into_iter().flat_map(|from| fuzz(from, first + n, steps)).collect::<Vec<_>>())
        })
        .collect();
    let found = workers.into_iter().flat_map(|w| w.join().unwrap()).collect();
    let tally = TALLY.lock().unwrap().clone();
    let never: Vec<&str> = COMMANDS.iter().map(|c| c.id).filter(|id| tally.get(id).is_none_or(|ok| *ok == 0)).collect();
    println!("{} of {} commands succeeded at least once; never: {never:?}", COMMANDS.len() - never.len(), COMMANDS.len());
    report(found);
}
