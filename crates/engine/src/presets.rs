//! Plugin presets: named parameter sets for the built-in instruments and effects. Factory
//! presets are the tables below (original settings, tuned by ear); a preset only names the
//! parameters it changes, so it layers over the plugin's defaults.

use craft_mcp::roots::Roots;
use loopcraft_dsp::{Biquad, BiquadKind};
use loopcraft_project::{Plugin, PluginKind, parametric_eq as peq};
use serde_json::{Value, json};

use crate::commands::{Command, cmd, index, missing, text};
use crate::{Error, Result, Session, userpresets};

pub const COMMANDS: &[Command] = &[
    cmd("preset.list", "List presets", "", "", "kind? (plugin id; every kind when omitted): the factory presets, then yours (user: true)", list),
    cmd("preset.apply", "Load preset", "", "", "name (a factory preset or one of yours), kind?, channel? — or — insert?, slot (an effect)", apply),
];

pub struct Preset {
    pub kind: PluginKind,
    pub name: &'static str,
    pub params: &'static [(&'static str, f32)],
}

const fn preset(kind: PluginKind, name: &'static str, params: &'static [(&'static str, f32)]) -> Preset {
    Preset { kind, name, params }
}

use PluginKind as K;

pub const FACTORY: &[Preset] = &[
    preset(
        K::TripleOsc,
        "Saw Bass",
        &[
            ("osc1_wave", 2.0),
            ("osc2_wave", 3.0),
            ("osc2_coarse", -12.0),
            ("osc2_level", 0.6),
            ("cutoff", 0.4),
            ("resonance", 0.3),
            ("decay", 0.25),
            ("sustain", 0.5),
            ("release", 0.08),
        ],
    ),
    preset(
        K::TripleOsc,
        "Sub Bass",
        &[("osc1_wave", 0.0), ("osc2_wave", 1.0), ("osc2_level", 0.2), ("osc2_fine", 0.0), ("cutoff", 0.5), ("sustain", 0.9), ("release", 0.1)],
    ),
    preset(
        K::TripleOsc,
        "Acid Line",
        &[("osc1_wave", 2.0), ("osc2_level", 0.0), ("cutoff", 0.36), ("resonance", 0.85), ("decay", 0.18), ("sustain", 0.2), ("release", 0.05)],
    ),
    preset(
        K::TripleOsc,
        "Square Lead",
        &[
            ("osc1_wave", 3.0),
            ("osc2_wave", 3.0),
            ("osc2_fine", 9.0),
            ("osc2_level", 0.5),
            ("cutoff", 0.75),
            ("resonance", 0.2),
            ("sustain", 0.6),
            ("release", 0.25),
        ],
    ),
    preset(
        K::TripleOsc,
        "Soft Pad",
        &[
            ("osc1_wave", 1.0),
            ("osc2_wave", 2.0),
            ("osc2_fine", 14.0),
            ("osc2_level", 0.35),
            ("osc3_wave", 0.0),
            ("osc3_level", 0.4),
            ("cutoff", 0.55),
            ("attack", 0.6),
            ("sustain", 0.85),
            ("release", 1.4),
        ],
    ),
    preset(
        K::TripleOsc,
        "Organ",
        &[
            ("osc1_wave", 0.0),
            ("osc2_wave", 0.0),
            ("osc2_coarse", 12.0),
            ("osc2_fine", 0.0),
            ("osc2_level", 0.5),
            ("osc3_wave", 0.0),
            ("osc3_coarse", 19.0),
            ("osc3_level", 0.3),
            ("sustain", 1.0),
            ("release", 0.06),
        ],
    ),
    preset(K::Fm, "Bell", &[("ratio", 3.5), ("amount", 3.0), ("attack", 0.002), ("decay", 1.6), ("sustain", 0.0), ("release", 1.2)]),
    preset(K::Fm, "Electric Piano", &[("ratio", 1.0), ("amount", 1.4), ("attack", 0.003), ("decay", 0.9), ("sustain", 0.25), ("release", 0.4)]),
    preset(K::Fm, "Metal Bass", &[("ratio", 0.5), ("amount", 5.5), ("attack", 0.002), ("decay", 0.3), ("sustain", 0.5), ("release", 0.1)]),
    preset(K::Fm, "Glass Pad", &[("ratio", 2.0), ("amount", 1.2), ("attack", 0.5), ("decay", 1.0), ("sustain", 0.8), ("release", 1.5)]),
    preset(K::SuperSaw, "Anthem Lead", &[("detune", 0.45), ("cutoff", 0.85), ("attack", 0.005), ("sustain", 0.8), ("release", 0.3)]),
    preset(K::SuperSaw, "Wide Pad", &[("detune", 0.7), ("cutoff", 0.6), ("attack", 0.5), ("sustain", 0.9), ("release", 1.6)]),
    preset(K::SuperSaw, "Pluck Stab", &[("detune", 0.3), ("cutoff", 0.7), ("attack", 0.002), ("decay", 0.22), ("sustain", 0.0), ("release", 0.2)]),
    preset(K::DrumSynth, "Deep Kick", &[("kind", 0.0), ("tune", -3.0), ("decay", 1.5), ("tone", 0.3)]),
    preset(K::DrumSynth, "Tight Kick", &[("kind", 0.0), ("tune", 2.0), ("decay", 0.5), ("tone", 0.7)]),
    preset(K::DrumSynth, "Snare", &[("kind", 1.0), ("decay", 1.0), ("tone", 0.5)]),
    preset(K::DrumSynth, "Clap", &[("kind", 2.0), ("decay", 1.0), ("tone", 0.5)]),
    preset(K::DrumSynth, "Closed Hat", &[("kind", 3.0), ("decay", 0.8), ("tone", 0.6)]),
    preset(K::DrumSynth, "Open Hat", &[("kind", 4.0), ("decay", 1.2), ("tone", 0.6)]),
    preset(K::DrumSynth, "Low Tom", &[("kind", 5.0), ("tune", -5.0), ("decay", 1.2)]),
    preset(K::Pluck, "Nylon", &[("decay", 0.6), ("damp", 0.55)]),
    preset(K::Pluck, "Steel", &[("decay", 0.85), ("damp", 0.15)]),
    preset(K::Pluck, "Muted", &[("decay", 0.2), ("damp", 0.8)]),
    preset(K::Reverb, "Small Room", &[("size", 0.25), ("damp", 0.6), ("wet", 0.18)]),
    preset(K::Reverb, "Hall", &[("size", 0.75), ("damp", 0.35), ("wet", 0.3)]),
    preset(K::Reverb, "Cathedral", &[("size", 0.97), ("damp", 0.15), ("wet", 0.45)]),
    preset(K::Delay, "Slapback", &[("time", 0.25), ("feedback", 0.1), ("wet", 0.3), ("ping_pong", 0.0)]),
    preset(K::Delay, "Dotted Eighth", &[("time", 0.75), ("feedback", 0.45), ("wet", 0.35), ("ping_pong", 0.0)]),
    preset(K::Delay, "Ping Pong", &[("time", 0.5), ("feedback", 0.55), ("wet", 0.4), ("ping_pong", 1.0)]),
    preset(K::Eq, "Low Cut", &[("low", -12.0)]),
    preset(K::Eq, "Air", &[("high", 6.0)]),
    preset(K::Eq, "Scoop", &[("low", 3.0), ("mid", -5.0), ("mid_freq", 600.0), ("high", 3.0)]),
    preset(K::Compressor, "Glue", &[("threshold", -14.0), ("ratio", 2.0), ("attack", 30.0), ("release", 250.0), ("makeup", 2.0)]),
    preset(K::Compressor, "Punch", &[("threshold", -20.0), ("ratio", 5.0), ("attack", 25.0), ("release", 90.0), ("makeup", 5.0)]),
    preset(K::Compressor, "Squash", &[("threshold", -32.0), ("ratio", 12.0), ("attack", 1.0), ("release", 60.0), ("makeup", 12.0)]),
    preset(K::Filter, "Telephone", &[("mode", 2.0), ("cutoff", 0.62), ("resonance", 0.3)]),
    preset(K::Filter, "Under Water", &[("mode", 0.0), ("cutoff", 0.38), ("resonance", 0.25)]),
    preset(K::Distortion, "Warm", &[("drive", 0.12), ("level", 0.9)]),
    preset(K::Distortion, "Fuzz", &[("drive", 0.8), ("level", 0.55)]),
    preset(K::Limiter, "Loud", &[("gain", 6.0), ("ceiling", -0.3), ("release", 80.0)]),
    preset(K::Chorus, "Shimmer", &[("rate", 0.4), ("depth", 0.7), ("mix", 0.5)]),
    preset(K::Flanger, "Jet", &[("rate", 0.12), ("depth", 0.9), ("feedback", 0.8), ("mix", 0.5)]),
    preset(K::Phaser, "Slow Sweep", &[("rate", 0.15), ("depth", 0.9), ("feedback", 0.6), ("mix", 0.5)]),
    preset(K::Bitcrusher, "Eight Bit", &[("bits", 8.0), ("downsample", 6.0)]),
    preset(K::Tremolo, "Auto Pan", &[("rate", 2.0), ("depth", 0.9), ("pan", 1.0)]),
    preset(K::Widener, "Mono", &[("width", 0.0)]),
    preset(
        K::Wavetable,
        "Morph Lead",
        &[
            ("table", 0.0),
            ("position", 0.6),
            ("lfo_rate", 0.3),
            ("lfo_depth", 0.3),
            ("unison", 2.0),
            ("detune", 0.3),
            ("spread", 0.6),
            ("cutoff", 0.85),
            ("release", 0.25),
        ],
    ),
    preset(
        K::Wavetable,
        "Pulse Strings",
        &[
            ("table", 1.0),
            ("position", 0.3),
            ("lfo_rate", 0.6),
            ("lfo_depth", 0.5),
            ("unison", 4.0),
            ("detune", 0.4),
            ("spread", 0.8),
            ("cutoff", 0.7),
            ("attack", 0.4),
            ("sustain", 0.85),
            ("release", 1.2),
        ],
    ),
    preset(
        K::Wavetable,
        "Vowel Pad",
        &[
            ("table", 2.0),
            ("position", 0.4),
            ("lfo_rate", 0.15),
            ("lfo_depth", 0.6),
            ("unison", 2.0),
            ("detune", 0.25),
            ("spread", 0.7),
            ("cutoff", 0.75),
            ("attack", 0.6),
            ("sustain", 0.9),
            ("release", 1.5),
        ],
    ),
    preset(
        K::Wavetable,
        "Glass Sweep",
        &[
            ("table", 3.0),
            ("position", 0.5),
            ("lfo_rate", 0.2),
            ("lfo_depth", 1.0),
            ("unison", 1.0),
            ("detune", 0.15),
            ("spread", 1.0),
            ("attack", 0.01),
            ("decay", 1.5),
            ("sustain", 0.4),
            ("release", 1.0),
        ],
    ),
    preset(
        K::Wavetable,
        "Hollow Bass",
        &[("table", 0.0), ("position", 1.0), ("unison", 0.0), ("cutoff", 0.45), ("resonance", 0.3), ("decay", 0.25), ("sustain", 0.5), ("release", 0.08)],
    ),
    preset(
        K::ParametricEq,
        "Vocal Presence",
        &[("band1_freq", 100.0), ("band1_gain", -6.0), ("band3_freq", 3000.0), ("band3_gain", 3.0), ("band3_q", 1.2), ("band5_gain", 2.0)],
    ),
    preset(K::ParametricEq, "Bass Boost", &[("band1_freq", 90.0), ("band1_gain", 5.0), ("band2_freq", 300.0), ("band2_gain", -2.0)]),
    preset(
        K::ParametricEq,
        "Small Speaker",
        &[
            ("band1_freq", 400.0),
            ("band1_gain", -18.0),
            ("band3_freq", 1500.0),
            ("band3_gain", 6.0),
            ("band3_q", 0.8),
            ("band5_freq", 3000.0),
            ("band5_gain", -18.0),
        ],
    ),
    preset(K::ParametricEq, "Smile", &[("band1_gain", 4.0), ("band3_freq", 700.0), ("band3_gain", -4.0), ("band3_q", 0.8), ("band5_gain", 4.0)]),
    preset(K::Delay, "Wide Echo", &[("time", 1.0), ("feedback", 0.35), ("wet", 0.3), ("ping_pong", 1.0)]),
    preset(K::Delay, "Sixteenth Bounce", &[("time", 0.25), ("feedback", 0.6), ("wet", 0.25), ("ping_pong", 1.0)]),
    preset(K::Distortion, "Tape Glow", &[("drive", 0.15), ("level", 0.9), ("curve", 0.0), ("tone", 0.75)]),
    preset(K::Distortion, "Tube Edge", &[("drive", 0.3), ("level", 0.8), ("curve", 1.0), ("tone", 0.85)]),
    preset(K::Distortion, "Hard Clip", &[("drive", 0.2), ("level", 0.9), ("curve", 2.0)]),
    preset(K::Distortion, "Parallel Grit", &[("drive", 0.7), ("level", 0.6), ("curve", 1.0), ("tone", 0.6), ("mix", 0.35)]),
    preset(K::Gate, "Drum Tighten", &[("threshold", -30.0), ("attack", 0.5), ("hold", 30.0), ("release", 60.0)]),
    preset(K::Gate, "Noise Floor", &[("threshold", -55.0), ("attack", 5.0), ("hold", 150.0), ("release", 400.0)]),
    preset(K::Gate, "Gentle Duck", &[("threshold", -35.0), ("attack", 2.0), ("hold", 80.0), ("release", 200.0), ("range", -12.0)]),
    preset(K::Gate, "Keyed Chop", &[("threshold", -30.0), ("attack", 0.5), ("hold", 20.0), ("release", 40.0), ("detector", 1.0)]),
    preset(
        K::Multiband,
        "Master Glue",
        &[
            ("low_threshold", -18.0),
            ("mid_threshold", -16.0),
            ("high_threshold", -18.0),
            ("low_ratio", 2.0),
            ("mid_ratio", 1.5),
            ("high_ratio", 2.0),
            ("attack", 30.0),
            ("release", 250.0),
        ],
    ),
    preset(K::Multiband, "Tame Lows", &[("low_freq", 150.0), ("low_threshold", -26.0), ("low_ratio", 6.0), ("mid_ratio", 1.0), ("high_ratio", 1.0)]),
    preset(
        K::Multiband,
        "De-Ess",
        &[("high_freq", 5000.0), ("high_threshold", -32.0), ("high_ratio", 8.0), ("low_ratio", 1.0), ("mid_ratio", 1.0), ("attack", 1.0), ("release", 60.0)],
    ),
    preset(
        K::Multiband,
        "Loud",
        &[
            ("low_threshold", -28.0),
            ("mid_threshold", -26.0),
            ("high_threshold", -28.0),
            ("low_ratio", 5.0),
            ("mid_ratio", 4.0),
            ("high_ratio", 4.0),
            ("low_gain", 6.0),
            ("mid_gain", 5.0),
            ("high_gain", 6.0),
        ],
    ),
    preset(K::TransientShaper, "Punch", &[("attack", 0.6)]),
    preset(K::TransientShaper, "Soften", &[("attack", -0.6)]),
    preset(K::TransientShaper, "Tight", &[("attack", 0.3), ("sustain", -0.7)]),
    preset(K::TransientShaper, "Roomy", &[("attack", -0.2), ("sustain", 0.7), ("output", -2.0)]),
    preset(K::AutoPan, "Slow Drift", &[("rate", 0.2), ("depth", 0.6)]),
    preset(K::AutoPan, "Beat Sweep", &[("sync", 4.0), ("shape", 1.0)]),
    preset(K::AutoPan, "Eighth Chop", &[("sync", 2.0), ("shape", 2.0), ("depth", 0.9)]),
    preset(K::AutoPan, "Synced Tremolo", &[("sync", 1.0), ("depth", 0.7), ("phase", 0.0)]),
    preset(K::Vibrato, "Subtle", &[("rate", 5.0), ("depth", 12.0)]),
    preset(K::Vibrato, "Wobble", &[("rate", 2.5), ("depth", 60.0)]),
    preset(K::Vibrato, "Nervous", &[("rate", 9.0), ("depth", 35.0)]),
    preset(K::RingMod, "Bell Tone", &[("frequency", 440.0), ("mix", 0.5)]),
    preset(K::RingMod, "Robot", &[("frequency", 60.0)]),
    preset(K::RingMod, "Slow Throb", &[("frequency", 4.0)]),
    preset(K::RingMod, "Metallic", &[("frequency", 1800.0), ("mix", 0.7)]),
    preset(K::Additive, "Drawbar Organ", &[("harmonics", 9.0), ("brightness", 0.75), ("attack", 0.004), ("decay", 0.1), ("sustain", 1.0), ("release", 0.06)]),
    preset(
        K::Additive,
        "Bell",
        &[
            ("harmonics", 12.0),
            ("brightness", 0.7),
            ("stretch", 0.8),
            ("env_amount", 0.5),
            ("attack", 0.002),
            ("decay", 2.2),
            ("sustain", 0.0),
            ("release", 1.8),
        ],
    ),
    preset(
        K::Additive,
        "Glass Pad",
        &[
            ("harmonics", 24.0),
            ("brightness", 0.45),
            ("odd_even", 0.4),
            ("formant", 0.8),
            ("formant_amount", 0.5),
            ("stretch", 0.15),
            ("attack", 0.6),
            ("decay", 1.0),
            ("sustain", 0.8),
            ("release", 1.6),
        ],
    ),
    preset(
        K::Additive,
        "Hollow Reed",
        &[
            ("harmonics", 14.0),
            ("brightness", 0.65),
            ("odd_even", 1.0),
            ("formant", 0.45),
            ("formant_amount", 0.35),
            ("env_amount", 0.3),
            ("attack", 0.03),
            ("sustain", 0.85),
            ("release", 0.12),
        ],
    ),
    preset(
        K::Additive,
        "Soft Brass",
        &[
            ("harmonics", 20.0),
            ("brightness", 0.7),
            ("formant", 0.4),
            ("formant_amount", 0.3),
            ("env_amount", 0.8),
            ("attack", 0.06),
            ("decay", 0.4),
            ("sustain", 0.7),
            ("release", 0.2),
        ],
    ),
    preset(K::Slicer, "Sixteenths", &[("mode", 0.0), ("slices", 16.0)]),
    preset(K::Slicer, "Eighths", &[("mode", 0.0), ("slices", 8.0)]),
    preset(K::Slicer, "Every Hit", &[("mode", 1.0), ("sensitivity", 0.9), ("fade", 1.0)]),
    preset(K::Slicer, "Main Hits, Held", &[("mode", 1.0), ("sensitivity", 0.3), ("fade", 5.0), ("play", 1.0)]),
    preset(K::BassLine, "Squelch", &[("cutoff", 0.3), ("resonance", 0.85), ("env_mod", 0.7), ("decay", 0.25), ("accent", 0.8)]),
    preset(K::BassLine, "Rubber Sub", &[("wave", 1.0), ("cutoff", 0.25), ("resonance", 0.3), ("env_mod", 0.3), ("decay", 0.4), ("drive", 0.0)]),
    preset(K::BassLine, "Driven Line", &[("cutoff", 0.4), ("resonance", 0.7), ("env_mod", 0.6), ("decay", 0.2), ("drive", 0.8)]),
    preset(K::BassLine, "Hollow Pluck", &[("wave", 1.0), ("cutoff", 0.35), ("resonance", 0.55), ("env_mod", 0.9), ("decay", 0.1)]),
    preset(K::BassLine, "Slow Opener", &[("cutoff", 0.15), ("resonance", 0.75), ("env_mod", 1.0), ("decay", 1.2), ("accent", 0.4)]),
    preset(K::DrumMachine, "Punchy Kit", &[("kick_tune", 2.0), ("kick_decay", 0.7), ("snare_snap", 0.7), ("hat_decay", 0.7), ("drive", 0.25)]),
    preset(K::DrumMachine, "Boomy Kit", &[("kick_tune", -4.0), ("kick_decay", 2.2), ("snare_tone", 0.3), ("hat_decay", 1.2)]),
    preset(K::DrumMachine, "Crunch Kit", &[("kick_decay", 0.9), ("snare_tone", 0.7), ("snare_snap", 0.8), ("drive", 0.8)]),
    // Kits without files (a preset names none): which pads cut each other off, and how loud each is.
    // Pads 3 and 4 are where the closed and the open hat go, as on the Drum Machine.
    preset(K::DrumPads, "Hats Choke", &[("pad3_choke", 1.0), ("pad4_choke", 1.0)]),
    preset(
        K::DrumPads,
        "Tight Kit",
        &[
            ("pad3_choke", 1.0),
            ("pad4_choke", 1.0),
            ("pad4_decay", 0.4),
            ("pad1_level", 1.2),
            ("pad2_level", 0.9),
            ("pad3_level", 0.6),
            ("pad4_level", 0.6),
            ("velocity", 0.7),
        ],
    ),
    preset(
        K::DrumPads,
        "Wide Kit",
        &[
            ("pad3_choke", 1.0),
            ("pad4_choke", 1.0),
            ("pad3_pan", -0.3),
            ("pad4_pan", 0.3),
            ("pad6_pan", -0.5),
            ("pad7_pan", 0.0),
            ("pad8_pan", 0.5),
            ("pad11_pan", 0.4),
        ],
    ),
    preset(K::Convolution, "Tight Room", &[("impulse", 0.0), ("size", 0.25), ("decay", 0.4), ("mix", 0.2)]),
    preset(K::Convolution, "Concert Hall", &[("impulse", 1.0), ("size", 0.8), ("decay", 2.8), ("pre_delay", 25.0)]),
    preset(K::Convolution, "Vocal Plate", &[("impulse", 2.0), ("decay", 1.6), ("pre_delay", 40.0), ("low_cut", 200.0), ("mix", 0.25)]),
    preset(K::Convolution, "Surf Spring", &[("impulse", 3.0), ("size", 0.4), ("decay", 2.2), ("high_cut", 6000.0), ("mix", 0.35)]),
    preset(K::Convolution, "Dark Cavern", &[("impulse", 1.0), ("size", 1.0), ("decay", 4.0), ("high_cut", 3000.0), ("mix", 0.45)]),
    preset(K::PitchShifter, "Octave Up", &[("semitones", 12.0)]),
    preset(K::PitchShifter, "Octave Down", &[("semitones", -12.0), ("window", 80.0)]),
    preset(K::PitchShifter, "Fifth Above", &[("semitones", 7.0), ("mix", 0.5)]),
    preset(K::PitchShifter, "Thicken", &[("cents", 12.0), ("window", 30.0), ("mix", 0.5)]),
    preset(K::FreqShifter, "Slow Phasing", &[("shift", 0.0), ("fine", 0.3), ("mix", 0.5)]),
    preset(K::FreqShifter, "Metallic", &[("shift", 180.0)]),
    preset(K::FreqShifter, "Sinking", &[("shift", -60.0), ("mix", 0.7)]),
    preset(K::Widener, "Bass Mono", &[("width", 1.0), ("mono_below", 120.0)]),
    preset(K::Widener, "Wide Top", &[("width", 1.7), ("mono_below", 200.0)]),
    preset(K::Widener, "Swap Sides", &[("width", 1.0), ("swap", 1.0)]),
    preset(K::Analyser, "Fast", &[("smoothing", 0.2)]),
    preset(K::Analyser, "Slow", &[("smoothing", 0.95)]),
    preset(K::Analyser, "Wide Range", &[("range", 120.0)]),
    preset(K::VolumeShaper, "Pump", &[("shape", 0.0), ("depth", 0.85), ("smooth", 8.0)]),
    preset(K::VolumeShaper, "Hard Duck", &[("shape", 1.0), ("depth", 1.0), ("smooth", 3.0)]),
    preset(K::VolumeShaper, "Sixteenth Gate", &[("shape", 3.0), ("length", 2.0), ("depth", 1.0), ("smooth", 2.0)]),
    preset(K::VolumeShaper, "Trance Gate", &[("shape", 4.0), ("length", 2.0), ("depth", 1.0), ("smooth", 4.0)]),
    preset(K::VolumeShaper, "Slow Swell", &[("shape", 6.0), ("length", 3.0), ("depth", 1.0), ("smooth", 20.0)]),
    preset(K::Stutter, "Eighth Repeat", &[("mode", 0.0), ("length", 2.0)]),
    preset(K::Stutter, "Buzz Roll", &[("mode", 0.0), ("length", 0.0), ("gate", 0.8)]),
    preset(K::Stutter, "Choppy Quarter", &[("mode", 0.0), ("length", 3.0), ("gate", 0.5), ("repeats", 4.0)]),
    preset(K::Stutter, "Tape Stop", &[("mode", 1.0), ("stop_time", 0.8)]),
    preset(K::Stutter, "Rewind", &[("mode", 2.0), ("length", 4.0)]),
    preset(K::Vocoder, "Robot", &[("bands", 1.0), ("carrier", 0.0), ("pitch", 45.0), ("release", 30.0)]),
    preset(K::Vocoder, "Whisper", &[("bands", 2.0), ("carrier", 1.0), ("high_pass", 0.4)]),
    preset(K::Vocoder, "Vintage Eight", &[("bands", 0.0), ("attack", 10.0), ("release", 80.0), ("high_pass", 0.1)]),
    preset(K::Vocoder, "Small Voice", &[("bands", 2.0), ("formant", 5.0), ("pitch", 57.0)]),
    preset(K::Vocoder, "Giant", &[("bands", 1.0), ("formant", -5.0), ("pitch", 33.0), ("release", 120.0)]),
    preset(K::Formant, "Ah", &[("vowel", 0.0), ("resonance", 0.7)]),
    preset(K::Formant, "Ee", &[("vowel", 2.0), ("resonance", 0.7)]),
    preset(K::Formant, "Talking", &[("vowel", 2.0), ("resonance", 0.75), ("lfo_rate", 0.8), ("lfo_amount", 1.0)]),
    preset(K::Formant, "Wah", &[("vowel", 4.0), ("resonance", 0.8), ("env_amount", -0.8)]),
    preset(K::LoFi, "Worn Tape", &[("wow", 0.5), ("flutter", 0.4), ("saturation", 0.5), ("bandwidth", 6000.0), ("hiss", 0.3), ("crackle", 0.0)]),
    preset(K::LoFi, "Dusty Record", &[("wow", 0.4), ("flutter", 0.0), ("saturation", 0.2), ("bandwidth", 9000.0), ("hiss", 0.1), ("crackle", 0.7)]),
    preset(K::LoFi, "Old Radio", &[("wow", 0.0), ("flutter", 0.1), ("saturation", 0.7), ("bandwidth", 3000.0), ("hiss", 0.4), ("crackle", 0.0)]),
    preset(K::LoFi, "Warm Only", &[("wow", 0.0), ("flutter", 0.0), ("saturation", 0.45), ("bandwidth", 12000.0), ("hiss", 0.0), ("crackle", 0.0)]),
    preset(K::LoFi, "Found In The Attic", &[("age", 0.9)]),
    preset(K::Maximizer, "Gentle Lift", &[("gain", 3.0), ("ceiling", -1.0), ("release", 150.0)]),
    preset(K::Maximizer, "Loud", &[("gain", 9.0), ("ceiling", -0.3), ("release", 60.0)]),
    preset(K::Maximizer, "Streaming Safe", &[("gain", 5.0), ("ceiling", -1.0), ("release", 100.0)]),
    preset(K::Maximizer, "Just The Ceiling", &[("gain", 0.0), ("ceiling", -0.1), ("release", 50.0)]),
    preset(K::Loudness, "Streaming", &[("target", -14.0)]),
    preset(K::Loudness, "Broadcast", &[("target", -23.0)]),
    preset(K::Loudness, "Club", &[("target", -9.0)]),
    preset(K::Tuner, "Concert Pitch", &[("reference", 440.0)]),
    preset(K::Tuner, "A at 432", &[("reference", 432.0)]),
    preset(K::Tuner, "Orchestra", &[("reference", 442.0)]),
    preset(K::Granular, "Frozen Cloud", &[("position_jitter", 0.02), ("size", 200.0), ("density", 40.0), ("attack", 0.3), ("release", 1.0)]),
    preset(K::Granular, "Shimmer", &[("size", 60.0), ("density", 60.0), ("pitch", 12.0), ("pitch_jitter", 0.2), ("spread", 1.0), ("release", 0.8)]),
    preset(K::Granular, "Scatter", &[("position", 0.5), ("position_jitter", 1.0), ("size", 40.0), ("density", 15.0), ("spread", 1.0), ("window", 3.0)]),
    preset(K::Granular, "Backwards Wash", &[("size", 300.0), ("density", 20.0), ("reverse", 1.0), ("attack", 0.5), ("release", 1.5)]),
    preset(K::Granular, "Stutter Grains", &[("position_jitter", 0.0), ("size", 30.0), ("density", 12.0), ("spread", 0.2), ("window", 2.0)]),
    preset(K::Strings, "Ensemble", &[]),
    preset(K::Strings, "Solo Section", &[("shape", 0.0), ("octave", 0.0), ("ensemble", 0.35), ("attack", 0.12)]),
    preset(K::Strings, "Hollow Pad", &[("shape", 1.0), ("octave", 0.2), ("body", 0.3), ("attack", 0.8), ("release", 1.5)]),
    preset(K::Strings, "Bright Octaves", &[("octave", 1.0), ("ensemble", 0.9), ("body", 0.2), ("attack", 0.08)]),
    preset(K::Strings, "Slow Swell", &[("ensemble", 1.0), ("vibrato", 12.0), ("attack", 2.0), ("release", 2.5)]),
    preset(K::ToneGen, "White Noise", &[("signal", 0.0)]),
    preset(K::ToneGen, "Pink Noise", &[("signal", 1.0), ("level", -6.0)]),
    preset(K::ToneGen, "Brown Noise", &[("signal", 2.0), ("level", -6.0)]),
    preset(K::ToneGen, "Reference Tone", &[("signal", 3.0), ("level", -18.0)]),
    preset(K::ToneGen, "Ten Second Sweep", &[("signal", 4.0), ("level", -18.0), ("sweep", 10.0)]),
    // The Piano: set by the numbers, not yet by ear.
    preset(K::Piano, "Grand", &[]),
    preset(K::Piano, "Soft Felt", &[("tone", 0.15), ("touch", 0.8), ("hammer", 0.15), ("decay", 6.0), ("release", 0.5)]),
    preset(K::Piano, "Bright Pop", &[("tone", 0.9), ("touch", 0.4), ("hammer", 0.6), ("release", 0.25)]),
    preset(K::Piano, "Held Pedal", &[("decay", 14.0), ("release", 2.5)]),
    preset(K::Piano, "Staccato Keys", &[("tone", 0.6), ("hammer", 0.5), ("decay", 3.0), ("release", 0.08)]),
    // Look-ahead and the Peak Controller: set by the numbers, not yet by ear.
    preset(K::Maximizer, "Clean Look-Ahead", &[("gain", 3.0), ("ceiling", -1.0), ("release", 120.0), ("lookahead", 5.0)]),
    preset(K::Maximizer, "Loud Look-Ahead", &[("gain", 9.0), ("ceiling", -0.3), ("release", 60.0), ("lookahead", 5.0)]),
    preset(K::PeakController, "Duck", &[("attack", 2.0), ("release", 150.0), ("base", 0.8), ("amount", -0.8)]),
    preset(K::PeakController, "Pump", &[("attack", 1.0), ("release", 300.0), ("base", 0.8), ("amount", -1.0)]),
    preset(K::PeakController, "Silent Key", &[("attack", 1.0), ("release", 200.0), ("base", 0.8), ("amount", -1.0), ("mute", 1.0)]),
    preset(K::PeakController, "Open Up", &[("attack", 10.0), ("release", 250.0), ("base", 0.2), ("amount", 0.8)]),
    // The Envelope Controller: set by the numbers, not yet by ear.
    preset(K::EnvelopeController, "Filter Pluck", &[("attack", 2.0), ("decay", 180.0), ("sustain", 0.0), ("release", 120.0), ("base", 0.2), ("amount", 0.7)]),
    preset(K::EnvelopeController, "Chord Swell", &[("attack", 800.0), ("decay", 400.0), ("sustain", 1.0), ("release", 600.0), ("base", 0.0), ("amount", 1.0)]),
    preset(K::EnvelopeController, "Note Duck", &[("attack", 5.0), ("decay", 250.0), ("sustain", 0.0), ("release", 100.0), ("base", 0.8), ("amount", -0.8)]),
    preset(K::EnvelopeController, "Gate", &[("attack", 1.0), ("decay", 1.0), ("sustain", 1.0), ("release", 20.0), ("base", 0.0), ("amount", 1.0)]),
    // The sampler's shaping, for whatever sample is loaded: set by the numbers, not yet by ear.
    preset(K::Sampler, "Tight One-Shot", &[("one_shot", 1.0), ("declick", 2.0), ("interpolation", 1.0)]),
    preset(
        K::Sampler,
        "Pad Swell",
        &[
            ("one_shot", 0.0),
            ("loop", 1.0),
            ("crossfade", 80.0),
            ("attack", 0.8),
            ("release", 1.2),
            ("filter", 1.0),
            ("cutoff", 0.6),
            ("filter_env", 2.0),
            ("filter_attack", 1.2),
            ("filter_decay", 2.0),
            ("filter_sustain", 0.6),
            ("filter_release", 1.2),
            ("interpolation", 1.0),
        ],
    ),
    preset(
        K::Sampler,
        "Plucky",
        &[
            ("one_shot", 0.0),
            ("decay", 0.25),
            ("sustain", 0.0),
            ("release", 0.15),
            ("filter", 1.0),
            ("cutoff", 0.45),
            ("key_track", 0.5),
            ("vel_cutoff", 0.4),
            ("filter_env", 4.0),
            ("filter_decay", 0.18),
        ],
    ),
    preset(
        K::Sampler,
        "Low-Pass Sweep",
        &[
            ("one_shot", 0.0),
            ("loop", 1.0),
            ("crossfade", 40.0),
            ("release", 0.4),
            ("filter", 2.0),
            ("cutoff", 0.3),
            ("resonance", 0.45),
            ("filter_env", 5.0),
            ("filter_attack", 1.5),
            ("filter_decay", 2.5),
            ("filter_sustain", 0.3),
        ],
    ),
    preset(
        K::Sampler,
        "Wobble",
        &[
            ("one_shot", 0.0),
            ("loop", 1.0),
            ("crossfade", 40.0),
            ("release", 0.1),
            ("filter", 2.0),
            ("cutoff", 0.4),
            ("resonance", 0.5),
            ("lfo_sync", 6.0),
            ("lfo_cutoff", 2.5),
            ("lfo_run", 1.0),
        ],
    ),
    preset(K::Sampler, "Pitch Drop", &[("one_shot", 1.0), ("pitch_env", 12.0), ("pitch_decay", 0.08), ("declick", 1.0), ("vel_volume", 0.8)]),
    preset(
        K::Sampler,
        "Reverse Swell",
        &[
            ("one_shot", 1.0),
            ("reverse", 1.0),
            ("declick", 10.0),
            ("filter", 1.0),
            ("cutoff", 0.5),
            ("filter_env", 3.0),
            ("filter_attack", 1.0),
            ("filter_sustain", 1.0),
        ],
    ),
    preset(
        K::Sampler,
        "Vibrato Lead",
        &[
            ("one_shot", 0.0),
            ("loop", 1.0),
            ("crossfade", 30.0),
            ("attack", 0.01),
            ("release", 0.2),
            ("lfo_rate", 5.5),
            ("lfo_delay", 0.25),
            ("lfo_fade", 0.4),
            ("lfo_pitch", 0.3),
            ("interpolation", 1.0),
        ],
    ),
    preset(
        K::Sampler,
        "Humanised Hits",
        &[
            ("one_shot", 1.0),
            ("detune", 12.0),
            ("random_start", 0.01),
            ("vel_start", 0.02),
            ("vel_pitch", 1.0),
            ("filter", 1.0),
            ("cutoff", 0.9),
            ("vel_cutoff", 0.5),
        ],
    ),
    preset(
        K::Sampler,
        "Gated Stab",
        &[
            ("one_shot", 0.0),
            ("hold", 0.12),
            ("curve", 1.0),
            ("decay", 0.05),
            ("sustain", 0.0),
            ("release", 0.05),
            ("lfo_pan", 0.6),
            ("lfo_sync", 5.0),
            ("lfo_shape", 3.0),
        ],
    ),
];

/// The factory presets of one plugin kind.
pub fn of(kind: PluginKind) -> impl Iterator<Item = &'static Preset> {
    FACTORY.iter().filter(move |p| p.kind == kind)
}

/// The Parametric EQ's summed response at `sample_rate`: gain in dB by frequency, for drawing
/// its curve. It is here because presets are where the UI already meets plugin maths.
pub fn eq_response(plugin: &Plugin, sample_rate: f32) -> impl Fn(f32) -> f32 {
    let bands: [Biquad; peq::BANDS] = std::array::from_fn(|n| {
        let mut band = Biquad::default();
        band.set(BiquadKind::eq_band(n, peq::BANDS), plugin.get(peq::FREQ + n), plugin.get(peq::Q + n), plugin.get(peq::GAIN + n), sample_rate);
        band
    });
    move |hz| bands.iter().map(|b| b.magnitude_db(hz, sample_rate)).sum()
}

/// The optional `kind` parameter.
fn kind_param(p: &Value) -> Result<Option<PluginKind>> {
    text(p, "kind").map(|id| PluginKind::from_id(id).ok_or_else(|| Error::BadParam(format!("unknown plugin kind '{id}'")))).transpose()
}

fn list(s: &mut Session, p: &Value) -> Result<Value> {
    let kind = kind_param(p)?;
    let wanted = |k: PluginKind| kind.is_none_or(|kind| kind == k);
    let entry = |kind: PluginKind, name: &str, user: bool| json!({"kind": kind.id(), "name": name, "user": user});
    let factory = FACTORY.iter().filter(|pr| wanted(pr.kind)).map(|pr| entry(pr.kind, pr.name, false));
    Ok(factory.chain(userpresets::all(s.grants()).iter().filter(|(kind, _)| wanted(*kind)).map(|(kind, name)| entry(*kind, name, true))).collect())
}

/// Resets the plugin to its defaults (keeping the files it plays), then applies the preset: the
/// factory one of that name, else the user's. The files the user's reads are held to `grants`.
pub(crate) fn load(plugin: &mut Plugin, name: &str, grants: Option<&Roots>) -> Result<()> {
    let Some(preset) = of(plugin.kind).find(|pr| pr.name.eq_ignore_ascii_case(name)) else { return userpresets::load(plugin, name, grants) };
    plugin.reset();
    for (id, value) in preset.params {
        plugin.set_by_id(id, *value);
    }
    Ok(())
}

fn apply(s: &mut Session, p: &Value) -> Result<Value> {
    let name = text(p, "name").ok_or_else(|| Error::BadParam("'name' is required".into()))?;
    // Several plugins share preset names: with a kind, a target of another kind is refused.
    // A kind that is given but not text (null too) must not quietly drop that check.
    if p.get("kind").is_some_and(|k| !k.is_string()) {
        return Err(Error::BadParam("'kind' must be a plugin id".into()));
    }
    let kind = kind_param(p)?;
    let grants = s.grants().cloned();
    let checked = |plugin: &mut Plugin, what: String| match kind {
        Some(kind) if kind != plugin.kind => Err(Error::BadParam(format!("{what} is not {}", kind.label()))),
        _ => load(plugin, name, grants.as_ref()),
    };
    if p.get("slot").is_some() {
        let (insert, slot) = (index(p, "insert", s.insert)?, index(p, "slot", 0)?);
        let fx =
            s.edit().mixer.get_mut(insert).ok_or_else(|| missing("mixer track", insert))?.effects.get_mut(slot).ok_or_else(|| missing("effect slot", slot))?;
        checked(&mut fx.plugin, format!("effect slot {slot} of mixer track {insert}"))?;
    } else {
        let channel = index(p, "channel", s.channel)?;
        checked(&mut s.edit().channels.get_mut(channel).ok_or_else(|| missing("channel", channel))?.plugin, format!("channel {channel}"))?;
    }
    // One of the user's may name a sample the bank does not hold yet.
    Ok(json!({"warnings": s.load_samples()}))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_factory_preset_names_real_parameters_in_range() {
        for pr in FACTORY {
            assert!(!pr.name.is_empty());
            for (id, value) in pr.params {
                let d = pr.kind.params().iter().find(|d| d.id == *id).unwrap_or_else(|| panic!("{} / {}: no parameter '{id}'", pr.kind.label(), pr.name));
                assert!(*value >= d.min && *value <= d.max, "{} / {}: {id} = {value} is outside {}..{}", pr.kind.label(), pr.name, d.min, d.max);
            }
        }
        let mut seen: Vec<_> = FACTORY.iter().map(|p| (p.kind.id(), p.name)).collect();
        seen.sort_unstable();
        let n = seen.len();
        seen.dedup();
        assert_eq!(seen.len(), n, "preset names are unique per plugin");
    }

    #[test]
    fn eq_response_is_the_sum_of_the_bands() {
        let mut eq = Plugin::new(PluginKind::ParametricEq);
        assert!([20.0, 1000.0, 20000.0].into_iter().all(|hz| eq_response(&eq, 48000.0)(hz).abs() < 1e-3), "flat by default");
        load(&mut eq, "Smile", None).unwrap();
        let curve = eq_response(&eq, 48000.0);
        assert!((curve(700.0) + 4.0).abs() < 0.5 && curve(25.0) > 3.0 && curve(19000.0) > 3.0, "{} {} {}", curve(25.0), curve(700.0), curve(19000.0));
    }

    #[test]
    fn presets_apply_to_channels_and_effects() {
        let mut s = Session::default();
        s.execute("preset.apply", &json!({"channel": 0, "name": "open hat"})).unwrap();
        assert_eq!(s.project.channels[0].plugin.get(0), 4.0);
        s.execute("channel.param", &json!({"param": "tune", "value": 9})).unwrap();
        s.execute("preset.apply", &json!({"name": "Snare"})).unwrap();
        assert_eq!(s.project.channels[0].plugin.get(1), 0.0, "a preset starts from the defaults");
        s.execute("mixer.addEffect", &json!({"insert": 2, "kind": "delay"})).unwrap();
        s.execute("preset.apply", &json!({"insert": 2, "slot": 0, "name": "Slapback"})).unwrap();
        assert_eq!(s.project.mixer[2].effects[0].plugin.get(0), 0.25);
        let listed = s.execute("preset.list", &json!({"kind": "fm"})).unwrap();
        assert_eq!(listed.as_array().unwrap().len(), of(PluginKind::Fm).count());
        for bad in [json!({"name": "Hall"}), json!({"insert": 2, "slot": 3, "name": "Slapback"}), json!({}), json!({"channel": 99, "name": "Snare"})] {
            assert!(s.execute("preset.apply", &bad).is_err(), "{bad}");
        }
        assert!(s.execute("preset.list", &json!({"kind": "nope"})).is_err());
    }

    #[test]
    fn a_preset_of_another_plugin_with_the_same_name_is_refused() {
        let mut s = Session::default();
        let channel = s.execute("channel.add", &json!({"kind": "additive"})).unwrap()["channel"].as_u64().unwrap();
        s.execute("mixer.addEffect", &json!({"insert": 1, "kind": "multiband"})).unwrap();
        let before = s.project.clone();
        let refused = s.execute("preset.apply", &json!({"channel": channel, "kind": "fm", "name": "Bell"}));
        assert!(matches!(&refused, Err(Error::BadParam(m)) if m.contains("FM")), "{refused:?}");
        assert!(s.execute("preset.apply", &json!({"insert": 1, "slot": 0, "kind": "limiter", "name": "Loud"})).is_err());
        for kind in [json!("nope"), json!(null), json!(3), json!(true), json!(["fm"]), json!({"id": "fm"})] {
            let refused = s.execute("preset.apply", &json!({"channel": channel, "kind": kind, "name": "Bell"}));
            assert!(matches!(refused, Err(Error::BadParam(_))), "{kind}: {refused:?}");
        }
        assert_eq!(*s.project, *before, "nothing loaded");
        // The right kind loads its own preset.
        s.execute("preset.apply", &json!({"channel": channel, "kind": "additive", "name": "Bell"})).unwrap();
        s.execute("preset.apply", &json!({"insert": 1, "slot": 0, "kind": "multiband", "name": "Loud"})).unwrap();
        let preset = |kind, name| {
            let mut plugin = Plugin::new(kind);
            load(&mut plugin, name, None).map(|()| plugin)
        };
        assert_eq!(s.project.channels[channel as usize].plugin, preset(PluginKind::Additive, "Bell").unwrap());
        assert_eq!(s.project.mixer[1].effects[0].plugin, preset(PluginKind::Multiband, "Loud").unwrap());
        // Without a kind, the name is looked up in whatever plugin is there, as before.
        s.execute("channel.param", &json!({"channel": channel, "param": 0, "value": 0})).unwrap();
        assert_ne!(s.project.channels[channel as usize].plugin, preset(PluginKind::Additive, "Bell").unwrap());
        s.execute("preset.apply", &json!({"channel": channel, "name": "Bell"})).unwrap();
        assert_eq!(s.project.channels[channel as usize].plugin, preset(PluginKind::Additive, "Bell").unwrap());
    }

    #[test]
    fn a_piano_is_added_edited_automated_and_kept_like_any_instrument() {
        use loopcraft_project::piano;
        let run = |s: &mut Session, id: &str, p: Value| s.execute(id, &p).unwrap_or_else(|e| panic!("{id} {p}: {e}"));
        let mut s = Session::default();
        let channel = run(&mut s, "channel.add", json!({"kind": "piano"}))["channel"].as_u64().unwrap() as usize;
        let piano = |s: &Session| s.project.channels[channel].plugin.clone();
        assert_eq!(piano(&s), Plugin::new(PluginKind::Piano));
        // Its knobs are the standard parameters: set by id, clamped to their range, one undo step each.
        run(&mut s, "channel.param", json!({"channel": channel, "param": "tone", "value": 0.9}));
        run(&mut s, "channel.param", json!({"channel": channel, "param": "release", "value": 99}));
        assert_eq!((piano(&s).get(piano::TONE), piano(&s).get(piano::RELEASE)), (0.9, 4.0));
        run(&mut s, "edit.undo", json!({}));
        assert_eq!((piano(&s).get(piano::TONE), piano(&s).get(piano::RELEASE)), (0.9, 0.3));
        let id = s.project.channels[channel].id;
        run(&mut s, "automation.add", json!({"target": {"type": "channel-param", "channel": id, "param": piano::DECAY}, "points": [[0, 0.0], [384, 1.0]]}));
        // Its factory presets, and a file that keeps all of it.
        assert_eq!(run(&mut s, "preset.list", json!({"kind": "piano"})).as_array().unwrap().len(), of(PluginKind::Piano).count());
        run(&mut s, "preset.apply", json!({"channel": channel, "name": "Soft Felt"}));
        assert_eq!((piano(&s).get(piano::TONE), piano(&s).get(piano::DECAY)), (0.15, 6.0));
        let path = std::env::temp_dir().join(format!("loopcraft-piano-{}.loopproj", std::process::id()));
        run(&mut s, "file.save", json!({"path": path.to_str().unwrap()}));
        let saved = s.project.clone();
        run(&mut s, "file.new", json!({}));
        run(&mut s, "file.open", json!({"path": path.to_str().unwrap()}));
        std::fs::remove_file(&path).unwrap();
        assert_eq!(*s.project, *saved);
        assert_eq!(s.project.channels[channel].plugin.kind, PluginKind::Piano);
    }
}
