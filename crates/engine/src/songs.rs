//! The demo songs: First Light ([`crate::demo`]) and three more that show what came after it (the
//! drum machine and the bass line synth, sidechain and the volume shaper, swing and the lo-fi
//! effect, an odd metre, arpeggiated layers, automation curves and LFOs). Like First Light they
//! are built in code from the synthesised instruments alone (no samples), are original work
//! under the project licence, and stay in key and on the grid.

use loopcraft_project::{
    AudioProps, AutoPoint, AutomationClip, Channel, Clip, ClipSource, CurveMode, EffectSlot, Lfo, LfoShape, Note, Pattern, PluginKind, Project, Rgb, Send,
    Target,
};
use serde_json::{Value, json};

use crate::commands::{Command, cmd, no_history, text};
use crate::demo::{self, BLUE, GREEN, ORANGE, PURPLE, RED, TEAL, effect, hits, note};
use crate::{Error, Result, Session};

/// A built-in song: `id` is what the command line takes, `title` what the menu shows.
pub struct Demo {
    pub id: &'static str,
    pub title: &'static str,
    /// What it is, in a line.
    pub about: &'static str,
    pub build: fn() -> Project,
    /// The channel and the mixer track that are selected as it opens.
    focus: (usize, usize),
}

/// The first is what `file.openDemo` opens when no name is given.
pub const DEMOS: &[Demo] = &[
    Demo { id: "first-light", title: "First Light", about: "Step drums, a bass, chords, a lead and an arpeggio", build: demo::project, focus: (5, 6) },
    Demo { id: "after-hours", title: "After Hours", about: "House in C minor: a sidechained bass line and a pumping pad", build: after_hours, focus: (2, 3) },
    Demo { id: "rainy-window", title: "Rainy Window", about: "A swung lo-fi beat: worn keys, strings and vinyl hiss", build: rainy_window, focus: (1, 2) },
    Demo { id: "tide-pools", title: "Tide Pools", about: "Ambient in 6/8: wavetable pads, arpeggiated mallets, a hall", build: tide_pools, focus: (1, 2) },
];

pub const COMMANDS: &[Command] = &[
    no_history(cmd("file.demos", "List demo songs", "", "", "", |_, _| Ok(json!(DEMOS.iter().map(|d| d.title).collect::<Vec<_>>())))),
    no_history(cmd("file.openDemo.afterHours", "Open demo song: After Hours", "File/Demo songs/After Hours", "", "", |s, _| {
        open(s, &json!({"name": "after-hours"}))
    })),
    no_history(cmd("file.openDemo.rainyWindow", "Open demo song: Rainy Window", "File/Demo songs/Rainy Window", "", "", |s, _| {
        open(s, &json!({"name": "rainy-window"}))
    })),
    no_history(cmd("file.openDemo.tidePools", "Open demo song: Tide Pools", "File/Demo songs/Tide Pools", "", "", |s, _| {
        open(s, &json!({"name": "tide-pools"}))
    })),
];

/// The demo song of that id or title, whatever the case.
pub fn find(name: &str) -> Option<&'static Demo> {
    DEMOS.iter().find(|d| d.id.eq_ignore_ascii_case(name) || d.title.eq_ignore_ascii_case(name))
}

/// `file.openDemo`: the song `name` names, First Light without one.
pub(crate) fn open(s: &mut Session, p: &Value) -> Result<Value> {
    let name = text(p, "name");
    let demo = name.map_or(DEMOS.first(), find).ok_or_else(|| {
        Error::NotFound(format!("demo song '{}' (there are: {})", name.unwrap_or_default(), DEMOS.iter().map(|d| d.title).collect::<Vec<_>>().join(", ")))
    })?;
    s.replace_project((demo.build)(), None)?;
    s.song_mode = true;
    (s.channel, s.insert) = demo.focus;
    Ok(Value::Null)
}

// ---- what the songs and the starter templates are built with ----

const GOLD: Rgb = [196, 164, 84];
pub(crate) const GREY: Rgb = [120, 130, 140];

pub(crate) fn channel(name: &str, color: Rgb, kind: PluginKind, insert: usize, volume: f32, params: &[(&str, f32)]) -> Channel {
    Channel { name: name.into(), color, plugin: effect(kind, params).plugin, insert, volume, ..Channel::default() }
}

/// `channel` with these note settings (`arp`, `echoes`…).
fn with(mut channel: Channel, settings: &[(&str, f32)]) -> Channel {
    for (id, value) in settings {
        channel.settings.set(id, *value);
    }
    channel
}

/// Notes from (step, steps long, key, velocity).
fn keys(notes: &[(u32, u32, u8, f32)]) -> Vec<Note> {
    notes.iter().map(|&(step, len, key, vel)| note(step, len, key, vel)).collect()
}

pub(crate) fn pattern(name: &str, color: Rgb, notes: Vec<(u32, Vec<Note>)>) -> Pattern {
    Pattern { name: name.into(), color, notes: notes.into_iter().collect(), bars: 0 }
}

/// Names and colours the first playlist tracks.
pub(crate) fn name_tracks(p: &mut Project, tracks: &[(&str, Rgb)]) {
    for (track, (name, color)) in p.tracks.iter_mut().zip(tracks) {
        (track.name, track.color) = ((*name).into(), *color);
    }
}

/// Sets up a mixer track: its name, colour, effects and (destination, level) sends.
pub(crate) fn strip(p: &mut Project, insert: usize, name: &str, color: Rgb, effects: Vec<EffectSlot>, sends: &[(usize, f32)]) {
    let Some(ins) = p.mixer.get_mut(insert) else { return };
    (ins.name, ins.color, ins.effects) = (name.into(), color, effects);
    ins.sends = sends.iter().map(|&(to, level)| Send { to, level, sidechain: false }).collect();
}

/// Sets the faders of the mixer tracks from the first after the master on.
fn faders(p: &mut Project, volumes: &[f32]) {
    for (ins, volume) in p.mixer.iter_mut().skip(1).zip(volumes) {
        ins.volume = *volume;
    }
}

fn place(p: &mut Project, track: usize, source: ClipSource, bar: u32, bars: u32) {
    let ticks = p.bar_ticks();
    let audio = AudioProps { automation_trimmed: matches!(source, ClipSource::Automation { .. }).then_some(false), ..Default::default() };
    p.clips.push(Clip { track, start: bar * ticks, len: bars * ticks, offset: 0, source, muted: false, group: 0, audio });
}

/// Places pattern `index` on `track` at each of `bars`, `len` bars long.
fn play(p: &mut Project, track: usize, index: usize, bars: impl IntoIterator<Item = u32>, len: u32) {
    for bar in bars {
        place(p, track, ClipSource::Pattern { index }, bar, len);
    }
}

/// Adds an automation clip of (bar, level, shape of the stretch after it) points, over the whole song.
fn automate(p: &mut Project, track: usize, name: &str, target: Target, points: &[(u32, f32, CurveMode)], lfo: Lfo) {
    let (ticks, bars) = (p.bar_ticks(), p.song_len() / p.bar_ticks());
    let points = points.iter().map(|&(bar, value, mode)| AutoPoint { mode, ..AutoPoint::at(bar * ticks, value) }).collect();
    let index = p.automation.len();
    p.automation.push(AutomationClip { name: name.into(), target, points, lfo, ..AutomationClip::default() });
    place(p, track, ClipSource::Automation { index }, 0, bars);
}

/// The cutoff of the filter in the first slot of `insert`.
fn cutoff(insert: usize) -> Target {
    Target::EffectParam { insert, slot: 0, param: PluginKind::Filter.param_index("cutoff").unwrap_or(1) }
}

/// A send bus: everything that arrives is wet.
fn reverb_bus(size: f32) -> Vec<EffectSlot> {
    vec![effect(PluginKind::Reverb, &[("size", size), ("damp", 0.5), ("wet", 1.0), ("dry", 0.0)]), effect(PluginKind::Eq, &[("low", -10.0)])]
}

// ---- After Hours: house, C minor, 124 BPM, 24 bars ----

/// Cm – A♭ – E♭ – B♭, one chord per bar: (bass root, pad voicing).
const HOUSE: [(u8, [u8; 3]); 4] = [(36, [55, 60, 63]), (32, [56, 60, 63]), (39, [55, 58, 63]), (34, [53, 58, 62])];

/// Four on the floor: the drum machine, the bass line synth with slides and accents ducked by the
/// kick through a sidechained compressor, a pad pumping through the volume shaper behind a filter
/// that an automation clip opens into the drop, and stabs with channel echoes.
pub fn after_hours() -> Project {
    let mut p = Project { title: "After Hours".into(), tempo: 124.0, channels: Vec::new(), patterns: Vec::new(), ..Project::default() };
    for c in [
        channel("Kick", RED, PluginKind::DrumSynth, 1, 0.62, &[("kind", 0.0), ("decay", 0.8), ("tone", 0.4)]),
        channel("Drums", ORANGE, PluginKind::DrumMachine, 2, 0.42, &[("hat_decay", 0.7), ("snare_snap", 0.6)]),
        channel(
            "Bass",
            BLUE,
            PluginKind::BassLine,
            3,
            0.4,
            &[("cutoff", 0.3), ("resonance", 0.55), ("env_mod", 0.55), ("decay", 0.25), ("accent", 0.7), ("drive", 0.25)],
        ),
        channel("Pad", PURPLE, PluginKind::SuperSaw, 4, 0.36, &[("detune", 0.4), ("cutoff", 0.7), ("attack", 0.08), ("sustain", 0.85), ("release", 0.4)]),
        with(
            channel("Stab", TEAL, PluginKind::Fm, 5, 0.5, &[("ratio", 1.0), ("amount", 1.8), ("decay", 0.18), ("sustain", 0.0), ("release", 0.12)]),
            // Three echoes, three steps apart, from side to side.
            &[("echoes", 3.0), ("echo_time", 7.0), ("echo_feedback", 0.5), ("echo_pan", 0.7)],
        ),
        channel(
            "Lead",
            GREEN,
            PluginKind::TripleOsc,
            6,
            0.8,
            &[
                ("osc2_wave", 3.0),
                ("osc2_fine", 7.0),
                ("osc2_level", 0.4),
                ("cutoff", 0.65),
                ("resonance", 0.2),
                ("decay", 0.25),
                ("sustain", 0.25),
                ("release", 0.2),
            ],
        ),
    ] {
        p.add_channel(c);
    }
    let ids: Vec<u32> = p.channels.iter().map(|c| c.id).collect();
    let [kick, drums, bass, pad, stab, lead] = ids[..] else { return p };

    // The drum machine's pieces: closed hat 62, open hat 63 (cut by the closed one), clap 64, snare 61, cymbal 70.
    let hats: Vec<Note> = (0..8).map(|i| if i % 2 == 0 { note(i * 2, 1, 62, 0.3) } else { note(i * 2, 1, 63, 0.6) }).collect();
    let claps = keys(&[(4, 1, 64, 0.75), (12, 1, 64, 0.75)]);
    let roll = keys(&[(8, 1, 61, 0.45), (10, 1, 61, 0.55), (12, 1, 61, 0.65), (13, 1, 61, 0.7), (14, 1, 61, 0.8), (15, 1, 61, 0.9)]);
    let bars = || HOUSE.iter().zip((0u32..).map(|bar| bar * 16));
    p.patterns = vec![
        pattern("Kick", RED, vec![(kick, hits(&[0, 4, 8, 12], 0.9))]),
        pattern("Hats", ORANGE, vec![(drums, hats.clone())]),
        pattern("Beat", ORANGE, vec![(drums, [hats.clone(), claps].concat())]),
        pattern("Fill", ORANGE, vec![(drums, [hats, roll].concat())]),
        pattern("Crash", GOLD, vec![(drums, keys(&[(0, 4, 70, 0.6)]))]),
        pattern(
            "Bass",
            BLUE,
            vec![(
                bass,
                bars()
                    .flat_map(|(&(root, _), at)| {
                        [
                            note(at + 2, 2, root, 0.75),
                            note(at + 6, 1, root, 0.7),
                            // Struck harder than 0.8: an accent.
                            note(at + 7, 1, root + 12, 0.9),
                            note(at + 10, 4, root, 0.75),
                            // Glides the held root up to the fifth.
                            Note { slide: true, ..note(at + 12, 2, root + 7, 0.75) },
                            note(at + 14, 2, root, 0.9),
                        ]
                    })
                    .collect(),
            )],
        ),
        pattern("Pad", PURPLE, vec![(pad, bars().flat_map(|(&(_, tones), at)| tones.map(|k| note(at, 16, k, 0.7))).collect())]),
        pattern(
            "Stab",
            TEAL,
            vec![(stab, bars().flat_map(|(&(_, tones), at)| [3, 10].into_iter().flat_map(move |s| tones.map(|k| note(at + s, 1, k + 12, 0.7)))).collect())],
        ),
        pattern(
            "Lead",
            GREEN,
            vec![(
                lead,
                keys(&[
                    (0, 3, 79, 0.8),
                    (3, 3, 75, 0.7),
                    (6, 6, 72, 0.75),
                    (12, 4, 75, 0.7),
                    (16, 3, 75, 0.8),
                    (19, 3, 72, 0.7),
                    (22, 6, 68, 0.75),
                    (28, 4, 72, 0.7),
                    (32, 3, 79, 0.8),
                    (35, 3, 82, 0.75),
                    (38, 6, 79, 0.75),
                    (44, 4, 75, 0.7),
                    (48, 3, 77, 0.8),
                    (51, 3, 74, 0.7),
                    (54, 10, 70, 0.75),
                ]),
            )],
        ),
    ];

    name_tracks(
        &mut p,
        &[("Kick", RED), ("Drums", ORANGE), ("Crash", GOLD), ("Bass", BLUE), ("Pad", PURPLE), ("Stab", TEAL), ("Lead", GREEN), ("Pad filter", GOLD)],
    );
    // Intro (1–4), groove (5–8), build without the kick (9–12), drop (13–20), outro (21–24).
    play(&mut p, 0, 0, (0..8).chain(12..24), 1);
    for bar in 0..24 {
        let index = match bar {
            11 | 19 => 3,
            4..=7 | 12..=18 => 2,
            _ => 1,
        };
        play(&mut p, 1, index, [bar], 1);
    }
    play(&mut p, 2, 4, [12, 16], 1);
    play(&mut p, 3, 5, [4, 12, 16], 4);
    play(&mut p, 4, 6, [0, 4, 8, 12, 16, 20], 4);
    play(&mut p, 5, 7, [8, 12, 16], 4);
    play(&mut p, 6, 8, [16, 20], 4);

    strip(&mut p, 1, "Kick", RED, Vec::new(), &[]);
    strip(&mut p, 2, "Drums", ORANGE, vec![effect(PluginKind::Eq, &[("low", -6.0), ("high", 2.0)])], &[(7, 0.15)]);
    strip(
        &mut p,
        3,
        "Bass",
        BLUE,
        vec![
            // Keyed by the kick: see the sidechain send below.
            effect(PluginKind::Compressor, &[("threshold", -20.0), ("ratio", 4.0), ("attack", 2.0), ("release", 120.0), ("detector", 1.0)]),
            effect(PluginKind::Distortion, &[("drive", 0.15), ("level", 0.85)]),
        ],
        &[],
    );
    strip(
        &mut p,
        4,
        "Pad",
        PURPLE,
        vec![
            effect(PluginKind::Filter, &[("cutoff", 0.3), ("resonance", 0.2)]),
            // A duck on every beat: the pump of a sidechain without one.
            effect(PluginKind::VolumeShaper, &[("shape", 0.0), ("length", 0.0), ("depth", 0.7)]),
            effect(PluginKind::Eq, &[("low", -8.0)]),
        ],
        &[(7, 0.35)],
    );
    strip(&mut p, 5, "Stab", TEAL, vec![effect(PluginKind::Eq, &[("low", -6.0)]), effect(PluginKind::Chorus, &[("mix", 0.3)])], &[(7, 0.3)]);
    strip(&mut p, 6, "Lead", GREEN, vec![effect(PluginKind::Delay, &[("time", 0.75), ("feedback", 0.35), ("wet", 0.25)])], &[(7, 0.25)]);
    strip(&mut p, 7, "Reverb", GREY, reverb_bus(0.7), &[]);
    // Headroom: the mix stays under full scale before the maximizer brings it up.
    faders(&mut p, &[0.72; 6]);
    strip(&mut p, 0, "Master", GREY, vec![effect(PluginKind::Maximizer, &[("gain", 2.0), ("ceiling", -1.0)])], &[]);
    if let Some(kick) = p.mixer.get_mut(1) {
        kick.sends.push(Send { to: 3, level: 1.0, sidechain: true });
    }
    let opening = [
        (0, 0.3, CurveMode::Smooth),
        (8, 0.45, CurveMode::HalfSine),
        (12, 0.85, CurveMode::Single),
        (20, 0.85, CurveMode::Smooth),
        (24, 0.45, CurveMode::Single),
    ];
    automate(&mut p, 7, "Pad filter", cutoff(4), &opening, Lfo::default());
    p
}

// ---- Rainy Window: lo-fi beat, C major, 86 BPM with swing, 16 bars ----

/// Dm7 – G7 – Cmaj7 – Am7, one chord per bar: (bass root, keys voicing, the strings' two notes).
const LOFI: [(u8, [u8; 4], [u8; 2]); 4] =
    [(38, [57, 60, 62, 65], [65, 69]), (31, [55, 59, 62, 65], [65, 71]), (36, [55, 59, 60, 64], [64, 71]), (33, [55, 57, 60, 64], [64, 72])];

/// A swung beat: worn keys and drums through the lo-fi effect, a string ensemble, a soft additive
/// melody, vinyl noise from the noise generator, and a filter that an automation clip opens on
/// the drums after the intro.
pub fn rainy_window() -> Project {
    let mut p = Project { title: "Rainy Window".into(), tempo: 86.0, swing: 0.5, channels: Vec::new(), patterns: Vec::new(), ..Project::default() };
    for c in [
        channel("Drums", RED, PluginKind::DrumMachine, 1, 0.4, &[("kick_decay", 0.8), ("snare_tone", 0.4), ("hat_decay", 0.5), ("drive", 0.15)]),
        channel("Keys", PURPLE, PluginKind::Fm, 2, 0.28, &[("ratio", 1.0), ("amount", 1.2), ("decay", 0.9), ("sustain", 0.25), ("release", 0.35)]),
        channel("Strings", TEAL, PluginKind::Strings, 3, 0.3, &[("ensemble", 0.8), ("attack", 0.5), ("release", 1.0)]),
        channel(
            "Melody",
            GREEN,
            PluginKind::Additive,
            4,
            0.9,
            &[("harmonics", 6.0), ("brightness", 0.35), ("env_amount", 0.5), ("decay", 0.7), ("sustain", 0.15), ("release", 0.5)],
        ),
        channel(
            "Bass",
            BLUE,
            PluginKind::TripleOsc,
            5,
            1.0,
            &[
                ("osc1_wave", 0.0),
                ("osc2_wave", 1.0),
                ("osc2_fine", 0.0),
                ("osc2_level", 0.4),
                ("cutoff", 0.5),
                ("attack", 0.01),
                ("sustain", 0.7),
                ("release", 0.12),
            ],
        ),
        channel("Vinyl", GREY, PluginKind::ToneGen, 6, 0.3, &[("signal", 1.0), ("level", -30.0)]),
    ] {
        p.add_channel(c);
    }
    let ids: Vec<u32> = p.channels.iter().map(|c| c.id).collect();
    let [drums, piano, strings, melody, bass, vinyl] = ids[..] else { return p };

    // Kick 60, snare 61, closed hat 62. The odd steps (the late kick, the ghost hats) are the swung ones.
    let beat = [
        keys(&[(0, 1, 60, 0.9), (7, 1, 60, 0.6), (10, 1, 60, 0.8), (4, 1, 61, 0.8), (12, 1, 61, 0.8), (11, 1, 62, 0.25), (15, 1, 62, 0.25)]),
        (0..8).map(|i| note(i * 2, 1, 62, if i % 2 == 0 { 0.5 } else { 0.3 })).collect(),
    ]
    .concat();
    let bars = || LOFI.iter().zip((0u32..).map(|bar| bar * 16));
    p.patterns = vec![
        pattern("Beat", RED, vec![(drums, beat.clone())]),
        pattern("Beat fill", ORANGE, vec![(drums, [beat, keys(&[(14, 1, 61, 0.5), (15, 1, 61, 0.65)])].concat())]),
        pattern(
            "Keys",
            PURPLE,
            vec![(
                piano,
                bars()
                    .flat_map(|(&(_, tones, _), at)| {
                        [(0, 7, 0.65), (10, 5, 0.5)].into_iter().flat_map(move |(s, len, vel)| tones.map(|k| note(at + s, len, k, vel)))
                    })
                    .collect(),
            )],
        ),
        pattern("Strings", TEAL, vec![(strings, bars().flat_map(|(&(_, _, pair), at)| pair.map(|k| note(at, 15, k, 0.6))).collect())]),
        pattern(
            "Melody",
            GREEN,
            vec![(
                melody,
                keys(&[
                    (2, 2, 69, 0.7),
                    (4, 2, 72, 0.75),
                    (6, 4, 74, 0.8),
                    (12, 2, 72, 0.7),
                    (14, 2, 69, 0.65),
                    (18, 2, 67, 0.7),
                    (20, 2, 69, 0.7),
                    (22, 4, 71, 0.8),
                    (28, 4, 74, 0.75),
                    (32, 6, 76, 0.8),
                    (38, 2, 74, 0.7),
                    (40, 4, 72, 0.75),
                    (44, 4, 67, 0.7),
                    (50, 2, 69, 0.7),
                    (52, 2, 72, 0.75),
                    (54, 6, 76, 0.8),
                    (62, 2, 74, 0.7),
                ]),
            )],
        ),
        pattern(
            "Bass",
            BLUE,
            vec![(
                bass,
                bars().flat_map(|(&(root, _, _), at)| [(0, 6, 0.8), (7, 2, 0.65), (10, 4, 0.75)].map(|(s, len, vel)| note(at + s, len, root, vel))).collect(),
            )],
        ),
        pattern("Vinyl", GREY, vec![(vinyl, keys(&[(0, 64, 60, 0.6)]))]),
    ];

    name_tracks(&mut p, &[("Drums", RED), ("Keys", PURPLE), ("Strings", TEAL), ("Melody", GREEN), ("Bass", BLUE), ("Vinyl", GREY), ("Drum filter", GOLD)]);
    // Intro (1–4: keys, vinyl and muffled drums), A (5–8: bass and strings come in), B (9–16: the melody).
    for bar in 0..16 {
        play(&mut p, 0, if bar % 8 == 7 { 1 } else { 0 }, [bar], 1);
    }
    play(&mut p, 1, 2, [0, 4, 8, 12], 4);
    play(&mut p, 2, 3, [4, 8, 12], 4);
    play(&mut p, 3, 4, [8, 12], 4);
    play(&mut p, 4, 5, [4, 8, 12], 4);
    play(&mut p, 5, 6, [0, 4, 8, 12], 4);

    strip(
        &mut p,
        1,
        "Drums",
        RED,
        vec![
            effect(PluginKind::Filter, &[("cutoff", 0.3), ("resonance", 0.1)]),
            effect(PluginKind::Compressor, &[("threshold", -16.0), ("ratio", 3.0)]),
            effect(
                PluginKind::LoFi,
                &[("wow", 0.1), ("flutter", 0.1), ("saturation", 0.4), ("bandwidth", 9000.0), ("hiss", 0.0), ("crackle", 0.0), ("mix", 0.6)],
            ),
        ],
        &[],
    );
    strip(
        &mut p,
        2,
        "Keys",
        PURPLE,
        vec![
            effect(PluginKind::LoFi, &[("wow", 0.45), ("flutter", 0.25), ("bandwidth", 6000.0), ("hiss", 0.05), ("crackle", 0.0)]),
            effect(PluginKind::Tremolo, &[("rate", 4.0), ("depth", 0.25)]),
        ],
        &[(7, 0.3)],
    );
    strip(&mut p, 3, "Strings", TEAL, vec![effect(PluginKind::Eq, &[("low", -8.0), ("high", -3.0)])], &[(7, 0.4)]);
    strip(&mut p, 4, "Melody", GREEN, vec![effect(PluginKind::Delay, &[("time", 0.75), ("feedback", 0.3), ("wet", 0.25)])], &[(7, 0.3)]);
    strip(&mut p, 5, "Bass", BLUE, vec![effect(PluginKind::Eq, &[("high", -10.0)]), effect(PluginKind::Compressor, &[("makeup", 6.0)])], &[]);
    // The crackle of a worn record over the noise.
    let worn = [("wow", 0.0), ("flutter", 0.0), ("saturation", 0.0), ("bandwidth", 5000.0), ("hiss", 0.3), ("crackle", 0.6), ("age", 0.5)];
    strip(&mut p, 6, "Vinyl", GREY, vec![effect(PluginKind::LoFi, &worn)], &[]);
    strip(&mut p, 7, "Reverb", GREY, reverb_bus(0.55), &[]);
    faders(&mut p, &[0.58; 6]);
    strip(&mut p, 0, "Master", GREY, vec![effect(PluginKind::Eq, &[("high", -2.0)]), effect(PluginKind::Limiter, &[("gain", 2.0), ("ceiling", -1.0)])], &[]);
    let opening = [(0, 0.3, CurveMode::Hold), (3, 0.3, CurveMode::HalfSine), (4, 0.9, CurveMode::Single), (16, 0.9, CurveMode::Single)];
    automate(&mut p, 6, "Drum filter", cutoff(1), &opening, Lfo::default());
    p
}

// ---- Tide Pools: ambient, E minor, 6/8 at 100 BPM, 24 bars ----

/// Em – C – G – D, two bars each: (drone root, pad voicing, the chord the mallets arpeggiate).
const TIDE: [(u8, [u8; 4], [u8; 3]); 4] =
    [(40, [52, 59, 64, 67], [64, 67, 71]), (36, [48, 55, 64, 67], [60, 64, 67]), (43, [50, 59, 62, 67], [62, 67, 71]), (38, [50, 57, 62, 66], [62, 66, 69])];

/// Six eighths to the bar: a wavetable pad under a filter that an automation LFO sweeps, mallets
/// arpeggiated by their channel with additive bells layered under them (their own arpeggio, a
/// pan LFO), a glass melody, a convolution hall on a send, and a master fade drawn as a curve.
pub fn tide_pools() -> Project {
    let mut p =
        Project { title: "Tide Pools".into(), tempo: 100.0, beats_per_bar: 6, beat_unit: 8, channels: Vec::new(), patterns: Vec::new(), ..Project::default() };
    for c in [
        channel(
            "Pad",
            PURPLE,
            PluginKind::Wavetable,
            1,
            0.4,
            &[
                ("position", 0.35),
                ("lfo_rate", 0.2),
                ("lfo_depth", 0.3),
                ("unison", 2.0),
                ("detune", 0.3),
                ("spread", 0.8),
                ("cutoff", 0.6),
                ("attack", 0.8),
                ("decay", 1.0),
                ("sustain", 0.8),
                ("release", 1.5),
            ],
        ),
        // Up over two octaves, an eighth to a step: one pass of a triad fills the bar.
        with(
            channel("Mallets", TEAL, PluginKind::Fm, 2, 0.45, &[("amount", 0.8), ("decay", 0.6), ("sustain", 0.0), ("release", 0.5)]),
            &[("arp", 1.0), ("arp_range", 2.0), ("arp_rate", 6.0), ("arp_gate", 0.9)],
        ),
        // Layered under the mallets: the same chords up and down in quarters, an octave higher.
        with(
            channel(
                "Bells",
                GOLD,
                PluginKind::Additive,
                3,
                0.5,
                &[("harmonics", 8.0), ("brightness", 0.4), ("env_amount", 0.6), ("decay", 1.2), ("sustain", 0.0), ("release", 0.8)],
            ),
            &[("arp", 3.0), ("arp_rate", 8.0), ("coarse", 12.0)],
        ),
        channel(
            "Drone",
            BLUE,
            PluginKind::TripleOsc,
            4,
            1.0,
            &[
                ("osc1_wave", 0.0),
                ("osc2_wave", 1.0),
                ("osc2_fine", 0.0),
                ("osc2_level", 0.4),
                ("cutoff", 0.5),
                ("attack", 0.05),
                ("sustain", 0.8),
                ("release", 0.4),
            ],
        ),
        channel(
            "Glass",
            GREEN,
            PluginKind::Wavetable,
            5,
            1.0,
            &[
                ("table", 3.0),
                ("position", 0.3),
                ("lfo_depth", 0.15),
                ("unison", 1.0),
                ("cutoff", 0.7),
                ("attack", 0.15),
                ("decay", 0.6),
                ("sustain", 0.6),
                ("release", 0.9),
            ],
        ),
        channel("Pulse", RED, PluginKind::DrumSynth, 6, 0.5, &[("kind", 0.0), ("tune", -3.0), ("decay", 1.2), ("tone", 0.2)]),
        channel("Shaker", ORANGE, PluginKind::DrumSynth, 6, 0.2, &[("kind", 3.0), ("decay", 0.5), ("tone", 0.6)]),
    ] {
        p.add_channel(c);
    }
    let ids: Vec<u32> = p.channels.iter().map(|c| c.id).collect();
    let [pad, mallets, bells, drone, glass, pulse, shaker] = ids[..] else { return p };
    if let Some(mallets) = p.channels.get_mut(1) {
        mallets.settings.layer = vec![bells];
    }

    // A bar is twelve steps; every chord lasts two.
    let chords = || TIDE.iter().zip((0u32..).map(|chord| chord * 24));
    p.patterns = vec![
        pattern("Pad", PURPLE, vec![(pad, chords().flat_map(|(&(_, tones, _), at)| tones.map(|k| note(at, 23, k, 0.65))).collect())]),
        pattern("Mallets", TEAL, vec![(mallets, chords().flat_map(|(&(_, _, triad), at)| triad.map(|k| note(at, 24, k, 0.7))).collect())]),
        pattern("Drone", BLUE, vec![(drone, chords().flat_map(|(&(root, _, _), at)| [0, 12].map(|s| note(at + s, 11, root, 0.75))).collect())]),
        pattern(
            "Glass",
            GREEN,
            vec![(
                glass,
                keys(&[
                    (0, 6, 71, 0.7),
                    (6, 6, 76, 0.75),
                    (12, 6, 74, 0.7),
                    (18, 6, 71, 0.65),
                    (24, 6, 67, 0.7),
                    (30, 6, 76, 0.75),
                    (36, 8, 79, 0.8),
                    (44, 4, 76, 0.7),
                    (48, 6, 74, 0.7),
                    (54, 6, 71, 0.7),
                    (60, 6, 67, 0.65),
                    (66, 6, 71, 0.7),
                    (72, 6, 69, 0.7),
                    (78, 6, 74, 0.75),
                    (84, 12, 78, 0.8),
                ]),
            )],
        ),
        // The two beats of six-eight, and the eighths between them.
        pattern(
            "Pulse",
            RED,
            vec![
                (pulse, keys(&[(0, 1, 60, 0.8), (6, 1, 60, 0.45)])),
                (shaker, (0..6).map(|i| note(i * 2, 1, 60, if i % 3 == 0 { 0.6 } else { 0.3 })).collect()),
            ],
        ),
    ];

    name_tracks(
        &mut p,
        &[
            ("Pad", PURPLE),
            ("Mallets + Bells", TEAL),
            ("Drone", BLUE),
            ("Glass", GREEN),
            ("Pulse", RED),
            ("Pad filter LFO", GOLD),
            ("Bells pan LFO", GOLD),
            ("Master fade", GOLD),
        ],
    );
    // A (1–8: pad and mallets), B (9–16: drone, pulse and the melody), C (17–24: again, the pulse leaving two bars early).
    play(&mut p, 0, 0, [0, 8, 16], 8);
    play(&mut p, 1, 1, [0, 8, 16], 8);
    play(&mut p, 2, 2, [8, 16], 8);
    play(&mut p, 3, 3, [8, 16], 8);
    play(&mut p, 4, 4, 8..22, 1);

    let hall = [("impulse", 1.0), ("size", 0.7), ("decay", 3.0), ("pre_delay", 20.0), ("low_cut", 150.0), ("high_cut", 9000.0), ("mix", 1.0)];
    strip(
        &mut p,
        1,
        "Pad",
        PURPLE,
        vec![effect(PluginKind::Filter, &[("cutoff", 0.55), ("resonance", 0.15)]), effect(PluginKind::Chorus, &[("rate", 0.3), ("depth", 0.5), ("mix", 0.4)])],
        &[(7, 0.5)],
    );
    strip(&mut p, 2, "Mallets", TEAL, vec![effect(PluginKind::Delay, &[("time", 1.5), ("feedback", 0.4), ("wet", 0.3)])], &[(7, 0.4)]);
    strip(&mut p, 3, "Bells", GOLD, vec![effect(PluginKind::Eq, &[("low", -10.0)])], &[(7, 0.5)]);
    strip(&mut p, 4, "Drone", BLUE, vec![effect(PluginKind::Eq, &[("high", -8.0)])], &[]);
    strip(
        &mut p,
        5,
        "Glass",
        GREEN,
        vec![effect(PluginKind::Vibrato, &[("rate", 4.5), ("depth", 10.0)]), effect(PluginKind::Delay, &[("time", 1.5), ("feedback", 0.3), ("wet", 0.25)])],
        &[(7, 0.45)],
    );
    strip(&mut p, 6, "Pulse", RED, Vec::new(), &[(7, 0.2)]);
    // The two quiet voices are brought up on their faders.
    faders(&mut p, &[0.95, 0.95, 0.95, 0.85, 1.5, 0.85]);
    strip(&mut p, 7, "Hall", GREY, vec![effect(PluginKind::Convolution, &hall)], &[]);
    strip(&mut p, 0, "Master", GREY, vec![effect(PluginKind::Maximizer, &[("gain", 1.5), ("ceiling", -1.0)])], &[]);

    let flat = |level: f32| [(0, level, CurveMode::Single), (24, level, CurveMode::Single)];
    // A sweep every two bars (six quarter notes), and the bells from side to side once a bar.
    automate(&mut p, 5, "Pad filter LFO", cutoff(1), &flat(0.55), Lfo { on: true, beats: 6.0, depth: 0.4, ..Lfo::default() });
    automate(
        &mut p,
        6,
        "Bells pan LFO",
        Target::InsertPan { insert: 3 },
        &flat(0.5),
        Lfo { on: true, shape: LfoShape::Triangle, beats: 3.0, depth: 0.6, ..Lfo::default() },
    );
    // The fader's law: 0.8 of its travel is unity.
    let fade = [(0, 0.35, CurveMode::Smooth), (2, 0.8, CurveMode::Single), (22, 0.8, CurveMode::Smooth), (24, 0.35, CurveMode::Single)];
    automate(&mut p, 7, "Master fade", Target::InsertVolume { insert: 0 }, &fade, Lfo::default());
    p
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use loopcraft_audio::{PlayMode, SampleBank, render_offline};
    use loopcraft_dsp::AudioBuffer;
    use loopcraft_project::{PPQ, STEP};

    use super::*;

    const RATE: u32 = 22050;

    fn render(project: Project) -> AudioBuffer {
        render_offline(Arc::new(project), Arc::new(SampleBank::new()), RATE, PlayMode::Song, 1.0)
    }

    /// The level (RMS over both sides) of the 80 ms from `secs`.
    fn level(audio: &AudioBuffer, secs: f64) -> f32 {
        let (from, frames) = ((secs * f64::from(RATE)) as usize, RATE as usize * 80 / 1000);
        let squares: f32 = audio.channels.iter().flat_map(|side| side.iter().skip(from).take(frames)).map(|x| x * x).sum();
        (squares / (2 * frames) as f32).sqrt()
    }

    /// What every demo song is held to. `scale` is the pitch classes of its key; `beat` the bars
    /// its drums play in.
    fn check(id: &str, bars: u32, scale: [u8; 7], beat: std::ops::Range<u32>) {
        let demo = find(id).unwrap();
        let built = (demo.build)();
        assert!((16..=32).contains(&bars) && built.song_len() == bars * built.bar_ticks(), "{} ticks", built.song_len());

        // Nothing to repair, and it opens by title and by id as it was built.
        let mut repaired = built.clone();
        assert_eq!((repaired.sanitise(), &repaired), (Vec::new(), &built));
        let mut s = Session::default();
        for name in [demo.title.to_string(), id.to_uppercase()] {
            s.execute("file.new", &json!({})).unwrap();
            s.execute("file.openDemo", &json!({"name": name})).unwrap();
            assert!(*s.project == built && s.song_mode && (s.channel, s.insert) == demo.focus);
        }
        assert!(built.channels.get(demo.focus.0).is_some_and(|c| c.insert == demo.focus.1), "the focus is a channel and its own mixer track");

        // Every channel plays into a mixer track that is there and named, every send arrives, there
        // is a ceiling on the master, every automation clip drives something, and every pattern,
        // channel and automation clip is used.
        assert!(built.channels.iter().all(|c| built.mixer.get(c.insert).is_some_and(|i| !i.name.is_empty())));
        assert!(built.mixer.iter().flat_map(|i| &i.sends).all(|send| send.to > 0 && send.to < built.mixer.len()));
        assert!(built.mixer[0].effects.iter().any(|fx| matches!(fx.plugin.kind, PluginKind::Limiter | PluginKind::Maximizer)));
        assert!(built.automation.iter().all(|clip| built.automation_scale(&clip.target).is_some() && clip.points.len() >= 2));
        let placed = |source: ClipSource| built.clips.iter().any(|clip| clip.source == source);
        assert!((0..built.patterns.len()).all(|index| placed(ClipSource::Pattern { index })));
        assert!((0..built.automation.len()).all(|index| placed(ClipSource::Automation { index })));
        assert!(built.clips.iter().filter(|c| matches!(c.source, ClipSource::Automation { .. })).all(|c| c.audio.automation_trimmed == Some(false)));
        let layered: Vec<u32> = built.channels.iter().flat_map(|c| c.settings.layer.clone()).collect();
        for c in &built.channels {
            assert!(
                layered.contains(&c.id) || built.patterns.iter().any(|p| p.notes.get(&c.id).is_some_and(|notes| !notes.is_empty())),
                "{} is silent",
                c.name
            );
        }

        // In key and on the grid: every note starts on a step and lasts whole steps, and what is
        // not a drum or noise plays the scale.
        for pattern in &built.patterns {
            for (id, n) in pattern.notes.iter().flat_map(|(id, notes)| notes.iter().map(move |n| (id, n))) {
                let channel = built.channels.iter().find(|c| c.id == *id).unwrap();
                assert!(n.start % STEP == 0 && n.len % STEP == 0 && n.len > 0 && (0.2..=1.0).contains(&n.vel), "{}: {n:?}", pattern.name);
                let pitched = !matches!(channel.plugin.kind, PluginKind::DrumSynth | PluginKind::DrumMachine | PluginKind::ToneGen);
                assert!(!pitched || scale.contains(&(n.key % 12)), "{} in {}: key {} is out of the scale", channel.name, pattern.name, n.key);
            }
        }

        // It comes back from a file as it was saved.
        let dir = std::env::temp_dir().join(format!("loopcraft-demo-{id}-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = s.execute("file.save", &json!({"path": dir.join(id).to_str().unwrap()})).unwrap()["path"].as_str().unwrap().to_string();
        s.execute("file.new", &json!({})).unwrap();
        assert_eq!(s.execute("file.open", &json!({"path": path})).unwrap()["warnings"], json!([]));
        assert_eq!(*s.project, built);
        std::fs::remove_dir_all(&dir).unwrap();

        // It renders to music: the right length, no sample that is no number, under full scale
        // with headroom, and a hit on every downbeat of the bars its drums play in.
        let audio = render(built.clone());
        let secs = f64::from(built.song_len()) / f64::from(PPQ) * 60.0 / f64::from(built.tempo);
        let length = audio.frames() as f64 / f64::from(RATE);
        assert!(length >= secs && length <= secs + 1.1, "{length} s for a song of {secs} s");
        assert!(audio.channels.iter().flatten().all(|x| x.is_finite()));
        let bar = secs / f64::from(bars);
        let (quietest, loudest) = beat.clone().map(|b| level(&audio, f64::from(b) * bar)).fold((f32::MAX, 0.0f32), |(lo, hi), x| (lo.min(x), hi.max(x)));
        // Without the master's effects the mix itself stays under full scale: nothing leans on the limiter.
        let mut bare = built;
        bare.mixer[0].effects.clear();
        let raw = render(bare).peak();
        println!("{id}: peak {:.3} ({:.1} dBFS), unmastered {raw:.3}, downbeats {quietest:.3}..{loudest:.3}", audio.peak(), 20.0 * audio.peak().log10());
        assert!(audio.peak() > 0.3 && audio.peak() <= 0.9, "peak {}", audio.peak());
        assert!(raw < 0.9, "the mix peaks at {raw} before the master's effects");
        assert!(quietest > 0.1, "a downbeat of bars {beat:?} is as quiet as {quietest}");
    }

    #[test]
    fn after_hours_is_sound_in_key_and_renders_music() {
        check("after-hours", 24, [0, 2, 3, 5, 7, 8, 10], 12..24);
    }

    #[test]
    fn rainy_window_is_sound_in_key_and_renders_music() {
        check("rainy-window", 16, [0, 2, 4, 5, 7, 9, 11], 0..16);
    }

    #[test]
    fn tide_pools_is_sound_in_key_and_renders_music() {
        check("tide-pools", 24, [0, 2, 4, 6, 7, 9, 11], 8..22);
    }

    /// A song just opened stands still and is silent: nothing (the Rainy Window's vinyl crackle
    /// included) sounds until it plays, and it falls silent again once stopped.
    #[test]
    fn a_demo_song_is_silent_until_it_plays_and_once_it_stops() {
        for demo in DEMOS {
            let mut r = loopcraft_audio::Renderer::new(Arc::new((demo.build)()), Arc::new(SampleBank::new()), RATE as f32);
            let mut block = vec![0.0f32; 1024];
            let mut peak = |r: &mut loopcraft_audio::Renderer, secs: u32| {
                (0..secs * RATE / 512).fold(0.0f32, |peak, _| {
                    r.render(&mut block);
                    block.iter().fold(peak, |peak, x| peak.max(x.abs()))
                })
            };
            assert_eq!(peak(&mut r, 2), 0.0, "{} sounds while it stands still", demo.title);
            r.play();
            assert!(peak(&mut r, 4) > 0.01, "{} plays", demo.title);
            r.stop();
            // The tails of the reverbs and delays die away; nothing goes on after them.
            peak(&mut r, 8);
            assert!(peak(&mut r, 1) < 1e-4, "{} sounds on once stopped", demo.title);
        }
    }

    #[test]
    fn demo_songs_are_listed_and_first_light_stays_the_default() {
        let mut s = Session::default();
        assert_eq!(s.execute("file.demos", &json!({})).unwrap(), json!(["First Light", "After Hours", "Rainy Window", "Tide Pools"]));
        s.execute("file.openDemo", &json!({})).unwrap();
        assert!(*s.project == demo::project() && (s.channel, s.insert) == (5, 6));
        s.execute("file.openDemo.tidePools", &json!({})).unwrap();
        assert_eq!((s.project.title.as_str(), s.project.beats_per_bar, s.project.beat_unit), ("Tide Pools", 6, 8));
        let unknown = s.execute("file.openDemo", &json!({"name": "nope"})).unwrap_err().to_string();
        assert!(unknown.contains("nope") && unknown.contains("Rainy Window") && s.project.title == "Tide Pools", "{unknown}");
        // Each has its place in the File menu, under a command of its own.
        for demo in DEMOS {
            assert_eq!(crate::COMMANDS.iter().filter(|c| c.menu == format!("File/Demo songs/{}", demo.title)).count(), 1, "{}", demo.title);
        }
    }
}
