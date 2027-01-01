//! Built-in instruments and effects as parameter tables.

use crate::hosted::Hosted;
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ParamDesc {
    pub id: &'static str,
    pub name: &'static str,
    pub min: f32,
    pub max: f32,
    pub default: f32,
    /// Non-empty for stepped parameters: the value is an index into these labels.
    pub choices: &'static [&'static str],
}

/// A page of an editor: its name and the indexes of the parameters on it.
pub type Page = (&'static str, &'static [usize]);

const fn p(id: &'static str, name: &'static str, min: f32, max: f32, default: f32) -> ParamDesc {
    ParamDesc { id, name, min, max, default, choices: &[] }
}

const fn choice(id: &'static str, name: &'static str, choices: &'static [&'static str], default: f32) -> ParamDesc {
    ParamDesc { id, name, min: 0.0, max: (choices.len() - 1) as f32, default, choices }
}

const WAVES: &[&str] = &["Sine", "Triangle", "Saw", "Square", "Noise"];
const OFF_ON: &[&str] = &["Off", "On"];

/// Sampler parameter indexes.
pub mod sampler {
    pub const ATTACK: usize = 0;
    pub const DECAY: usize = 1;
    pub const SUSTAIN: usize = 2;
    pub const RELEASE: usize = 3;
    pub const ROOT: usize = 4;
    pub const ONE_SHOT: usize = 5;
    pub const START: usize = 6;
    pub const END: usize = 7;
    /// 0 off, 1 forward, 2 ping-pong.
    pub const LOOP: usize = 8;
    pub const LOOP_START: usize = 9;
    pub const LOOP_END: usize = 10;
    pub const REVERSE: usize = 11;
    pub const GAIN: usize = 12;
    pub const TUNE: usize = 13;
    pub const DECLICK: usize = 14;
    /// 0 off, 1 time-stretched to follow the project tempo: the stored one for notes, and for an
    /// audio clip under a tempo automation clip the tempo of the curve along it.
    pub const STRETCH: usize = 15;
    /// The sample's own tempo in BPM; 0 when it is not known (nothing is stretched then).
    pub const TEMPO: usize = 16;
    /// Semitones. With `STRETCH` on the length stays; otherwise the sample is repitched, as by `TUNE`.
    pub const PITCH: usize = 17;
    /// What the stretch is best at: 0 tonal (long grains), 1 rhythmic (transients kept as they are).
    pub const QUALITY: usize = 18;
    /// The parameters the sampler had before it shaped its notes: what a file from then holds, and
    /// what the pinned fingerprints of the renderer turn. Everything from here on is neutral as it
    /// comes: a sampler that leaves it alone sounds bit for bit as it did.
    pub const CLASSIC: usize = 19;
    /// Seconds a note waits before it starts, and seconds the envelope stays at its peak.
    pub const ENV_DELAY: usize = 19;
    pub const HOLD: usize = 20;
    /// 0 exponential decay and release, 1 straight lines.
    pub const CURVE: usize = 21;
    /// 0 off, 1 low-pass 12 dB, 2 low-pass 24 dB, 3 high-pass, 4 band-pass, 5 notch.
    pub const FILTER: usize = 22;
    /// 0..1 over 20 Hz–20 kHz, like every cutoff.
    pub const CUTOFF: usize = 23;
    pub const RESONANCE: usize = 24;
    /// How far the cutoff follows the key: 1 moves it an octave per octave from the root key.
    pub const KEY_TRACK: usize = 25;
    /// Octaves a note at no velocity is darker than one at full ([`VEL_OCTAVES`] at 1).
    pub const VEL_CUTOFF: usize = 26;
    pub const FILTER_ATTACK: usize = 27;
    pub const FILTER_DECAY: usize = 28;
    pub const FILTER_SUSTAIN: usize = 29;
    pub const FILTER_RELEASE: usize = 30;
    /// Octaves the filter's envelope moves the cutoff at its peak.
    pub const FILTER_ENV: usize = 31;
    /// 0 sine, 1 triangle, 2 saw, 3 square, 4 random (a new level every cycle).
    pub const LFO_SHAPE: usize = 32;
    /// Hz, while [`LFO_SYNC`] is 0.
    pub const LFO_RATE: usize = 33;
    /// 0 free (in Hz), else an index into [`LFO_BEATS`]: the length of a cycle.
    pub const LFO_SYNC: usize = 34;
    /// Seconds before the LFO sets in, and seconds it takes to reach its depth.
    pub const LFO_DELAY: usize = 35;
    pub const LFO_FADE: usize = 36;
    /// Semitones, octaves, and shares of the level and of the way to one side.
    pub const LFO_PITCH: usize = 37;
    pub const LFO_CUTOFF: usize = 38;
    pub const LFO_VOLUME: usize = 39;
    pub const LFO_PAN: usize = 40;
    /// 0 every note starts its own cycle, 1 the cycle runs with the song.
    pub const LFO_RUN: usize = 41;
    /// Semitones a note starts off its pitch, and the seconds it takes to arrive there.
    pub const PITCH_ENV: usize = 42;
    pub const PITCH_DECAY: usize = 43;
    /// Cents a note may be off, either way: drawn per note.
    pub const DETUNE: usize = 44;
    /// Semitones a note at no velocity is below one at full.
    pub const VEL_PITCH: usize = 45;
    /// Shares of the region a note at no velocity starts into it, and a note may start into it at random.
    pub const VEL_START: usize = 46;
    pub const RANDOM_START: usize = 47;
    /// Milliseconds of the loop's end that cross over into its start (at most half the loop).
    pub const CROSSFADE: usize = 48;
    /// How much of its velocity a note's level takes: 1 all of it, 0 every note as loud as the loudest.
    pub const VEL_VOLUME: usize = 49;
    /// 0 linear, 1 cubic (four points, Hermite).
    pub const INTERPOLATION: usize = 50;

    /// The length of an LFO cycle in beats, by [`LFO_SYNC`] (0 = in Hz).
    pub const LFO_BEATS: [f32; 8] = [0.0, 16.0, 8.0, 4.0, 2.0, 1.0, 0.5, 0.25];
    /// The octaves [`VEL_CUTOFF`] spans.
    pub const VEL_OCTAVES: f32 = 4.0;

    /// The playable region and the loop region inside it, as ordered fractions of the sample
    /// (a start after the end swaps the two; loop points outside the region move to its edge).
    pub fn regions(p: &super::Plugin) -> ((f32, f32), (f32, f32)) {
        let ordered = |a: usize, b: usize| {
            let (x, y) = (p.get(a), p.get(b));
            (x.min(y), x.max(y))
        };
        let (lo, hi) = ordered(START, END);
        let (a, b) = ordered(LOOP_START, LOOP_END);
        ((lo, hi), (a.clamp(lo, hi), b.clamp(lo, hi)))
    }
}

/// Triple Osc parameter indexes; oscillator `i` starts at `i * OSC_STRIDE`.
pub mod osc3 {
    pub const OSC_STRIDE: usize = 4;
    pub const WAVE: usize = 0;
    pub const COARSE: usize = 1;
    pub const FINE: usize = 2;
    pub const LEVEL: usize = 3;
    pub const ATTACK: usize = 12;
    pub const DECAY: usize = 13;
    pub const SUSTAIN: usize = 14;
    pub const RELEASE: usize = 15;
    pub const CUTOFF: usize = 16;
    pub const RESONANCE: usize = 17;
}

/// Wavetable parameter indexes.
pub mod wavetable {
    pub const TABLE: usize = 0;
    pub const POSITION: usize = 1;
    pub const LFO_RATE: usize = 2;
    pub const LFO_DEPTH: usize = 3;
    /// A choice: the value is the voice count minus one.
    pub const UNISON: usize = 4;
    pub const DETUNE: usize = 5;
    pub const SPREAD: usize = 6;
    pub const CUTOFF: usize = 7;
    pub const RESONANCE: usize = 8;
    pub const ATTACK: usize = 9;
    pub const DECAY: usize = 10;
    pub const SUSTAIN: usize = 11;
    pub const RELEASE: usize = 12;
}

/// Additive synth parameter indexes.
pub mod additive {
    /// How many partials sound, 1..=32.
    pub const HARMONICS: usize = 0;
    /// The spectral tilt: 0 is close to a sine, 1 gives every partial the same level.
    pub const BRIGHTNESS: usize = 1;
    /// -1 leaves only the even partials, 1 only the odd ones.
    pub const ODD_EVEN: usize = 2;
    /// Where the resonance sits (0..1 is 200 Hz to 5 kHz) and how far it lifts the partials near it.
    pub const FORMANT: usize = 3;
    pub const FORMANT_AMOUNT: usize = 4;
    /// How far the partials are stretched off the harmonic series, as on a stiff string or a bell.
    pub const STRETCH: usize = 5;
    /// How far the brightness follows the envelope: above 0 the sound darkens as the envelope
    /// falls, below 0 it brightens.
    pub const ENV_AMOUNT: usize = 6;
    pub const ATTACK: usize = 7;
    pub const DECAY: usize = 8;
    pub const SUSTAIN: usize = 9;
    pub const RELEASE: usize = 10;
}

/// Piano parameter indexes.
pub mod piano {
    /// How bright a note struck at full velocity is: 0 mellow, 1 bright.
    pub const TONE: usize = 0;
    /// How much darker a soft note is than a hard one: 0 every note as bright as the hardest.
    pub const TOUCH: usize = 1;
    /// How loud the hammer's knock is at the start of a note.
    pub const HAMMER: usize = 2;
    /// Seconds a held middle C takes to die away; lower notes ring longer, higher ones shorter.
    pub const DECAY: usize = 3;
    /// Seconds a note takes to fall silent once it is let go.
    pub const RELEASE: usize = 4;
}

/// SoundFont Player parameter indexes.
pub mod soundfont {
    /// The preset's place in the file, ordered by bank and program.
    pub const PRESET: usize = 0;
    /// 0 plays every note with the volume envelope the file gives it, 1 with the one below.
    pub const ENVELOPE: usize = 1;
    pub const ATTACK: usize = 2;
    pub const DECAY: usize = 3;
    pub const SUSTAIN: usize = 4;
    pub const RELEASE: usize = 5;
}

/// Slicer parameter indexes. Slice `n` plays on key `ROOT_KEY + n`.
pub mod slicer {
    /// 0 cuts the sample into `SLICES` equal parts, 1 at its transients, 2 at the markers its
    /// file holds (at its transients when it holds none).
    pub const MODE: usize = 0;
    pub const SLICES: usize = 1;
    /// How weak a transient still starts a slice: 0 keeps the strongest only, 1 all of them.
    pub const SENSITIVITY: usize = 2;
    /// Fade at both ends of a slice, in milliseconds.
    pub const FADE: usize = 3;
    /// 0 plays the whole slice whatever the note's length, 1 only while the note is held; either
    /// way it ends where the next slice starts.
    pub const PLAY: usize = 4;
}

/// Parametric EQ parameter indexes; band `n` (0-based) is at `FREQ + n`, `GAIN + n`, `Q + n`.
pub mod parametric_eq {
    pub const BANDS: usize = 5;
    pub const FREQ: usize = 0;
    pub const GAIN: usize = BANDS;
    pub const Q: usize = 2 * BANDS;
}

/// Multiband Compressor parameter indexes; band `n` (0 low, 1 mid, 2 high) starts at
/// `n * BAND_STRIDE`.
pub mod multiband {
    pub const BANDS: usize = 3;
    pub const BAND_STRIDE: usize = 3;
    pub const THRESHOLD: usize = 0;
    pub const RATIO: usize = 1;
    pub const GAIN: usize = 2;
    pub const LOW_FREQ: usize = BANDS * BAND_STRIDE;
    pub const HIGH_FREQ: usize = LOW_FREQ + 1;
    pub const ATTACK: usize = LOW_FREQ + 2;
    pub const RELEASE: usize = LOW_FREQ + 3;
}

/// Auto-Pan parameter indexes.
pub mod auto_pan {
    pub const RATE: usize = 0;
    pub const SYNC: usize = 1;
    pub const DEPTH: usize = 2;
    pub const SHAPE: usize = 3;
    pub const PHASE: usize = 4;
    pub(super) const SYNC_LABELS: &[&str] = &["Off", "1/4 beat", "1/2 beat", "1 beat", "2 beats", "4 beats", "8 beats", "16 beats"];
    /// Beats per sweep for each `SYNC` choice; 0 is off, where `RATE` sets the speed.
    pub const SYNC_BEATS: [f32; SYNC_LABELS.len()] = [0.0, 0.25, 0.5, 1.0, 2.0, 4.0, 8.0, 16.0];
}

/// Drum Synth parameter indexes.
pub mod drum {
    pub const KIND: usize = 0;
    pub const TUNE: usize = 1;
    pub const DECAY: usize = 2;
    pub const TONE: usize = 3;
}

/// Bass Line parameter indexes.
pub mod bass_line {
    pub const WAVE: usize = 0;
    pub const TUNE: usize = 1;
    pub const CUTOFF: usize = 2;
    pub const RESONANCE: usize = 3;
    /// How far the filter's envelope opens the cutoff.
    pub const ENV_MOD: usize = 4;
    /// How long that envelope takes to fall, in seconds.
    pub const DECAY: usize = 5;
    /// How much a note struck harder than [`ACCENT_FROM`] gains in level and filter sweep.
    pub const ACCENT: usize = 6;
    pub const DRIVE: usize = 7;
    /// The velocity above which a note is accented; at full velocity it is fully so.
    pub const ACCENT_FROM: f32 = 0.8;
}

/// Drum Machine parameter indexes. Its pieces play on the keys from [`super::ROOT_KEY`] up, in the
/// order of `PIECES`, and again every `PIECES.len()` keys above and below.
pub mod drum_machine {
    pub const KICK_TUNE: usize = 0;
    pub const KICK_DECAY: usize = 1;
    pub const SNARE_TONE: usize = 2;
    /// The share of the snare wires in the snare.
    pub const SNARE_SNAP: usize = 3;
    /// Of both hats; a closed hat cuts a ringing open one off.
    pub const HAT_DECAY: usize = 4;
    pub const DRIVE: usize = 5;
    pub const PIECES: [&str; 11] = ["Kick", "Snare", "Closed Hat", "Open Hat", "Clap", "Low Tom", "Mid Tom", "High Tom", "Rimshot", "Cowbell", "Cymbal"];
}

/// Drum Pads parameter indexes; pad `n` (0-based) starts at `n * STRIDE`, and what the whole kit
/// has follows the pads. Pad `n` plays the file `Plugin::samples[n]` on key [`crate::ROOT_KEY`]` + n`;
/// the keys below and above the sixteen play nothing.
pub mod drum_pads {
    pub const PADS: usize = 16;
    pub const STRIDE: usize = 11;
    pub const LEVEL: usize = 0;
    pub const PAN: usize = 1;
    /// Semitones, and cents on top of them.
    pub const TUNE: usize = 2;
    pub const FINE: usize = 3;
    /// The region of the file the pad plays, as fractions of it (a start after the end swaps the two).
    pub const START: usize = 4;
    pub const END: usize = 5;
    /// Seconds the hit takes to come up, and to die away from there; with the decay at
    /// [`RINGS`] it does not die away: the region plays to its end.
    pub const ATTACK: usize = 6;
    pub const DECAY: usize = 7;
    pub const REVERSE: usize = 8;
    /// 0 none, else the group: a hit cuts off what rings of the pads of its group, itself included.
    pub const CHOKE: usize = 9;
    pub const MUTE: usize = 10;
    /// The level of the whole kit, and how much of its velocity a hit's level takes.
    pub const MASTER: usize = PADS * STRIDE;
    pub const VELOCITY: usize = MASTER + 1;
    pub const COUNT: usize = VELOCITY + 1;
    /// The decay at which a pad rings out.
    pub const RINGS: f32 = 10.0;

    /// The pad `key` plays.
    pub fn pad_of(key: u8) -> Option<usize> {
        key.checked_sub(crate::ROOT_KEY).map(usize::from).filter(|pad| *pad < PADS)
    }

    /// The key pad `pad` plays on.
    pub fn key_of(pad: usize) -> u8 {
        crate::ROOT_KEY.saturating_add(pad.min(PADS - 1) as u8)
    }

    /// What a pad is called: the stem of its file, or its number while it has none.
    pub fn label(p: &super::Plugin, pad: usize) -> String {
        let stem = p.samples.get(pad).and_then(|path| std::path::Path::new(path).file_stem()).and_then(|stem| stem.to_str()).filter(|stem| !stem.is_empty());
        stem.map_or_else(|| format!("Pad {}", pad + 1), str::to_string)
    }
}

/// Convolution Reverb parameter indexes.
pub mod convolution {
    /// Which synthesised space: room, hall, plate or spring. A response loaded from a file
    /// ([`super::Plugin::sample`]) plays instead, and this one when that file cannot be read.
    pub const IMPULSE: usize = 0;
    /// How far apart the early reflections lie and how slowly the tail builds.
    pub const SIZE: usize = 1;
    /// Seconds until the tail has fallen by 60 dB, which is also where the response ends. A
    /// response from a file is cut there, fading out over its last tenth.
    pub const DECAY: usize = 2;
    pub const PRE_DELAY: usize = 3;
    /// Filters on the reverberated signal; at the end of its range a cut is out of the path.
    pub const LOW_CUT: usize = 4;
    pub const HIGH_CUT: usize = 5;
    pub const MIX: usize = 6;
    pub const MAX_DECAY: f32 = 4.0;
    pub const MAX_PRE_DELAY_MS: f32 = 250.0;
}

/// Stereo Imager parameter indexes.
pub mod imager {
    pub const WIDTH: usize = 0;
    pub const GAIN: usize = 1;
    /// Constant-power pan, at unity in the centre.
    pub const PAN: usize = 2;
    pub const INVERT_LEFT: usize = 3;
    pub const INVERT_RIGHT: usize = 4;
    /// Everything below this frequency is made mono; 0 is off.
    pub const MONO_BELOW: usize = 5;
    pub const SWAP: usize = 6;
}

/// Pitch Shifter parameter indexes.
pub mod pitch_shifter {
    pub const SEMITONES: usize = 0;
    pub const CENTS: usize = 1;
    /// The length of the grains, in milliseconds: longer is smoother on chords, shorter tighter on drums.
    pub const WINDOW: usize = 2;
    pub const MIX: usize = 3;
}

/// Frequency Shifter parameter indexes. The shift is `SHIFT + FINE` Hz, the same for every partial.
pub mod freq_shifter {
    pub const SHIFT: usize = 0;
    pub const FINE: usize = 1;
    pub const MIX: usize = 2;
}

/// Spectrum Analyser parameter indexes.
pub mod analyser {
    /// How slowly the display falls back after a peak.
    pub const SMOOTHING: usize = 0;
    /// The decibels from the top of the display to its bottom.
    pub const RANGE: usize = 1;
}

/// Volume Shaper parameter indexes.
pub mod shaper {
    /// Which of [`SHAPES`] the gain follows.
    pub const SHAPE: usize = 0;
    /// How long one pass of the curve takes: an index into [`BARS`].
    pub const LENGTH: usize = 1;
    pub const DEPTH: usize = 2;
    /// How long the gain takes to follow a step of the curve, in milliseconds.
    pub const SMOOTH: usize = 3;
    /// Where in the curve the start of the song falls, in degrees.
    pub const PHASE: usize = 4;
    pub const MIX: usize = 5;
    pub const SHAPES: &[&str] = &["Duck soft", "Duck hard", "Gate 1/8", "Gate 1/16", "Trance A", "Trance B", "Saw up", "Saw down", "Tremolo"];
    pub(super) const LENGTHS: &[&str] = &["1/4 bar", "1/2 bar", "1 bar", "2 bars", "4 bars"];
    /// Bars per pass of the curve for each `LENGTH` choice.
    pub const BARS: [f32; LENGTHS.len()] = [0.25, 0.5, 1.0, 2.0, 4.0];
}

/// Stutter parameter indexes.
pub mod stutter {
    /// 0 repeats the last slice, 1 slows the sound to a halt like a tape, 2 plays the last slice backwards.
    pub const MODE: usize = 0;
    /// The slice: an index into [`BARS`].
    pub const LENGTH: usize = 1;
    /// How often the slice is played before the sound comes back; 0 for as long as it is held.
    pub const REPEATS: usize = 2;
    /// The share of every pass of the slice that sounds.
    pub const GATE: usize = 3;
    /// Seconds the tape takes to stop.
    pub const STOP_TIME: usize = 4;
    /// The switch an automation clip (or a hand) engages the effect with.
    pub const HOLD: usize = 5;
    pub const MIX: usize = 6;
    pub(super) const LENGTHS: &[&str] = &["1/32", "1/16", "1/8", "1/4", "1/2", "1 bar"];
    /// The slice as a share of a bar for each `LENGTH` choice.
    pub const BARS: [f32; LENGTHS.len()] = [1.0 / 32.0, 1.0 / 16.0, 0.125, 0.25, 0.5, 1.0];
    pub const MAX_STOP: f32 = 4.0;
}

/// Vocoder parameter indexes. The insert's own sound is the modulator; the carrier is what its
/// sidechain bus brings in and, while that is silent, the carrier of its own.
pub mod vocoder {
    /// An index into [`COUNTS`].
    pub const BANDS: usize = 0;
    /// The carrier of its own: 0 a saw, 1 noise.
    pub const CARRIER: usize = 1;
    /// The key the saw plays.
    pub const PITCH: usize = 2;
    pub const ATTACK: usize = 3;
    pub const RELEASE: usize = 4;
    /// Semitones the bands of the carrier lie above those measured on the modulator.
    pub const FORMANT: usize = 5;
    /// How much of the modulator's top end (its consonants) is passed on as it is.
    pub const HIGH_PASS: usize = 6;
    pub const MIX: usize = 7;
    pub const COUNTS: [usize; 3] = [8, 16, 24];
}

/// Vowel Filter parameter indexes.
pub mod formant {
    /// 0..4 is A, E, I, O, U, and anything between two of them a blend.
    pub const VOWEL: usize = 0;
    pub const RESONANCE: usize = 1;
    pub const LFO_RATE: usize = 2;
    /// How far the LFO moves the vowel, as a share of the whole range.
    pub const LFO_AMOUNT: usize = 3;
    /// How far the level of the sound moves the vowel, either way.
    pub const ENV_AMOUNT: usize = 4;
    pub const MIX: usize = 5;
    /// The first three formants of each vowel in Hz (Peterson and Barney, "Control methods used
    /// in a study of the vowels", JASA 24, 1952: the averages of the men's voices).
    pub const VOWELS: [[f32; 3]; 5] =
        [[730.0, 1090.0, 2440.0], [530.0, 1840.0, 2480.0], [270.0, 2290.0, 3010.0], [570.0, 840.0, 2410.0], [300.0, 870.0, 2240.0]];
}

/// Lo-Fi parameter indexes.
pub mod lofi {
    pub const WOW: usize = 0;
    pub const FLUTTER: usize = 1;
    pub const SATURATION: usize = 2;
    /// The top of the band that is passed on, in Hz.
    pub const BANDWIDTH: usize = 3;
    pub const HISS: usize = 4;
    pub const CRACKLE: usize = 5;
    /// One knob for wear: more of everything above and less band.
    pub const AGE: usize = 6;
    pub const MIX: usize = 7;
}

/// Maximizer parameter indexes.
pub mod maximizer {
    pub const GAIN: usize = 0;
    pub const CEILING: usize = 1;
    pub const RELEASE: usize = 2;
    /// How far the limiter looks ahead, in ms: it delays the sound by that much and has its gain
    /// down before a peak arrives. 0 looks no further than the sample at hand, and delays nothing.
    pub const LOOKAHEAD: usize = 3;
}

/// Peak Controller parameter indexes.
pub mod peak_controller {
    pub const ATTACK: usize = 0;
    pub const RELEASE: usize = 1;
    /// Where the linked parameter stands while the input is silent, on its 0..1 scale.
    pub const BASE: usize = 2;
    /// How far a full-scale input moves it from there: down when negative.
    pub const AMOUNT: usize = 3;
    /// Whether the effect silences what passes through it (a track that is only there to be listened to).
    pub const MUTE: usize = 4;
}

/// Envelope Controller parameter indexes.
pub mod envelope_controller {
    /// The envelope a note starts: ms for attack, decay and release, 0..1 for sustain.
    pub const ATTACK: usize = 0;
    pub const DECAY: usize = 1;
    pub const SUSTAIN: usize = 2;
    pub const RELEASE: usize = 3;
    /// Where the linked parameter stands while no note plays, on its 0..1 scale.
    pub const BASE: usize = 4;
    /// How far the top of the envelope moves it from there: down when negative.
    pub const AMOUNT: usize = 5;
    /// What starts the envelope: 0 every note that plays (the pattern's), 1 the notes of [`CHANNEL`].
    pub const TRIGGER: usize = 6;
    /// The channel rack's channel whose notes start it, counted from 1; 0 is none (its channel
    /// was deleted). It follows its channel when the rack is edited ([`crate::Project::follow_channels`]).
    pub const CHANNEL: usize = 7;
    /// The furthest row [`CHANNEL`] reaches: the last of the longest rack a project holds
    /// ([`crate::MAX_CHANNELS`], 2^24), every row up to it a whole number exactly and, divided by a
    /// power of two, a curve level of its own exactly.
    pub const MAX_CHANNEL: f32 = crate::MAX_CHANNELS as f32;
}

/// Loudness Meter parameter indexes, and what it reports.
pub mod loudness {
    /// The loudness aimed for, in LUFS: the editor shows how far off the song is.
    pub const TARGET: usize = 0;
    /// What the meter reports, in this order: momentary (400 ms), short-term (3 s) and integrated
    /// loudness in LUFS, and the highest true peak in dBTP. Silence reads [`FLOOR`].
    pub const READINGS: usize = 4;
    pub const FLOOR: f32 = -120.0;
}

/// Tuner parameter indexes, and what it reports.
pub mod tuner {
    /// The frequency of the A above middle C, in Hz.
    pub const REFERENCE: usize = 0;
    /// What the tuner reports: the pitch in Hz (0 for none), the nearest key and the cents off it.
    pub const READINGS: usize = 3;
}

/// Granular parameter indexes.
pub mod granular {
    /// Where in the sample the grains are taken from, and how far around it they scatter.
    pub const POSITION: usize = 0;
    pub const POSITION_JITTER: usize = 1;
    /// The length of a grain in milliseconds, and how many start a second.
    pub const SIZE: usize = 2;
    pub const DENSITY: usize = 3;
    /// How far apart the grains are panned.
    pub const SPREAD: usize = 4;
    pub const PITCH: usize = 5;
    pub const PITCH_JITTER: usize = 6;
    pub const WINDOW: usize = 7;
    /// The share of the grains that play backwards.
    pub const REVERSE: usize = 8;
    pub const ATTACK: usize = 9;
    pub const DECAY: usize = 10;
    pub const SUSTAIN: usize = 11;
    pub const RELEASE: usize = 12;
}

/// String Ensemble parameter indexes.
pub mod strings {
    /// 0 is a saw, 1 a pulse.
    pub const SHAPE: usize = 0;
    /// The level of the rank an octave up (4') next to the one at pitch (8').
    pub const OCTAVE: usize = 1;
    pub const ENSEMBLE: usize = 2;
    pub const BODY: usize = 3;
    pub const VIBRATO_RATE: usize = 4;
    pub const VIBRATO: usize = 5;
    pub const ATTACK: usize = 6;
    pub const RELEASE: usize = 7;
}

/// Noise & Tone parameter indexes.
pub mod tone_gen {
    /// 0 white, 1 pink and 2 brown noise, 3 a sine at the key, 4 a sine sweeping 20 Hz to 20 kHz.
    pub const SIGNAL: usize = 0;
    pub const LEVEL: usize = 1;
    /// Seconds one sweep takes.
    pub const SWEEP: usize = 2;
}

const SAMPLER: &[ParamDesc] = &[
    p("attack", "Attack", 0.0, 2.0, 0.0),
    p("decay", "Decay", 0.0, 4.0, 0.5),
    p("sustain", "Sustain", 0.0, 1.0, 1.0),
    p("release", "Release", 0.0, 4.0, 0.03),
    p("root", "Root key", 0.0, 127.0, 60.0),
    choice("one_shot", "One shot", OFF_ON, 1.0),
    p("start", "Start", 0.0, 1.0, 0.0),
    p("end", "End", 0.0, 1.0, 1.0),
    choice("loop", "Loop", &["Off", "Forward", "Ping-pong"], 0.0),
    p("loop_start", "Loop start", 0.0, 1.0, 0.0),
    p("loop_end", "Loop end", 0.0, 1.0, 1.0),
    choice("reverse", "Reverse", OFF_ON, 0.0),
    p("gain", "Gain (dB)", -24.0, 24.0, 0.0),
    p("tune", "Tune (cents)", -100.0, 100.0, 0.0),
    p("declick", "Declick (ms)", 0.0, 20.0, 0.0),
    choice("stretch", "Stretch", &["Off", "To tempo"], 0.0),
    p("tempo", "Tempo (BPM)", 0.0, 522.0, 0.0),
    p("pitch", "Pitch (semis)", -24.0, 24.0, 0.0),
    choice("quality", "Stretch quality", &["Tonal", "Rhythmic"], 0.0),
    p("env_delay", "Delay", 0.0, 2.0, 0.0),
    p("hold", "Hold", 0.0, 2.0, 0.0),
    choice("curve", "Curve", &["Exponential", "Linear"], 0.0),
    choice("filter", "Filter", &["Off", "Low 12", "Low 24", "High", "Band", "Notch"], 0.0),
    p("cutoff", "Cutoff", 0.0, 1.0, 1.0),
    p("resonance", "Resonance", 0.0, 1.0, 0.0),
    p("key_track", "Key track", 0.0, 1.0, 0.0),
    p("vel_cutoff", "Vel > cutoff", 0.0, 1.0, 0.0),
    p("filter_attack", "Attack", 0.0, 2.0, 0.0),
    p("filter_decay", "Decay", 0.0, 4.0, 0.3),
    p("filter_sustain", "Sustain", 0.0, 1.0, 0.0),
    p("filter_release", "Release", 0.0, 4.0, 0.1),
    p("filter_env", "Env (oct)", -8.0, 8.0, 0.0),
    choice("lfo_shape", "LFO shape", &["Sine", "Triangle", "Saw", "Square", "Random"], 0.0),
    p("lfo_rate", "Rate (Hz)", 0.05, 30.0, 4.0),
    choice("lfo_sync", "Sync", &["Hz", "4 bars", "2 bars", "1 bar", "1/2", "1/4", "1/8", "1/16"], 0.0),
    p("lfo_delay", "Delay", 0.0, 4.0, 0.0),
    p("lfo_fade", "Fade in", 0.0, 4.0, 0.0),
    p("lfo_pitch", "> Pitch (semis)", 0.0, 12.0, 0.0),
    p("lfo_cutoff", "> Cutoff (oct)", 0.0, 4.0, 0.0),
    p("lfo_volume", "> Volume", 0.0, 1.0, 0.0),
    p("lfo_pan", "> Pan", 0.0, 1.0, 0.0),
    choice("lfo_run", "Start", &["Per note", "With song"], 0.0),
    p("pitch_env", "Env (semis)", -48.0, 48.0, 0.0),
    p("pitch_decay", "Env time", 0.005, 2.0, 0.1),
    p("detune", "Random (cents)", 0.0, 100.0, 0.0),
    p("vel_pitch", "Vel > pitch", 0.0, 24.0, 0.0),
    p("vel_start", "Vel > start", 0.0, 1.0, 0.0),
    p("random_start", "Random start", 0.0, 1.0, 0.0),
    p("crossfade", "Crossfade (ms)", 0.0, 500.0, 0.0),
    p("vel_volume", "Vel > volume", 0.0, 1.0, 1.0),
    choice("interpolation", "Interpolation", &["Linear", "Cubic"], 0.0),
];

/// The sampler's pages: what it plays, then how it shapes it.
const SAMPLER_PAGES: &[Page] = {
    use sampler::*;
    &[
        (
            "Sample",
            &[
                ROOT,
                ONE_SHOT,
                START,
                END,
                REVERSE,
                GAIN,
                LOOP,
                LOOP_START,
                LOOP_END,
                CROSSFADE,
                DECLICK,
                INTERPOLATION,
                STRETCH,
                TEMPO,
                QUALITY,
                VEL_START,
                RANDOM_START,
            ],
        ),
        ("Amp", &[ENV_DELAY, ATTACK, HOLD, DECAY, SUSTAIN, RELEASE, CURVE, VEL_VOLUME]),
        ("Filter", &[FILTER, CUTOFF, RESONANCE, KEY_TRACK, VEL_CUTOFF, FILTER_ENV, FILTER_ATTACK, FILTER_DECAY, FILTER_SUSTAIN, FILTER_RELEASE]),
        ("LFO", &[LFO_SHAPE, LFO_RATE, LFO_SYNC, LFO_RUN, LFO_DELAY, LFO_FADE, LFO_PITCH, LFO_CUTOFF, LFO_VOLUME, LFO_PAN]),
        ("Pitch", &[TUNE, PITCH, PITCH_ENV, PITCH_DECAY, DETUNE, VEL_PITCH]),
    ]
};

const TRIPLE_OSC: &[ParamDesc] = &[
    choice("osc1_wave", "Osc 1 shape", WAVES, 2.0),
    p("osc1_coarse", "Osc 1 coarse", -24.0, 24.0, 0.0),
    p("osc1_fine", "Osc 1 fine", -100.0, 100.0, 0.0),
    p("osc1_level", "Osc 1 level", 0.0, 1.0, 1.0),
    choice("osc2_wave", "Osc 2 shape", WAVES, 2.0),
    p("osc2_coarse", "Osc 2 coarse", -24.0, 24.0, 0.0),
    p("osc2_fine", "Osc 2 fine", -100.0, 100.0, 12.0),
    p("osc2_level", "Osc 2 level", 0.0, 1.0, 0.5),
    choice("osc3_wave", "Osc 3 shape", WAVES, 3.0),
    p("osc3_coarse", "Osc 3 coarse", -24.0, 24.0, -12.0),
    p("osc3_fine", "Osc 3 fine", -100.0, 100.0, 0.0),
    p("osc3_level", "Osc 3 level", 0.0, 1.0, 0.0),
    p("attack", "Attack", 0.0, 2.0, 0.005),
    p("decay", "Decay", 0.0, 4.0, 0.3),
    p("sustain", "Sustain", 0.0, 1.0, 0.7),
    p("release", "Release", 0.0, 4.0, 0.15),
    p("cutoff", "Cutoff", 0.0, 1.0, 1.0),
    p("resonance", "Resonance", 0.0, 1.0, 0.0),
];

const DRUM_SYNTH: &[ParamDesc] = &[
    choice("kind", "Drum", &["Kick", "Snare", "Clap", "Closed Hat", "Open Hat", "Tom", "Rimshot", "Cowbell", "Cymbal"], 0.0),
    p("tune", "Tune", -24.0, 24.0, 0.0),
    p("decay", "Decay", 0.1, 4.0, 1.0),
    p("tone", "Tone", 0.0, 1.0, 0.5),
];

const BASS_LINE: &[ParamDesc] = &[
    choice("wave", "Shape", &["Saw", "Square"], 0.0),
    p("tune", "Tune (semis)", -24.0, 24.0, 0.0),
    p("cutoff", "Cutoff", 0.0, 1.0, 0.35),
    p("resonance", "Resonance", 0.0, 1.0, 0.6),
    p("env_mod", "Env mod", 0.0, 1.0, 0.5),
    p("decay", "Decay", 0.05, 2.0, 0.3),
    p("accent", "Accent", 0.0, 1.0, 0.6),
    p("drive", "Drive", 0.0, 1.0, 0.2),
];

const DRUM_MACHINE: &[ParamDesc] = &[
    p("kick_tune", "Kick tune", -12.0, 12.0, 0.0),
    p("kick_decay", "Kick decay", 0.2, 3.0, 1.0),
    p("snare_tone", "Snare tone", 0.0, 1.0, 0.5),
    p("snare_snap", "Snare snap", 0.0, 1.0, 0.5),
    p("hat_decay", "Hat decay", 0.2, 3.0, 1.0),
    p("drive", "Drive", 0.0, 1.0, 0.0),
];

macro_rules! pad_rows {
    ($($n:literal)*) => {
        [$([
            p(concat!("pad", $n, "_level"), concat!("Pad ", $n, " Level"), 0.0, 2.0, 1.0),
            p(concat!("pad", $n, "_pan"), concat!("Pad ", $n, " Pan"), -1.0, 1.0, 0.0),
            p(concat!("pad", $n, "_tune"), concat!("Pad ", $n, " Tune (semis)"), -24.0, 24.0, 0.0),
            p(concat!("pad", $n, "_fine"), concat!("Pad ", $n, " Fine (cents)"), -100.0, 100.0, 0.0),
            p(concat!("pad", $n, "_start"), concat!("Pad ", $n, " Start"), 0.0, 1.0, 0.0),
            p(concat!("pad", $n, "_end"), concat!("Pad ", $n, " End"), 0.0, 1.0, 1.0),
            p(concat!("pad", $n, "_attack"), concat!("Pad ", $n, " Attack (s)"), 0.0, 0.5, 0.0),
            p(concat!("pad", $n, "_decay"), concat!("Pad ", $n, " Decay (s)"), 0.01, drum_pads::RINGS, drum_pads::RINGS),
            choice(concat!("pad", $n, "_reverse"), concat!("Pad ", $n, " Reverse"), OFF_ON, 0.0),
            choice(concat!("pad", $n, "_choke"), concat!("Pad ", $n, " Choke"), CHOKE_GROUPS, 0.0),
            choice(concat!("pad", $n, "_mute"), concat!("Pad ", $n, " Mute"), OFF_ON, 0.0),
        ]),*]
    };
}

const CHOKE_GROUPS: &[&str] = &["None", "1", "2", "3", "4", "5", "6", "7", "8"];
const PAD_ROWS: [[ParamDesc; drum_pads::STRIDE]; drum_pads::PADS] = pad_rows!(1 2 3 4 5 6 7 8 9 10 11 12 13 14 15 16);
/// The sixteen pads' rows one after the other, then what the kit has as a whole.
const DRUM_PADS_TABLE: [ParamDesc; drum_pads::COUNT] = {
    use drum_pads::*;
    let mut table = [p("level", "Kit level", 0.0, 2.0, 1.0); COUNT];
    let mut i = 0;
    while i < MASTER {
        table[i] = PAD_ROWS[i / STRIDE][i % STRIDE];
        i += 1;
    }
    table[VELOCITY] = p("velocity", "Velocity", 0.0, 1.0, 1.0);
    table
};
const DRUM_PADS: &[ParamDesc] = &DRUM_PADS_TABLE;

const PLUCK: &[ParamDesc] = &[p("decay", "Decay", 0.0, 1.0, 0.6), p("damp", "Damping", 0.0, 1.0, 0.4)];

const REVERB: &[ParamDesc] =
    &[p("size", "Room size", 0.0, 1.0, 0.6), p("damp", "Damping", 0.0, 1.0, 0.4), p("wet", "Wet", 0.0, 1.0, 0.3), p("dry", "Dry", 0.0, 1.0, 1.0)];

const CONVOLUTION: &[ParamDesc] = &[
    choice("impulse", "Space", &["Room", "Hall", "Plate", "Spring"], 1.0),
    p("size", "Size", 0.0, 1.0, 0.5),
    p("decay", "Decay (s)", 0.2, convolution::MAX_DECAY, 1.8),
    p("pre_delay", "Pre-delay (ms)", 0.0, convolution::MAX_PRE_DELAY_MS, 0.0),
    freq("low_cut", "Low cut (Hz)", 20.0),
    freq("high_cut", "High cut (Hz)", 20000.0),
    p("mix", "Mix", 0.0, 1.0, 0.3),
];

const DELAY: &[ParamDesc] = &[
    p("time", "Time (beats)", 0.0625, 4.0, 0.75),
    p("feedback", "Feedback", 0.0, 0.95, 0.4),
    p("wet", "Wet", 0.0, 1.0, 0.35),
    choice("ping_pong", "Ping pong", OFF_ON, 1.0),
];

const EQ: &[ParamDesc] = &[
    p("low", "Low (dB)", -18.0, 18.0, 0.0),
    p("mid", "Mid (dB)", -18.0, 18.0, 0.0),
    p("mid_freq", "Mid freq (Hz)", 100.0, 8000.0, 1000.0),
    p("high", "High (dB)", -18.0, 18.0, 0.0),
];

/// What a dynamics effect listens to: the insert itself or its sidechain bus.
const DETECTOR: ParamDesc = choice("detector", "Detector", &["Input", "Sidechain"], 0.0);

const fn threshold(id: &'static str, name: &'static str, default: f32) -> ParamDesc {
    p(id, name, -60.0, 0.0, default)
}

const fn ratio(id: &'static str, name: &'static str, default: f32) -> ParamDesc {
    p(id, name, 1.0, 20.0, default)
}

const COMPRESSOR: &[ParamDesc] = &[
    threshold("threshold", "Threshold (dB)", -18.0),
    ratio("ratio", "Ratio", 4.0),
    p("attack", "Attack (ms)", 0.1, 200.0, 10.0),
    p("release", "Release (ms)", 10.0, 2000.0, 150.0),
    p("makeup", "Gain (dB)", 0.0, 24.0, 0.0),
    DETECTOR,
];

const GATE: &[ParamDesc] = &[
    p("threshold", "Threshold (dB)", -80.0, 0.0, -40.0),
    p("attack", "Attack (ms)", 0.1, 100.0, 1.0),
    p("hold", "Hold (ms)", 0.0, 1000.0, 50.0),
    p("release", "Release (ms)", 5.0, 2000.0, 100.0),
    p("range", "Range (dB)", -80.0, 0.0, -80.0),
    DETECTOR,
];

const fn band_gain(id: &'static str, name: &'static str) -> ParamDesc {
    p(id, name, -12.0, 12.0, 0.0)
}

/// Threshold, ratio and gain for each band, then the two crossovers and the shared timing.
const MULTIBAND: &[ParamDesc] = &[
    threshold("low_threshold", "Low thresh (dB)", -20.0),
    ratio("low_ratio", "Low ratio", 3.0),
    band_gain("low_gain", "Low gain (dB)"),
    threshold("mid_threshold", "Mid thresh (dB)", -20.0),
    ratio("mid_ratio", "Mid ratio", 2.0),
    band_gain("mid_gain", "Mid gain (dB)"),
    threshold("high_threshold", "High thresh (dB)", -20.0),
    ratio("high_ratio", "High ratio", 2.0),
    band_gain("high_gain", "High gain (dB)"),
    p("low_freq", "Low/mid (Hz)", 40.0, 1000.0, 200.0),
    p("high_freq", "Mid/high (Hz)", 1000.0, 16000.0, 3000.0),
    p("attack", "Attack (ms)", 0.1, 200.0, 10.0),
    p("release", "Release (ms)", 10.0, 2000.0, 150.0),
];

const TRANSIENT_SHAPER: &[ParamDesc] =
    &[p("attack", "Attack", -1.0, 1.0, 0.0), p("sustain", "Sustain", -1.0, 1.0, 0.0), p("output", "Output (dB)", -24.0, 12.0, 0.0)];

const FILTER: &[ParamDesc] =
    &[choice("mode", "Mode", &["Low pass", "High pass", "Band pass"], 0.0), p("cutoff", "Cutoff", 0.0, 1.0, 0.6), p("resonance", "Resonance", 0.0, 1.0, 0.2)];

/// The last three came later: their defaults are what the effect did before it had them.
const DISTORTION: &[ParamDesc] = &[
    p("drive", "Drive", 0.0, 1.0, 0.4),
    p("level", "Level", 0.0, 1.0, 0.8),
    choice("curve", "Curve", &["Soft", "Tube", "Hard"], 0.0),
    p("tone", "Tone", 0.0, 1.0, 1.0),
    p("mix", "Mix", 0.0, 1.0, 1.0),
];

const LIMITER: &[ParamDesc] =
    &[p("gain", "Gain (dB)", 0.0, 24.0, 0.0), p("ceiling", "Ceiling (dB)", -24.0, 0.0, -0.3), p("release", "Release (ms)", 1.0, 1000.0, 100.0)];

const ENVELOPE: [ParamDesc; 4] = [
    p("attack", "Attack", 0.0, 2.0, 0.005),
    p("decay", "Decay", 0.0, 4.0, 0.3),
    p("sustain", "Sustain", 0.0, 1.0, 0.7),
    p("release", "Release", 0.0, 4.0, 0.2),
];

const FM: &[ParamDesc] = &[p("ratio", "Ratio", 0.5, 8.0, 2.0), p("amount", "FM amount", 0.0, 10.0, 2.5), ENVELOPE[0], ENVELOPE[1], ENVELOPE[2], ENVELOPE[3]];

const SUPER_SAW: &[ParamDesc] = &[
    p("detune", "Detune", 0.0, 1.0, 0.35),
    p("cutoff", "Cutoff", 0.0, 1.0, 0.8),
    p("resonance", "Resonance", 0.0, 1.0, 0.1),
    ENVELOPE[0],
    ENVELOPE[1],
    ENVELOPE[2],
    ENVELOPE[3],
];

const ADDITIVE: &[ParamDesc] = &[
    p("harmonics", "Harmonics", 1.0, 32.0, 16.0),
    p("brightness", "Brightness", 0.0, 1.0, 0.6),
    p("odd_even", "Odd / even", -1.0, 1.0, 0.0),
    p("formant", "Formant", 0.0, 1.0, 0.5),
    p("formant_amount", "Formant amount", 0.0, 1.0, 0.0),
    p("stretch", "Stretch", 0.0, 1.0, 0.0),
    p("env_amount", "Brightness env", -1.0, 1.0, 0.0),
    ENVELOPE[0],
    ENVELOPE[1],
    ENVELOPE[2],
    ENVELOPE[3],
];

const PIANO: &[ParamDesc] = &[
    p("tone", "Tone", 0.0, 1.0, 0.5),
    p("touch", "Velocity tone", 0.0, 1.0, 0.6),
    p("hammer", "Hammer", 0.0, 1.0, 0.4),
    p("decay", "Decay", 0.5, 20.0, 8.0),
    p("release", "Release", 0.02, 4.0, 0.3),
];

const SOUND_FONT: &[ParamDesc] = &[
    p("preset", "Preset", 0.0, 255.0, 0.0),
    choice("envelope", "Envelope", &["From file", "Custom"], 0.0),
    ENVELOPE[0],
    ENVELOPE[1],
    ENVELOPE[2],
    ENVELOPE[3],
];

const SLICER: &[ParamDesc] = &[
    choice("mode", "Slice at", &["Equal parts", "Transients", "Markers"], 0.0),
    p("slices", "Slices", 1.0, 64.0, 16.0),
    p("sensitivity", "Sensitivity", 0.0, 1.0, 0.5),
    p("fade", "Fade (ms)", 0.0, 50.0, 2.0),
    choice("play", "Play", &["One shot", "While held"], 0.0),
];

const CHORUS: &[ParamDesc] = &[p("rate", "Rate (Hz)", 0.05, 5.0, 0.8), p("depth", "Depth", 0.0, 1.0, 0.5), p("mix", "Mix", 0.0, 1.0, 0.5)];

const FLANGER: &[ParamDesc] =
    &[p("rate", "Rate (Hz)", 0.05, 5.0, 0.25), p("depth", "Depth", 0.0, 1.0, 0.7), p("feedback", "Feedback", 0.0, 0.95, 0.5), p("mix", "Mix", 0.0, 1.0, 0.5)];

const PHASER: &[ParamDesc] =
    &[p("rate", "Rate (Hz)", 0.05, 5.0, 0.4), p("depth", "Depth", 0.0, 1.0, 0.8), p("feedback", "Feedback", 0.0, 0.9, 0.4), p("mix", "Mix", 0.0, 1.0, 0.5)];

const BITCRUSHER: &[ParamDesc] = &[p("bits", "Bits", 2.0, 16.0, 8.0), p("downsample", "Downsample", 1.0, 40.0, 4.0)];

const TREMOLO: &[ParamDesc] = &[p("rate", "Rate (Hz)", 0.1, 20.0, 5.0), p("depth", "Depth", 0.0, 1.0, 0.6), choice("pan", "Auto-pan", OFF_ON, 0.0)];

/// All but the width came later: their defaults are what the effect did before it had them.
const WIDENER: &[ParamDesc] = &[
    p("width", "Width", 0.0, 2.0, 1.3),
    p("gain", "Gain (dB)", -24.0, 24.0, 0.0),
    p("pan", "Pan", -1.0, 1.0, 0.0),
    choice("invert_left", "Invert left", OFF_ON, 0.0),
    choice("invert_right", "Invert right", OFF_ON, 0.0),
    p("mono_below", "Mono below (Hz)", 0.0, 500.0, 0.0),
    choice("swap", "Swap sides", OFF_ON, 0.0),
];

const PITCH_SHIFTER: &[ParamDesc] = &[
    p("semitones", "Semitones", -12.0, 12.0, 0.0),
    p("cents", "Fine (cents)", -100.0, 100.0, 0.0),
    p("window", "Window (ms)", 20.0, 100.0, 50.0),
    p("mix", "Mix", 0.0, 1.0, 1.0),
];

const FREQ_SHIFTER: &[ParamDesc] =
    &[p("shift", "Shift (Hz)", -1000.0, 1000.0, 100.0), p("fine", "Fine (Hz)", -10.0, 10.0, 0.0), p("mix", "Mix", 0.0, 1.0, 1.0)];

const ANALYSER: &[ParamDesc] = &[p("smoothing", "Smoothing", 0.0, 1.0, 0.6), p("range", "Range (dB)", 40.0, 120.0, 90.0)];

const AUTO_PAN: &[ParamDesc] = &[
    p("rate", "Rate (Hz)", 0.05, 20.0, 1.0),
    choice("sync", "Tempo sync", auto_pan::SYNC_LABELS, 0.0),
    p("depth", "Depth", 0.0, 1.0, 1.0),
    choice("shape", "Shape", &["Sine", "Triangle", "Square"], 0.0),
    p("phase", "Phase (deg)", 0.0, 360.0, 180.0),
];

const VIBRATO: &[ParamDesc] = &[p("rate", "Rate (Hz)", 0.5, 12.0, 5.5), p("depth", "Depth (cents)", 0.0, 100.0, 25.0)];

const RING_MOD: &[ParamDesc] = &[p("frequency", "Frequency (Hz)", 1.0, 5000.0, 220.0), p("mix", "Mix", 0.0, 1.0, 1.0)];

const WAVETABLE: &[ParamDesc] = &[
    choice("table", "Table", &["Shapes", "Pulse width", "Formant", "Harmonics"], 0.0),
    p("position", "Position", 0.0, 1.0, 0.5),
    p("lfo_rate", "LFO rate (Hz)", 0.05, 20.0, 1.0),
    p("lfo_depth", "LFO depth", 0.0, 1.0, 0.0),
    choice("unison", "Unison", &["1 voice", "2 voices", "3 voices", "4 voices", "5 voices", "6 voices", "7 voices"], 0.0),
    p("detune", "Detune", 0.0, 1.0, 0.25),
    p("spread", "Stereo spread", 0.0, 1.0, 0.5),
    p("cutoff", "Cutoff", 0.0, 1.0, 1.0),
    p("resonance", "Resonance", 0.0, 1.0, 0.0),
    ENVELOPE[0],
    ENVELOPE[1],
    ENVELOPE[2],
    ENVELOPE[3],
];

const MIX: ParamDesc = p("mix", "Mix", 0.0, 1.0, 1.0);

const VOLUME_SHAPER: &[ParamDesc] = &[
    choice("shape", "Shape", shaper::SHAPES, 0.0),
    choice("length", "Length", shaper::LENGTHS, 0.0),
    p("depth", "Depth", 0.0, 1.0, 0.8),
    p("smooth", "Smooth (ms)", 0.0, 50.0, 5.0),
    p("phase", "Phase (deg)", 0.0, 360.0, 0.0),
    MIX,
];

const STUTTER: &[ParamDesc] = &[
    choice("mode", "Mode", &["Repeat", "Tape stop", "Reverse"], 0.0),
    choice("length", "Slice", stutter::LENGTHS, 2.0),
    p("repeats", "Repeats (0 = held)", 0.0, 16.0, 0.0),
    p("gate", "Gate", 0.05, 1.0, 1.0),
    p("stop_time", "Stop time (s)", 0.05, stutter::MAX_STOP, 0.5),
    choice("hold", "Hold", OFF_ON, 0.0),
    MIX,
];

const VOCODER: &[ParamDesc] = &[
    choice("bands", "Bands", &["8", "16", "24"], 1.0),
    choice("carrier", "Own carrier", &["Saw", "Noise"], 0.0),
    p("pitch", "Saw key", 24.0, 84.0, 45.0),
    p("attack", "Attack (ms)", 0.5, 50.0, 5.0),
    p("release", "Release (ms)", 5.0, 500.0, 40.0),
    p("formant", "Formant (semis)", -12.0, 12.0, 0.0),
    p("high_pass", "Highs through", 0.0, 1.0, 0.2),
    MIX,
];

const FORMANT: &[ParamDesc] = &[
    p("vowel", "Vowel (A-U)", 0.0, 4.0, 0.0),
    p("resonance", "Resonance", 0.0, 1.0, 0.6),
    p("lfo_rate", "LFO rate (Hz)", 0.05, 10.0, 0.5),
    p("lfo_amount", "LFO amount", 0.0, 1.0, 0.0),
    p("env_amount", "Envelope", -1.0, 1.0, 0.0),
    MIX,
];

const LOFI: &[ParamDesc] = &[
    p("wow", "Wow", 0.0, 1.0, 0.3),
    p("flutter", "Flutter", 0.0, 1.0, 0.2),
    p("saturation", "Saturation", 0.0, 1.0, 0.3),
    p("bandwidth", "Bandwidth (Hz)", 1000.0, 20000.0, 8000.0),
    p("hiss", "Hiss", 0.0, 1.0, 0.1),
    p("crackle", "Crackle", 0.0, 1.0, 0.1),
    p("age", "Age", 0.0, 1.0, 0.0),
    MIX,
];

const MAXIMIZER: &[ParamDesc] = &[
    p("gain", "Gain (dB)", 0.0, 24.0, 3.0),
    p("ceiling", "Ceiling (dB)", -12.0, 0.0, -0.3),
    p("release", "Release (ms)", 1.0, 1000.0, 80.0),
    p("lookahead", "Look-ahead (ms)", 0.0, 20.0, 0.0),
];

const PEAK_CONTROLLER: &[ParamDesc] = &[
    p("attack", "Attack (ms)", 0.0, 200.0, 2.0),
    p("release", "Release (ms)", 1.0, 2000.0, 150.0),
    p("base", "Base", 0.0, 1.0, 0.8),
    p("amount", "Amount", -1.0, 1.0, -0.8),
    choice("mute", "Mute", OFF_ON, 0.0),
];

const ENVELOPE_CONTROLLER: &[ParamDesc] = &[
    p("attack", "Attack (ms)", 0.0, 2000.0, 5.0),
    p("decay", "Decay (ms)", 1.0, 5000.0, 200.0),
    p("sustain", "Sustain", 0.0, 1.0, 0.5),
    p("release", "Release (ms)", 1.0, 5000.0, 200.0),
    p("base", "Base", 0.0, 1.0, 0.0),
    p("amount", "Amount", -1.0, 1.0, 1.0),
    choice("trigger", "Trigger", &["Pattern", "Channel"], 0.0),
    p("channel", "Channel", 0.0, envelope_controller::MAX_CHANNEL, 1.0),
];

const LOUDNESS: &[ParamDesc] = &[p("target", "Target (LUFS)", -36.0, 0.0, -14.0)];

const TUNER: &[ParamDesc] = &[p("reference", "A (Hz)", 415.0, 466.0, 440.0)];

const GRANULAR: &[ParamDesc] = &[
    p("position", "Position", 0.0, 1.0, 0.25),
    p("position_jitter", "Pos jitter", 0.0, 1.0, 0.1),
    p("size", "Size (ms)", 10.0, 500.0, 80.0),
    p("density", "Density (/s)", 1.0, 100.0, 25.0),
    p("spread", "Spread", 0.0, 1.0, 0.5),
    p("pitch", "Pitch (semis)", -24.0, 24.0, 0.0),
    p("pitch_jitter", "Pitch jitter", 0.0, 12.0, 0.0),
    choice("window", "Window", &["Hann", "Triangle", "Flat top", "Decay"], 0.0),
    p("reverse", "Reverse", 0.0, 1.0, 0.0),
    ENVELOPE[0],
    ENVELOPE[1],
    ENVELOPE[2],
    ENVELOPE[3],
];

const STRINGS: &[ParamDesc] = &[
    p("shape", "Saw / pulse", 0.0, 1.0, 0.3),
    p("octave", "4' level", 0.0, 1.0, 0.4),
    p("ensemble", "Ensemble", 0.0, 1.0, 0.7),
    p("body", "Body", 0.0, 1.0, 0.5),
    p("vibrato_rate", "Vibrato (Hz)", 0.5, 10.0, 5.5),
    p("vibrato", "Vibrato (cents)", 0.0, 50.0, 6.0),
    p("attack", "Attack", 0.005, 3.0, 0.25),
    p("release", "Release", 0.02, 5.0, 0.6),
];

const TONE_GEN: &[ParamDesc] = &[
    choice("signal", "Signal", &["White", "Pink", "Brown", "Sine", "Sweep"], 0.0),
    p("level", "Level (dB)", -60.0, 0.0, -12.0),
    p("sweep", "Sweep (s)", 0.1, 20.0, 5.0),
];

const fn freq(id: &'static str, name: &'static str, default: f32) -> ParamDesc {
    p(id, name, 20.0, 20000.0, default)
}

const fn gain(id: &'static str, name: &'static str) -> ParamDesc {
    p(id, name, -18.0, 18.0, 0.0)
}

const fn q(id: &'static str, name: &'static str, default: f32) -> ParamDesc {
    p(id, name, 0.1, 10.0, default)
}

/// Low shelf, three peaks, high shelf: a row of frequencies, a row of gains, a row of Qs.
const PARAMETRIC_EQ: &[ParamDesc] = &[
    freq("band1_freq", "Low freq", 80.0),
    freq("band2_freq", "Band 2 freq", 250.0),
    freq("band3_freq", "Band 3 freq", 1000.0),
    freq("band4_freq", "Band 4 freq", 4000.0),
    freq("band5_freq", "High freq", 10000.0),
    gain("band1_gain", "Low gain"),
    gain("band2_gain", "Band 2 gain"),
    gain("band3_gain", "Band 3 gain"),
    gain("band4_gain", "Band 4 gain"),
    gain("band5_gain", "High gain"),
    q("band1_q", "Low Q", 0.7),
    q("band2_q", "Band 2 Q", 1.0),
    q("band3_q", "Band 3 Q", 1.0),
    q("band4_q", "Band 4 Q", 1.0),
    q("band5_q", "High Q", 0.7),
];

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum PluginKind {
    Sampler,
    TripleOsc,
    DrumSynth,
    Pluck,
    Reverb,
    Delay,
    Eq,
    Compressor,
    Filter,
    Distortion,
    Limiter,
    Fm,
    SuperSaw,
    Additive,
    SoundFont,
    Slicer,
    Chorus,
    Flanger,
    Phaser,
    Bitcrusher,
    Tremolo,
    Widener,
    Wavetable,
    ParametricEq,
    Gate,
    Multiband,
    TransientShaper,
    AutoPan,
    Vibrato,
    RingMod,
    BassLine,
    DrumMachine,
    Convolution,
    PitchShifter,
    FreqShifter,
    Analyser,
    VolumeShaper,
    Stutter,
    Vocoder,
    Formant,
    LoFi,
    Maximizer,
    Loudness,
    Tuner,
    Granular,
    Strings,
    ToneGen,
    PeakController,
    DrumPads,
    EnvelopeController,
    Piano,
    /// An instrument of another maker's, installed on the computer ([`Plugin::hosted`]).
    HostedInstrument,
    /// An effect of another maker's, installed on the computer ([`Plugin::hosted`]).
    HostedEffect,
}

impl PluginKind {
    /// The kinds LoopCraft has of its own: what its pickers list and its commands make by id. The
    /// hosted kinds are not among them: each is whichever installed plugin [`Plugin::hosted`] names.
    pub const ALL: &'static [PluginKind] = &[
        PluginKind::Sampler,
        PluginKind::TripleOsc,
        PluginKind::DrumSynth,
        PluginKind::Pluck,
        PluginKind::Reverb,
        PluginKind::Delay,
        PluginKind::Eq,
        PluginKind::Compressor,
        PluginKind::Filter,
        PluginKind::Distortion,
        PluginKind::Limiter,
        PluginKind::Fm,
        PluginKind::SuperSaw,
        PluginKind::Additive,
        PluginKind::SoundFont,
        PluginKind::Slicer,
        PluginKind::Chorus,
        PluginKind::Flanger,
        PluginKind::Phaser,
        PluginKind::Bitcrusher,
        PluginKind::Tremolo,
        PluginKind::Widener,
        PluginKind::Wavetable,
        PluginKind::ParametricEq,
        PluginKind::Gate,
        PluginKind::Multiband,
        PluginKind::TransientShaper,
        PluginKind::AutoPan,
        PluginKind::Vibrato,
        PluginKind::RingMod,
        PluginKind::BassLine,
        PluginKind::DrumMachine,
        PluginKind::Convolution,
        PluginKind::PitchShifter,
        PluginKind::FreqShifter,
        PluginKind::Analyser,
        PluginKind::VolumeShaper,
        PluginKind::Stutter,
        PluginKind::Vocoder,
        PluginKind::Formant,
        PluginKind::LoFi,
        PluginKind::Maximizer,
        PluginKind::Loudness,
        PluginKind::Tuner,
        PluginKind::Granular,
        PluginKind::Strings,
        PluginKind::ToneGen,
        PluginKind::PeakController,
        PluginKind::DrumPads,
        PluginKind::EnvelopeController,
        PluginKind::Piano,
    ];

    pub fn is_generator(self) -> bool {
        use PluginKind::*;
        matches!(
            self,
            Sampler
                | TripleOsc
                | DrumSynth
                | Pluck
                | Fm
                | SuperSaw
                | Wavetable
                | Additive
                | SoundFont
                | Slicer
                | BassLine
                | DrumMachine
                | Granular
                | Strings
                | ToneGen
                | DrumPads
                | Piano
                | HostedInstrument
        )
    }

    /// A controller (the Peak and Envelope Controllers), which drives what its slot links to
    /// ([`crate::EffectSlot::link`]): the indexes of its base and amount. `None` for any other kind.
    pub fn controller(self) -> Option<(usize, usize)> {
        match self {
            PluginKind::PeakController => Some((peak_controller::BASE, peak_controller::AMOUNT)),
            PluginKind::EnvelopeController => Some((envelope_controller::BASE, envelope_controller::AMOUNT)),
            _ => None,
        }
    }

    /// Whether the plugin plays the file named by [`Plugin::sample`] (and is silent without it).
    /// The Drum Pads play the files of [`Plugin::samples`] instead: [`Plugin::files`] is both.
    pub fn takes_sample(self) -> bool {
        matches!(self, PluginKind::Sampler | PluginKind::SoundFont | PluginKind::Slicer | PluginKind::Granular)
    }

    /// Whether [`Plugin::sample`] names a file the plugin plays: those of [`PluginKind::takes_sample`],
    /// and the Convolution Reverb's impulse response, which has a synthesised one without it.
    pub fn takes_file(self) -> bool {
        self.takes_sample() || self == PluginKind::Convolution
    }

    /// Whether the plugin plays files ([`Plugin::files`]) and is silent without them.
    pub fn plays_files(self) -> bool {
        self.takes_sample() || self == PluginKind::DrumPads
    }

    pub fn label(self) -> &'static str {
        match self {
            PluginKind::Sampler => "Sampler",
            PluginKind::TripleOsc => "Triple Osc",
            PluginKind::DrumSynth => "Drum Synth",
            PluginKind::Pluck => "Pluck",
            PluginKind::Reverb => "Reverb",
            PluginKind::Delay => "Delay",
            PluginKind::Eq => "Equalizer",
            PluginKind::Compressor => "Compressor",
            PluginKind::Filter => "Filter",
            PluginKind::Distortion => "Distortion",
            PluginKind::Limiter => "Limiter",
            PluginKind::Fm => "FM Synth",
            PluginKind::SuperSaw => "Super Saw",
            PluginKind::Additive => "Additive",
            PluginKind::SoundFont => "SoundFont Player",
            PluginKind::Slicer => "Slicer",
            PluginKind::Chorus => "Chorus",
            PluginKind::Flanger => "Flanger",
            PluginKind::Phaser => "Phaser",
            PluginKind::Bitcrusher => "Bitcrusher",
            PluginKind::Tremolo => "Tremolo",
            PluginKind::Widener => "Stereo Imager",
            PluginKind::Wavetable => "Wavetable",
            PluginKind::ParametricEq => "Parametric EQ",
            PluginKind::Gate => "Noise Gate",
            PluginKind::Multiband => "Multiband Compressor",
            PluginKind::TransientShaper => "Transient Shaper",
            PluginKind::AutoPan => "Auto-Pan",
            PluginKind::Vibrato => "Vibrato",
            PluginKind::RingMod => "Ring Modulator",
            PluginKind::BassLine => "Bass Line",
            PluginKind::DrumMachine => "Drum Machine",
            PluginKind::Convolution => "Convolution Reverb",
            PluginKind::PitchShifter => "Pitch Shifter",
            PluginKind::FreqShifter => "Frequency Shifter",
            PluginKind::Analyser => "Spectrum Analyser",
            PluginKind::VolumeShaper => "Volume Shaper",
            PluginKind::Stutter => "Stutter",
            PluginKind::Vocoder => "Vocoder",
            PluginKind::Formant => "Vowel Filter",
            PluginKind::LoFi => "Lo-Fi",
            PluginKind::Maximizer => "Maximizer",
            PluginKind::Loudness => "Loudness Meter",
            PluginKind::Tuner => "Tuner",
            PluginKind::Granular => "Granular",
            PluginKind::Strings => "String Ensemble",
            PluginKind::ToneGen => "Noise & Tone",
            PluginKind::PeakController => "Peak Controller",
            PluginKind::DrumPads => "Drum Pads",
            PluginKind::EnvelopeController => "Envelope Controller",
            PluginKind::Piano => "Piano",
            PluginKind::HostedInstrument => "Instrument plugin",
            PluginKind::HostedEffect => "Effect plugin",
        }
    }

    /// The serde name (`triple-osc`, …), also what commands accept.
    pub fn id(self) -> &'static str {
        match self {
            PluginKind::Sampler => "sampler",
            PluginKind::TripleOsc => "triple-osc",
            PluginKind::DrumSynth => "drum-synth",
            PluginKind::Pluck => "pluck",
            PluginKind::Reverb => "reverb",
            PluginKind::Delay => "delay",
            PluginKind::Eq => "eq",
            PluginKind::Compressor => "compressor",
            PluginKind::Filter => "filter",
            PluginKind::Distortion => "distortion",
            PluginKind::Limiter => "limiter",
            PluginKind::Fm => "fm",
            PluginKind::SuperSaw => "super-saw",
            PluginKind::Additive => "additive",
            PluginKind::SoundFont => "sound-font",
            PluginKind::Slicer => "slicer",
            PluginKind::Chorus => "chorus",
            PluginKind::Flanger => "flanger",
            PluginKind::Phaser => "phaser",
            PluginKind::Bitcrusher => "bitcrusher",
            PluginKind::Tremolo => "tremolo",
            PluginKind::Widener => "widener",
            PluginKind::Wavetable => "wavetable",
            PluginKind::ParametricEq => "parametric-eq",
            PluginKind::Gate => "gate",
            PluginKind::Multiband => "multiband",
            PluginKind::TransientShaper => "transient-shaper",
            PluginKind::AutoPan => "auto-pan",
            PluginKind::Vibrato => "vibrato",
            PluginKind::RingMod => "ring-mod",
            PluginKind::BassLine => "bass-line",
            PluginKind::DrumMachine => "drum-machine",
            PluginKind::Convolution => "convolution",
            PluginKind::PitchShifter => "pitch-shifter",
            PluginKind::FreqShifter => "freq-shifter",
            PluginKind::Analyser => "analyser",
            PluginKind::VolumeShaper => "volume-shaper",
            PluginKind::Stutter => "stutter",
            PluginKind::Vocoder => "vocoder",
            PluginKind::Formant => "formant",
            PluginKind::LoFi => "lo-fi",
            PluginKind::Maximizer => "maximizer",
            PluginKind::Loudness => "loudness",
            PluginKind::Tuner => "tuner",
            PluginKind::Granular => "granular",
            PluginKind::Strings => "strings",
            PluginKind::ToneGen => "tone-gen",
            PluginKind::PeakController => "peak-controller",
            PluginKind::DrumPads => "drum-pads",
            PluginKind::EnvelopeController => "envelope-controller",
            PluginKind::Piano => "piano",
            PluginKind::HostedInstrument => "hosted-instrument",
            PluginKind::HostedEffect => "hosted-effect",
        }
    }

    pub fn from_id(id: &str) -> Option<Self> {
        Self::ALL.iter().copied().find(|k| k.id() == id)
    }

    pub fn params(self) -> &'static [ParamDesc] {
        match self {
            PluginKind::Sampler => SAMPLER,
            PluginKind::TripleOsc => TRIPLE_OSC,
            PluginKind::DrumSynth => DRUM_SYNTH,
            PluginKind::Pluck => PLUCK,
            PluginKind::Reverb => REVERB,
            PluginKind::Delay => DELAY,
            PluginKind::Eq => EQ,
            PluginKind::Compressor => COMPRESSOR,
            PluginKind::Filter => FILTER,
            PluginKind::Distortion => DISTORTION,
            PluginKind::Limiter => LIMITER,
            PluginKind::Fm => FM,
            PluginKind::SuperSaw => SUPER_SAW,
            PluginKind::Additive => ADDITIVE,
            PluginKind::SoundFont => SOUND_FONT,
            PluginKind::Slicer => SLICER,
            PluginKind::Chorus => CHORUS,
            PluginKind::Flanger => FLANGER,
            PluginKind::Phaser => PHASER,
            PluginKind::Bitcrusher => BITCRUSHER,
            PluginKind::Tremolo => TREMOLO,
            PluginKind::Widener => WIDENER,
            PluginKind::Wavetable => WAVETABLE,
            PluginKind::ParametricEq => PARAMETRIC_EQ,
            PluginKind::Gate => GATE,
            PluginKind::Multiband => MULTIBAND,
            PluginKind::TransientShaper => TRANSIENT_SHAPER,
            PluginKind::AutoPan => AUTO_PAN,
            PluginKind::Vibrato => VIBRATO,
            PluginKind::RingMod => RING_MOD,
            PluginKind::BassLine => BASS_LINE,
            PluginKind::DrumMachine => DRUM_MACHINE,
            PluginKind::Convolution => CONVOLUTION,
            PluginKind::PitchShifter => PITCH_SHIFTER,
            PluginKind::FreqShifter => FREQ_SHIFTER,
            PluginKind::Analyser => ANALYSER,
            PluginKind::VolumeShaper => VOLUME_SHAPER,
            PluginKind::Stutter => STUTTER,
            PluginKind::Vocoder => VOCODER,
            PluginKind::Formant => FORMANT,
            PluginKind::LoFi => LOFI,
            PluginKind::Maximizer => MAXIMIZER,
            PluginKind::Loudness => LOUDNESS,
            PluginKind::Tuner => TUNER,
            PluginKind::Granular => GRANULAR,
            PluginKind::Strings => STRINGS,
            PluginKind::ToneGen => TONE_GEN,
            PluginKind::PeakController => PEAK_CONTROLLER,
            PluginKind::DrumPads => DRUM_PADS,
            PluginKind::EnvelopeController => ENVELOPE_CONTROLLER,
            PluginKind::Piano => PIANO,
            // A hosted plugin's parameters are its own, asked of it while it is loaded.
            PluginKind::HostedInstrument | PluginKind::HostedEffect => &[],
        }
    }

    /// How an editor breaks the parameter table into rows of knobs, where the table has a shape of
    /// its own: the length of each row. Empty lays it out in rows of equal length.
    pub fn rows(self) -> &'static [usize] {
        match self {
            // A row per band, then the crossovers and the timing.
            PluginKind::Multiband => &[3, 3, 3, 4],
            // Where and how the grains are taken, how they are played, the envelope.
            PluginKind::Granular => &[5, 4, 4],
            PluginKind::Strings | PluginKind::Vocoder | PluginKind::LoFi => &[4, 4],
            // What it does, then the switch and the mix.
            PluginKind::Stutter => &[5, 2],
            _ => &[],
        }
    }

    /// The pages an editor spreads the parameter table over, where there is too much of it for
    /// one: each a name and the parameters on it, in the order they are laid out. Empty shows the
    /// whole table at once.
    pub fn pages(self) -> &'static [Page] {
        match self {
            PluginKind::Sampler => SAMPLER_PAGES,
            _ => &[],
        }
    }

    pub fn param_index(self, id: &str) -> Option<usize> {
        self.params().iter().position(|d| d.id == id)
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Plugin {
    pub kind: PluginKind,
    #[serde(default)]
    pub params: Vec<f32>,
    /// Sampler, Slicer and Granular: path of the audio file. SoundFont Player: path of the `.sf2` file.
    /// Convolution Reverb: the audio file it plays as its impulse response; empty for a synthesised one.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub sample: String,
    /// Drum Pads: the path of each pad's audio file, by pad; empty for a pad that has none.
    /// Every other kind has none.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub samples: Vec<String>,
    /// The hosted kinds: which installed plugin this is. Every other kind has none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hosted: Option<Box<Hosted>>,
    /// Sampler: it plays only part of its file (a take played from the file it was captured into):
    /// these of its channels, the first and how many (one, heard on both sides, or two), and no frame
    /// outside its region, not even to read between two frames. None (and in projects from before
    /// it): the first two channels, read as they come.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub part: Option<(u16, u16)>,
    /// The files of [`Plugin::reads`] that are left out ([`LEFT_OUT`]). It goes with the plugin into
    /// its copies and the undo steps, and not into a file: opened again, the project reads them.
    #[serde(skip)]
    pub kept_out: std::collections::BTreeSet<String>,
}

/// Why a file in [`Plugin::kept_out`] is not read.
pub const LEFT_OUT: &str = "left out, as an agent that may not read it opened the project: open it again to play it";

impl Plugin {
    pub fn new(kind: PluginKind) -> Self {
        Plugin {
            kind,
            params: kind.params().iter().map(|d| d.default).collect(),
            sample: String::new(),
            samples: Vec::new(),
            hosted: None,
            part: None,
            kept_out: Default::default(),
        }
    }

    /// The installed plugin `hosted`, as an instrument or as an effect.
    pub fn of_hosted(hosted: Hosted, instrument: bool) -> Self {
        let kind = if instrument { PluginKind::HostedInstrument } else { PluginKind::HostedEffect };
        Plugin { hosted: Some(Box::new(hosted)), ..Plugin::new(kind) }
    }

    /// What to call it: the installed plugin's own name, or the kind's.
    pub fn name(&self) -> &str {
        self.hosted.as_deref().map_or(self.kind.label(), |h| h.name.as_str())
    }

    /// Every file the plugin plays: [`Plugin::sample`] of a kind that takes one ([`PluginKind::takes_file`]),
    /// and the pads' of the Drum Pads.
    pub fn files(&self) -> impl Iterator<Item = &String> {
        let one = self.kind.takes_file().then_some(&self.sample);
        one.into_iter().chain(self.samples.iter().filter(|_| self.kind == PluginKind::DrumPads)).filter(|path| !path.is_empty())
    }

    /// Every file that is read for it: [`Plugin::files`] and the installed plugin's own, without those kept out.
    pub fn reads(&self) -> impl Iterator<Item = &String> {
        self.files().chain(self.hosted.as_deref().map(|hosted| &hosted.path)).filter(|path| !self.kept_out.contains(*path))
    }

    /// The user named the file at `path` for it: it is no longer kept out.
    pub fn let_in(&mut self, path: &str) {
        self.kept_out.remove(path);
    }

    /// [`Plugin::files`], to point them somewhere else.
    pub fn files_mut(&mut self) -> impl Iterator<Item = &mut String> {
        let (one, pads) = (self.kind.takes_file(), self.kind == PluginKind::DrumPads);
        one.then_some(&mut self.sample).into_iter().chain(self.samples.iter_mut().filter(move |_| pads)).filter(|path| !path.is_empty())
    }

    /// Every parameter back to its default; the files it plays stay.
    pub fn reset(&mut self) {
        self.params = Plugin::new(self.kind).params;
    }

    /// Drum Pads: gives pad `pad` the file at `path` (empty for none). The list is as long as its
    /// last loaded pad needs, and never longer than the kit. `false`, and nothing changed, for
    /// another plugin, a pad the kit does not have and a path longer than [`crate::MAX_PATH`].
    pub fn set_pad(&mut self, pad: usize, path: &str) -> bool {
        if self.kind != PluginKind::DrumPads || pad >= drum_pads::PADS || path.len() > crate::MAX_PATH {
            return false;
        }
        if self.samples.len() <= pad {
            self.samples.resize(pad + 1, String::new());
        }
        if let Some(slot) = self.samples.get_mut(pad) {
            *slot = path.to_string();
        }
        self.samples.truncate(self.samples.iter().rposition(|path| !path.is_empty()).map_or(0, |last| last + 1));
        true
    }

    /// The parameter's value, clamped to its range; the default when the file didn't have it.
    pub fn get(&self, index: usize) -> f32 {
        let Some(d) = self.kind.params().get(index) else { return 0.0 };
        let v = self.params.get(index).copied().unwrap_or(d.default);
        if v.is_finite() { v.clamp(d.min, d.max) } else { d.default }
    }

    pub fn set(&mut self, index: usize, value: f32) -> bool {
        let Some(d) = self.kind.params().get(index) else { return false };
        if self.params.len() <= index {
            self.params = (0..self.kind.params().len()).map(|i| self.get(i)).collect();
        }
        let v = if value.is_finite() { value.clamp(d.min, d.max) } else { d.default };
        if let Some(slot) = self.params.get_mut(index) {
            *slot = if d.choices.is_empty() { v } else { v.round() };
        }
        true
    }

    pub fn set_by_id(&mut self, id: &str, value: f32) -> bool {
        self.kind.param_index(id).is_some_and(|i| self.set(i, value))
    }
}
