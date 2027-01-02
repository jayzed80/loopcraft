//! The LoopCraft document: pure serde data, no behaviour beyond small queries. Time is in ticks
//! ([`PPQ`] per quarter note). Instruments and effects are [`Plugin`]s: a kind plus a flat list of
//! parameters described by a static table, so the UI, automation, the CLI and MCP can address
//! every knob of every plugin the same way.
#![deny(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::unimplemented, clippy::todo, clippy::unreachable)]

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

mod bars;
mod curve;
pub mod hosted;
mod newer;
pub mod perform;
mod plugins;
mod sanitise;
mod settings;
pub use bars::{Bars, Section};
pub use curve::{AutoPoint, AutomationClip, CurveMode, DEFAULT_STEPS, LFO_BEAT_RANGE, LFO_BEATS, LFO_HZ_RANGE, Lfo, LfoShape, MAX_STEPS, simplify};
pub use hosted::{Format, Hosted};
pub use plugins::{
    LEFT_OUT, ParamDesc, Plugin, PluginKind, additive, analyser, auto_pan, bass_line, convolution, drum, drum_machine, drum_pads, envelope_controller, formant,
    freq_shifter, granular, imager, lofi, loudness, maximizer, multiband, osc3, parametric_eq, peak_controller, piano, pitch_shifter, sampler, shaper, slicer,
    soundfont, strings, stutter, tone_gen, tuner, vocoder, wavetable,
};
pub use sanitise::{
    CLIP_GAIN_DB, MAX_ARRANGEMENTS, MAX_CHANNELS, MAX_EFFECTS, MAX_INSERTS, MAX_LINKS, MAX_PATH, MAX_POINTS, MAX_SURFACE, MAX_SURFACE_NAME, MAX_TICK,
    MAX_TRACKS, VERSION,
};
pub use settings::{ARPS, ChannelSettings, DIVISIONS, Setting, division};

/// Ticks per quarter note.
pub const PPQ: u32 = 96;
/// One step-sequencer step (a sixteenth note).
pub const STEP: u32 = PPQ / 4;
/// How many colour groups notes come in ([`Note::color`]).
pub const NOTE_COLORS: u8 = 16;
/// The key a step-sequencer step plays (C5 in LoopCraft's octave numbering, MIDI 60).
pub const ROOT_KEY: u8 = 60;
/// The tempo range in BPM: what the transport takes, and what a tempo automation curve spans.
pub const TEMPO_RANGE: (f32, f32) = (10.0, 522.0);
/// How far the master pitch goes either way, in cents: an octave.
pub const MASTER_PITCH: f32 = 1200.0;
pub type Tick = u32;
pub type Rgb = [u8; 3];

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Note {
    pub start: Tick,
    pub len: Tick,
    pub key: u8,
    /// 0..1
    pub vel: f32,
    /// -1..1
    pub pan: f32,
    /// Fine pitch in cents, -100..100.
    pub fine: f32,
    /// What the note adds to its instrument's filter cutoff, -1..1 of the knob's whole travel
    /// (0 leaves the knob as it is). An instrument without a filter ignores it.
    pub cutoff: f32,
    /// What the note adds to its instrument's filter resonance, -1..1 as `cutoff`.
    pub resonance: f32,
    /// How long the note takes to let go, -1..1: its instrument's release, `2^(2 × release)` times
    /// as long (a quarter to four times; 0 leaves it). An instrument without a release ignores it.
    /// Left out of the file at 0.
    #[serde(skip_serializing_if = "is_zero_f32")]
    pub release: f32,
    /// A muted note stays in the pattern but makes no sound.
    pub muted: bool,
    /// A slide note starts no sound of its own: it glides the notes its channel is holding to
    /// its key over its length.
    pub slide: bool,
    /// A portamento note starts at the pitch of the note its channel played before it and glides
    /// to its own key over the channel's porta time. Left out of the file when off.
    #[serde(skip_serializing_if = "is_false")]
    pub porta: bool,
    /// The note's colour group, 0 to [`NOTE_COLORS`] − 1: the piano roll tints the note by it and
    /// selects by it, so overlapping notes can be edited apart. Left out of the file at 0.
    #[serde(skip_serializing_if = "is_zero_u8")]
    pub color: u8,
}

impl Default for Note {
    fn default() -> Self {
        Note {
            start: 0,
            len: STEP,
            key: ROOT_KEY,
            vel: 0.78,
            pan: 0.0,
            fine: 0.0,
            cutoff: 0.0,
            resonance: 0.0,
            release: 0.0,
            muted: false,
            slide: false,
            porta: false,
            color: 0,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Channel {
    /// Stable id: patterns key their notes by it, so channels can be reordered and removed.
    pub id: u32,
    pub name: String,
    pub color: Rgb,
    pub plugin: Plugin,
    /// Linear gain, 0..1.
    pub volume: f32,
    pub pan: f32,
    /// Semitones.
    pub pitch: f32,
    pub muted: bool,
    pub solo: bool,
    /// Mixer insert this channel feeds (0 = master).
    pub insert: usize,
    /// What the channel does to its notes before its instrument plays them.
    pub settings: ChannelSettings,
    /// The rack group the channel is filed under; empty is unsorted.
    pub group: String,
    /// The MIDI keyboard the channel takes its notes from whichever row has focus; none follows the focus.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub input: Option<NoteInput>,
}

/// A MIDI input port, and one of its MIDI channels or all of them, that a rack channel receives notes from.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct NoteInput {
    /// The port's name, as the system lists it.
    pub port: String,
    /// The MIDI channel (0..=15) listened to; none listens to all of them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub channel: Option<u8>,
}

impl Project {
    /// Rack rows assigned to this MIDI input. An unmatched input follows the focused row.
    pub fn input_channels(&self, port: &str, channel: u8) -> Vec<usize> {
        self.channels
            .iter()
            .enumerate()
            .filter_map(|(row, ch)| ch.input.as_ref().filter(|i| i.port == port && i.channel.is_none_or(|m| m == channel)).map(|_| row))
            .collect()
    }
}

impl Default for Channel {
    fn default() -> Self {
        Channel {
            id: 0,
            name: "Sampler".into(),
            color: [92, 104, 114],
            plugin: Plugin::new(PluginKind::Sampler),
            volume: 0.78,
            pan: 0.0,
            pitch: 0.0,
            muted: false,
            solo: false,
            insert: 0,
            settings: ChannelSettings::default(),
            group: String::new(),
            input: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Pattern {
    pub name: String,
    pub color: Rgb,
    /// Notes per channel id.
    pub notes: BTreeMap<u32, Vec<Note>>,
    /// The length in bars the pattern is set to; 0 follows the notes (see [`Project::pattern_len`]).
    pub bars: u32,
}

impl Default for Pattern {
    fn default() -> Self {
        Pattern { name: "Pattern 1".into(), color: [72, 128, 150], notes: BTreeMap::new(), bars: 0 }
    }
}

impl Pattern {
    /// End of the last note.
    pub fn end(&self) -> Tick {
        self.notes.values().flatten().map(|n| n.start.saturating_add(n.len)).max().unwrap_or(0)
    }

    /// How far the notes need the pattern's loop to reach: to the end of the last one. On a row
    /// of steps (none longer than [`STEP`] and no two in one cell, as the channel rack sees them)
    /// a step counts to the end of the cell it starts in at most, so playing the last step of a bar
    /// late adds no bar. Melodic notes, such as a chord, count to their end.
    fn reach(&self) -> Tick {
        let row = |notes: &Vec<Note>| {
            let mut cells: Vec<Tick> = notes.iter().map(|n| n.start / STEP).collect();
            cells.sort_unstable();
            cells.dedup();
            let steps = cells.len() == notes.len() && notes.iter().all(|n| n.len <= STEP);
            notes
                .iter()
                .map(|n| {
                    let end = n.start.saturating_add(n.len);
                    if steps { end.min((n.start / STEP).saturating_add(1).saturating_mul(STEP)) } else { end }
                })
                .max()
                .unwrap_or(0)
        };
        self.notes.values().map(row).max().unwrap_or(0)
    }

    pub fn step_on(&self, channel: u32, step: u32) -> bool {
        self.notes.get(&channel).is_some_and(|ns| ns.iter().any(|n| n.start == step.saturating_mul(STEP)))
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "kebab-case")]
pub enum ClipSource {
    Pattern {
        index: usize,
    },
    /// An audio clip plays a Sampler channel's sample at its natural pitch.
    Audio {
        channel: u32,
    },
    /// Plays an automation clip: its curve drives its target while the clip lasts.
    Automation {
        index: usize,
    },
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Clip {
    pub track: usize,
    pub start: Tick,
    pub len: Tick,
    /// Where inside the source the clip starts (left-trimmed clips).
    #[serde(default)]
    pub offset: Tick,
    pub source: ClipSource,
    #[serde(default)]
    pub muted: bool,
    /// Clips that share a group (0 is none) are selected, moved, muted and deleted as one.
    #[serde(default)]
    pub group: u32,
    /// Playback properties stored with this placement.
    #[serde(flatten)]
    pub audio: AudioProps,
}

/// How the level of a fade moves from nothing to full.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum FadeCurve {
    /// A straight line: two clips of the same sound crossed over stay level.
    #[default]
    Linear,
    /// A quarter of a sine: two different sounds crossed over stay as loud.
    EqualPower,
    /// Slow at both ends, level like the straight line where two fades cross.
    SCurve,
}

impl FadeCurve {
    pub const ALL: [FadeCurve; 3] = [FadeCurve::Linear, FadeCurve::EqualPower, FadeCurve::SCurve];

    /// The level `x` (0..1) of the way into a fade in; a fade out is its mirror image.
    #[inline]
    pub fn level(self, x: f64) -> f64 {
        match self {
            FadeCurve::Linear => x,
            _ if x >= 1.0 => 1.0,
            FadeCurve::EqualPower => (x * std::f64::consts::FRAC_PI_2).sin(),
            FadeCurve::SCurve => x * x * (3.0 - 2.0 * x),
        }
    }
}

/// The range of an audio clip's own stretch, as a factor of its length.
pub const CLIP_STRETCH: (f32, f32) = (0.25, 4.0);
/// The semitones an audio clip's own pitch goes either way, and the cents of its fine pitch.
pub const CLIP_TRANSPOSE: f32 = 24.0;
pub const CLIP_FINE: f32 = 100.0;

/// The surrounding placement of a marker-cut part, for its fades and tempo-warped sample.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct MarkerSlice {
    pub before: Tick,
    pub after: Tick,
    pub original_offset: Tick,
    /// Ticks trimmed from the current warp when a slip gave it different bounds from the fades.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub warp_trims: Option<(Tick, Tick)>,
    /// Source offset assigned to this part when cut, before any slip edit.
    pub cut_offset: Option<Tick>,
    /// The fades the cut left the part: while they stand, they run on through the cut.
    pub fade_in: SliceFade,
    pub fade_out: SliceFade,
}

/// A fade a part was cut from: it plays on through the part while the part keeps the fade the cut left it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct SliceFade {
    /// The part's own fade when cut.
    pub kept: Tick,
    /// The whole fade, from where it starts (or, for a fade out, ends) beyond the part.
    pub len: Tick,
    /// The ticks of it that lie beyond the part's edge.
    pub trimmed: Tick,
    /// It started on a voice that waited out the sampler's envelope delay.
    pub delayed: bool,
}

impl SliceFade {
    /// Whether a part whose own fade is `fade` still plays this one.
    pub fn inherited(self, fade: Tick) -> bool {
        self.len > 0 && fade == self.kept
    }

    /// What is left of it once `by` more ticks are cut off a part that played `fade` (on a voice
    /// that waited out the delay if `delayed`), leaving that part a fade of `kept`.
    fn trimmed(self, fade: Tick, by: Tick, kept: Tick, delayed: bool) -> Self {
        let whole = if self.inherited(fade) { self } else { SliceFade { len: fade, trimmed: 0, delayed, kept: fade } };
        SliceFade { kept, trimmed: whole.trimmed.saturating_add(by), ..whole }
    }
}

impl MarkerSlice {
    /// What is left of the part playing `audio` once `left` ticks are cut from its start and
    /// `right` from its end, leaving it the fades `kept`: it keeps its warp, its fades and its
    /// source. It plays on from the audio before it as a continuation where `continues`, and
    /// otherwise only if the part already was one.
    pub fn trimmed(self, audio: &AudioProps, (left, right): (Tick, Tick), kept: (Tick, Tick), continues: bool) -> Self {
        if (left, right) == (0, 0) {
            return self;
        }
        let delayed = self.before == 0;
        let before = if continues || !delayed { self.before.saturating_add(left) } else { 0 };
        let after = self.after.saturating_add(right);
        let (warp_left, warp_right) = self.warp_trims.unwrap_or((self.before, self.after));
        let warp = (warp_left.saturating_add(left), warp_right.saturating_add(right));
        MarkerSlice {
            before,
            after,
            warp_trims: (warp != (before, after)).then_some(warp),
            cut_offset: self.cut_offset.map(|offset| offset.saturating_add(left)),
            fade_in: self.fade_in.trimmed(audio.fade_in, left, kept.0, delayed),
            fade_out: self.fade_out.trimmed(audio.fade_out, right, kept.1, delayed),
            ..self
        }
    }

    /// The trims into the shared warp if it still covers the part's source offset.
    pub fn shared_warp_trims(self, offset: Tick) -> Option<(Tick, Tick)> {
        let (before, after) = self.warp_trims.unwrap_or((self.before, self.after));
        (self.cut_offset == Some(offset) || offset.checked_sub(self.original_offset).is_some_and(|into| into <= before.saturating_add(after)))
            .then_some((before, after))
    }
}

/// How a clip plays its sample, plus placement properties for automation trims and frozen tracks.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct AudioProps {
    /// Decibels on top of the channel's level.
    pub gain: f32,
    /// The fades at the clip's two ends, in ticks.
    pub fade_in: Tick,
    pub fade_out: Tick,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub marker_slice: Option<MarkerSlice>,
    /// How many ticks past the clip's end its fade out reaches silence (0 = at its end): the
    /// sounding part of a reversed clip cut off the silence after it keeps the fade it was in.
    #[serde(skip_serializing_if = "is_zero")]
    pub fade_out_past: Tick,
    /// Plays the sample backwards.
    pub reversed: bool,
    /// The shape of each fade.
    pub curve_in: FadeCurve,
    pub curve_out: FadeCurve,
    /// How many times as long the clip plays its sample, at the pitch it has (1 = as it is).
    pub stretch: f32,
    /// When stretched, change speed and pitch together (tape-style resampling) instead of
    /// preserving pitch.
    pub resample: bool,
    /// The clip's own pitch, in semitones and cents. An unstretched clip is repitched by playing
    /// its sample faster or slower, so what it plays gets shorter or longer; a stretched one, or
    /// one that keeps its length, keeps its length.
    pub transpose: f32,
    pub fine: f32,
    /// Repitches through a stretched copy even at a stretch of 1, so the length holds.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub keep_length: bool,
    /// A frozen track: the id of the channel that plays the track's rendered audio (0 = not
    /// frozen). The clip of that channel carries it, and so do the clips it stands for, which
    /// stay in the project muted until the track is unfrozen ([`Clip::frozen_original`]).
    pub frozen: u32,
    /// Whether this automation placement has its own length. Absent in older files and on other clip types.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub automation_trimmed: Option<bool>,
    /// Source ticks of the last jump and the first tick added for it. They
    /// differ when part of that step already fit in the placement.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub automation_tail: Option<(Tick, Tick)>,
    /// The play a trimmed reversed clip is a part of. Absent in older files, and where the clip
    /// plays the same without it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub untrimmed: Option<Untrimmed>,
}

/// The whole backwards play of a reversed clip, before its edges were trimmed: its length says how
/// far into the sample it starts, and its start which tempo and sampler settings it keeps. They are
/// read off the song there, so an edit of the song under the part cut off still counts, and so does
/// moving the clip to where the tempo or the automation before it differs.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Untrimmed {
    /// The ticks from its start to the clip's; negative where the clip starts first.
    pub lead: f64,
    /// Its length in ticks; negative where the clip starts first and is silent before it starts.
    pub len: f64,
}

impl Untrimmed {
    pub fn in_range(&self) -> bool {
        let limit = f64::from(MAX_TICK);
        self.lead.abs() <= limit && self.len.abs() <= limit
    }

    /// With both ends in the range a file keeps, as a clip's own ticks stop at its end.
    pub fn clamped(self) -> Self {
        let limit = f64::from(MAX_TICK);
        Self { lead: self.lead.clamp(-limit, limit), len: self.len.clamp(-limit, limit) }
    }

    /// The whole play of the part that starts `by` ticks later.
    pub fn after(self, by: Tick) -> Self {
        Self { lead: self.lead + f64::from(by), ..self }.clamped()
    }

    /// It from the clip's start on, where that comes first.
    pub fn from_clip(self) -> Self {
        let early = (-self.lead).max(0.0);
        Self { lead: self.lead + early, len: self.len + early }
    }
}

impl Default for AudioProps {
    fn default() -> Self {
        let (curve_in, curve_out) = Default::default();
        AudioProps {
            gain: 0.0,
            marker_slice: None,
            fade_in: 0,
            fade_out: 0,
            fade_out_past: 0,
            reversed: false,
            curve_in,
            curve_out,
            stretch: 1.0,
            resample: false,
            transpose: 0.0,
            fine: 0.0,
            keep_length: false,
            frozen: 0,
            automation_trimmed: None,
            automation_tail: None,
            untrimmed: None,
        }
    }
}

impl AudioProps {
    /// Whether the voice applies the clip's stretch directly to its playback rate.
    pub fn resampled(&self) -> bool {
        self.resample && self.stretched() && self.pitch() == 1.0
    }

    /// Whether the clip plays a stretched copy of its sample: it has a stretch, or keeps its
    /// length while repitched.
    pub fn stretched(&self) -> bool {
        self.stretch.is_finite() && self.stretch > 0.0 && (self.stretch != 1.0 || (self.keep_length && self.pitch() != 1.0))
    }

    /// The clip's own pitch as a factor (1 = the sample's).
    pub fn pitch(&self) -> f64 {
        let semis = f64::from(self.transpose.clamp(-CLIP_TRANSPOSE, CLIP_TRANSPOSE)) + f64::from(self.fine.clamp(-CLIP_FINE, CLIP_FINE)) / 100.0;
        if semis.is_finite() { (semis / 12.0).exp2() } else { 1.0 }
    }

    /// How fast the clip runs through its sample (1 = as recorded): a stretched clip by its
    /// stretch alone, an unstretched one by its pitch.
    pub fn speed(&self) -> f64 {
        if self.stretched() { 1.0 / f64::from(self.stretch.clamp(CLIP_STRETCH.0, CLIP_STRETCH.1)) } else { self.pitch() }
    }
}

/// Who made the project and what they want remembered about it.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ProjectInfo {
    pub author: String,
    pub genre: String,
    pub comments: String,
}

/// What a time marker does to playback in song mode, besides naming its place.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum MarkerKind {
    #[default]
    Plain,
    /// Playback that reaches it goes back to the marker before it, or to the start of the song.
    Loop,
    /// The song ends here, whatever lies after it ([`Project::song_len`]).
    End,
    /// The time signature changes here, to the marker's `numerator`/`denominator` ([`Project::bars`]).
    Signature,
    /// Playback that reaches it goes on at the marker's `to` ([`Project::jumps`] can hold it to the next beat or bar).
    Jump,
    /// Playback stops here and starts from here the next time.
    Pause,
    /// Playback stops here and goes back to the start, as Stop does.
    Stop,
    /// Recording starts here while the song plays.
    Record,
    /// Playback passes over what lies between here and the next marker.
    Skip,
}

impl MarkerKind {
    /// What the marker does to song playback, in the words its menu uses.
    pub const ACTIONS: [(MarkerKind, &str); 8] = [
        (MarkerKind::Plain, "Marker"),
        (MarkerKind::Loop, "Loop back from here"),
        (MarkerKind::End, "End the song here"),
        (MarkerKind::Jump, "Jump to another marker"),
        (MarkerKind::Pause, "Pause here"),
        (MarkerKind::Stop, "Stop here"),
        (MarkerKind::Record, "Start recording"),
        (MarkerKind::Skip, "Skip to the next marker"),
    ];
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Marker {
    pub tick: Tick,
    pub name: String,
    #[serde(default)]
    pub kind: MarkerKind,
    /// The time signature a [`MarkerKind::Signature`] marker puts in force; 0 on every other.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub numerator: u32,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub denominator: u32,
    /// Where a [`MarkerKind::Jump`] marker sends playback; 0 on every other.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub to: Tick,
}

fn is_zero(n: &u32) -> bool {
    *n == 0
}

fn is_zero_f32(x: &f32) -> bool {
    *x == 0.0
}

fn is_zero_u8(n: &u8) -> bool {
    *n == 0
}

fn is_false(b: &bool) -> bool {
    !*b
}

/// What an automation clip drives. Curve values are 0..1 and map onto the target's own range
/// ([`Project::automation_scale`]).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "kebab-case")]
pub enum Target {
    ChannelVolume {
        channel: u32,
    },
    ChannelPan {
        channel: u32,
    },
    InsertVolume {
        insert: usize,
    },
    InsertPan {
        insert: usize,
    },
    /// The dry/wet mix of an effect slot.
    EffectMix {
        insert: usize,
        slot: usize,
    },
    EffectParam {
        insert: usize,
        slot: usize,
        param: usize,
    },
    /// A parameter of a channel's instrument. The oscillator synths follow it inside a held note; the
    /// other instruments' notes take the value as they start.
    ChannelParam {
        channel: u32,
        param: usize,
    },
    /// The project tempo, across [`TEMPO_RANGE`]. An audio clip of a sampler stretched to tempo follows the curve; its notes keep the stored tempo.
    Tempo,
    /// The level of the send of mixer track `insert` to mixer track `to` (a track has one send to
    /// another at most, so the two name it whatever is done to the sends around it). A sidechain
    /// send's level is how much of the track reaches the key. Before format 2 a file named the
    /// send by its place among the track's sends, as `send`: [`Project::sanitise`] turns that
    /// into the track it goes to.
    SendLevel {
        insert: usize,
        #[serde(alias = "send")]
        to: usize,
    },
    /// The switch of an effect slot: on from the middle of the curve up.
    EffectEnabled {
        insert: usize,
        slot: usize,
    },
    /// A channel's pitch, [`PITCH_RANGE`] semitones either way. Followed like [`Target::ChannelParam`].
    ChannelPitch {
        channel: u32,
    },
    /// One of a channel's note settings (its place in [`ChannelSettings::FIELDS`]): the ones that
    /// are an amount, not a count or a choice. Notes take the value as they start.
    ChannelSetting {
        channel: u32,
        setting: usize,
    },
    /// A parameter of the installed plugin a channel plays, by the id the plugin gives it (which
    /// stays the same across its versions, unlike its place in its list). The curve's 0..1 is the
    /// parameter's own range; the plugin is sent the value as each block starts.
    ChannelPluginParam {
        channel: u32,
        id: u32,
    },
    /// A parameter of the installed plugin in an effect slot, as [`Target::ChannelPluginParam`].
    EffectPluginParam {
        insert: usize,
        slot: usize,
        id: u32,
    },
}

/// The semitones a channel's pitch goes either way.
pub const PITCH_RANGE: f32 = 48.0;

impl Target {
    /// The tempo in BPM a curve value (0..1) of a [`Target::Tempo`] clip stands for.
    pub fn tempo(value: f32) -> f32 {
        TEMPO.units(value)
    }
}

/// How a curve level (0..1) maps onto a target's own number: a straight line from `min` to `max`,
/// or the mixer's fader law (0.8 of the travel is unity gain).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Scale {
    pub min: f32,
    pub max: f32,
    pub fader: bool,
}

const UNIT: Scale = Scale::linear(0.0, 1.0);
const PAN: Scale = Scale::linear(-1.0, 1.0);
const TEMPO: Scale = Scale::linear(TEMPO_RANGE.0, TEMPO_RANGE.1);

impl Scale {
    pub const fn linear(min: f32, max: f32) -> Self {
        Scale { min, max, fader: false }
    }

    /// The target's number at curve level `level`.
    pub fn units(&self, level: f32) -> f32 {
        // (A level that is no number is the bottom of the range, not a number that is none either.)
        let v = if level.is_finite() { level.clamp(0.0, 1.0) } else { 0.0 };
        if self.fader {
            (v / 0.8).powi(2)
        } else if v == 1.0 {
            self.max
        } else {
            self.min + v * (self.max - self.min)
        }
    }

    /// The curve level that stands for `units`.
    pub fn level(&self, units: f32) -> f32 {
        let level = if self.fader {
            units.max(0.0).sqrt() * 0.8
        } else if self.min == self.max || !units.is_finite() {
            0.0
        } else {
            ((units - self.min) / (self.max - self.min)).clamp(0.0, 1.0)
        };
        if level.is_finite() { level.clamp(0.0, 1.0) } else { 0.0 }
    }
}

/// The controller number a [`ControllerLink`] uses for the pitch-bend wheel (above the 0..=127 of control changes).
pub const PITCH_BEND: u8 = 128;

/// A hardware controller driving a parameter: the control change `cc` (or [`PITCH_BEND`]) on MIDI
/// channel `channel` (0..=15) moves `target` across its range, shaped by `mapping`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ControllerLink {
    pub channel: u8,
    pub cc: u8,
    pub target: Target,
    /// (Projects saved before links had one load as [`Mapping::Default`].)
    #[serde(default, skip_serializing_if = "Mapping::is_default")]
    pub mapping: Mapping,
}

/// How a linked controller's position (0..1) becomes its parameter's level (0..1).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Mapping {
    /// One to one.
    #[default]
    Default,
    /// The other way round: the bottom of the controller is the top of the range.
    Inverted,
    /// More sensitive at the low end.
    Log,
    /// More sensitive at the high end.
    InvertedLog,
    /// The bottom of the range until the controller passes halfway, then the top.
    Switch,
    /// The controller sweeps the lower half of the range.
    FirstHalf,
    /// The controller sweeps the upper half of the range.
    LastHalf,
}

impl Mapping {
    pub const ALL: [Mapping; 7] =
        [Mapping::Default, Mapping::Inverted, Mapping::Log, Mapping::InvertedLog, Mapping::Switch, Mapping::FirstHalf, Mapping::LastHalf];

    pub fn label(self) -> &'static str {
        match self {
            Mapping::Default => "Default",
            Mapping::Inverted => "Inverted",
            Mapping::Log => "Log scale",
            Mapping::InvertedLog => "Inverted log scale",
            Mapping::Switch => "Switch",
            Mapping::FirstHalf => "First half",
            Mapping::LastHalf => "Last half",
        }
    }

    fn is_default(&self) -> bool {
        *self == Mapping::Default
    }

    /// The level a controller at `value` gives. A value that is no number is the bottom of the
    /// controller, as [`Scale::units`] takes it.
    pub fn apply(self, value: f32) -> f32 {
        // How far the log curves bend: Log gives about 0.74 at mid-travel, Inverted log about 0.24.
        const BEND: f32 = 9.0;
        let v = if value.is_finite() { value.clamp(0.0, 1.0) } else { 0.0 };
        let level = match self {
            Mapping::Default => v,
            Mapping::Inverted => 1.0 - v,
            Mapping::Log => (BEND * v).ln_1p() / BEND.ln_1p(),
            Mapping::InvertedLog => (v * BEND.ln_1p()).exp_m1() / BEND,
            Mapping::Switch => {
                if v > 0.5 {
                    1.0
                } else {
                    0.0
                }
            }
            Mapping::FirstHalf => v * 0.5,
            Mapping::LastHalf => 0.5 + v * 0.5,
        };
        // (The log curves may round a hair past the ends.)
        level.clamp(0.0, 1.0)
    }
}

/// What a control of the user's own control surface looks like and how it moves.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ControlKind {
    /// Turned: sweeps its parameter across its range.
    #[default]
    Knob,
    /// Pushed up and down: sweeps its parameter across its range.
    Slider,
    /// Pressed: switches its parameter between the bottom and the top of its range.
    Button,
}

/// A control of the control surface (Tools ▸ Control creator): a knob, slider or button the user
/// named, which moves `target` across its range as a linked hardware controller does. Linked to
/// nothing, it moves nothing.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct SurfaceControl {
    pub kind: ControlKind,
    pub name: String,
    pub target: Option<Target>,
}

impl Project {
    fn channel(&self, id: u32) -> Option<&Channel> {
        self.channels.iter().find(|c| c.id == id)
    }

    fn channel_mut(&mut self, id: u32) -> Option<&mut Channel> {
        self.channels.iter_mut().find(|c| c.id == id)
    }

    fn slot(&self, insert: usize, slot: usize) -> Option<&EffectSlot> {
        self.mixer.get(insert)?.effects.get(slot)
    }

    fn slot_mut(&mut self, insert: usize, slot: usize) -> Option<&mut EffectSlot> {
        self.mixer.get_mut(insert)?.effects.get_mut(slot)
    }

    fn send(&self, insert: usize, to: usize) -> Option<&Send> {
        self.mixer.get(insert)?.sends.iter().find(|send| send.to == to)
    }

    /// Keeps each Envelope Controller on the channel it was set to after an edit of the channel
    /// rack (`was` the ids of its channels as they were, in order): its channel number follows that
    /// channel to where it is now, and is 0 (none) once the channel is gone. A number that named
    /// no channel stays.
    pub fn follow_channels(&mut self, was: &[u32]) {
        if self.channels.iter().map(|ch| ch.id).eq(was.iter().copied()) {
            return;
        }
        // The first row of each id.
        let mut now = std::collections::HashMap::new();
        for (row, ch) in self.channels.iter().enumerate() {
            now.entry(ch.id).or_insert(row);
        }
        self.follow_rows(&was.iter().map(|id| now.get(id).copied()).collect::<Vec<_>>());
    }

    /// [`Project::follow_channels`], given the row each row of the rack is at now (`None`: its
    /// channel is gone).
    fn follow_rows(&mut self, now: &[Option<usize>]) {
        use plugins::envelope_controller as ev;
        // A channel number as it was, as it is now; `None` for one that named no channel.
        let follow = |number: f32| {
            let number = number.round();
            let row = (number >= 1.0).then(|| now.get(number as usize - 1)).flatten()?;
            Some(row.map_or(0.0, |at| (at + 1) as f32))
        };
        self.follow_channel_numbers(ev::CHANNEL, follow, |clip, scale| Self::follow_curve(clip, scale, follow));
    }

    /// Follow the ascending original rack rows being removed. Each step contains the
    /// ascending rows removed for one ID, relative to the rack after the earlier steps.
    pub fn follow_removed_channels<'a>(&mut self, rows: &[usize], steps: impl Iterator<Item = &'a [usize]> + Clone) {
        let original_len = self.channels.len() + rows.len();
        let follow = |number| Self::after_channel_delete(number, original_len, rows);
        self.follow_channel_numbers(envelope_controller::CHANNEL, follow, |clip, scale| {
            // The range may widen at each deletion. Replay those remaps on the curve alone.
            let mut len = original_len;
            for removed in steps.clone() {
                Self::follow_curve(clip, scale, |number| Self::after_channel_delete(number, len, removed));
                len -= removed.len();
            }
        });
    }

    fn after_channel_delete(number: f32, len: usize, rows: &[usize]) -> Option<f32> {
        let row = number.round() as usize;
        if row == 0 || row > len {
            return None;
        }
        Some(match rows.binary_search(&(row - 1)) {
            Ok(_) => 0.0,
            Err(before) => (row - before) as f32,
        })
    }

    fn follow_channel_numbers(&mut self, channel: usize, follow: impl Fn(f32) -> Option<f32>, mut remap: impl FnMut(&mut AutomationClip, Scale)) {
        let plugins = self.mixer.iter_mut().flat_map(|insert| &mut insert.effects).map(|slot| &mut slot.plugin);
        for plugin in plugins.filter(|plugin| plugin.kind == PluginKind::EnvelopeController) {
            if let Some(moved) = follow(plugin.get(channel)) {
                plugin.set(channel, moved);
            }
        }
        // The points of an automation clip of the number follow their channels the same way
        // (an LFO on it, or a controller linked to it, goes by the rack's rows).
        let chosen = |target: &Target| match *target {
            Target::EffectParam { insert, slot, param } => {
                param == channel && self.slot(insert, slot).is_some_and(|slot| slot.plugin.kind == PluginKind::EnvelopeController)
            }
            _ => false,
        };
        let clips: Vec<usize> = self.automation.iter().enumerate().filter(|(_, clip)| chosen(&clip.target)).map(|(i, _)| i).collect();
        for i in clips {
            let Some(clip) = self.automation.get(i) else { continue };
            let Some(scale) = self.automation_scale(&clip.target) else { continue };
            let Some(clip) = self.automation.get_mut(i) else { continue };
            remap(clip, scale);
        }
    }

    fn follow_curve(clip: &mut AutomationClip, scale: Scale, follow: impl Fn(f32) -> Option<f32>) {
        let range = clip.output_range();
        let moved_level = |level| follow(scale.units(level)).map_or(level, |row| scale.level(row));
        if range.min == range.max {
            clip.min = moved_level(range.min);
            clip.max = clip.min;
            return;
        }
        // A channel can move outside the clip's range. Widen it just enough for the
        // new point levels, keeping the direction of an inverted clip.
        let levels = clip.points.iter().map(|point| moved_level(range.units(point.value))).collect::<Vec<_>>();
        let (lo, hi) = levels.iter().fold((range.min.min(range.max), range.min.max(range.max)), |(lo, hi), &v| (lo.min(v), hi.max(v)));
        (clip.min, clip.max) = if range.min < range.max { (lo, hi) } else { (hi, lo) };
        let updated = clip.output_range();
        for (point, moved) in clip.points.iter_mut().zip(levels) {
            if updated.units(point.value) != moved {
                point.value = updated.level(moved);
            }
        }
    }

    /// Whether a controller can drive `target`: anything the project has that a curve can,
    /// but the tempo, which the length of the song goes by.
    pub fn can_link(&self, target: &Target) -> bool {
        *target != Target::Tempo && self.automation_scale(target).is_some()
    }

    /// How curve levels map onto `target`; `None` when the project has no such thing to drive.
    pub fn automation_scale(&self, target: &Target) -> Option<Scale> {
        let param = |plugin: &Plugin, param: usize| {
            // Curves and controllers drive a Slicer's mode across its first two choices, as they did
            // before Markers joined them: a saved curve, LFO or link picks what it always picked.
            let legacy = plugin.kind == PluginKind::Slicer && param == slicer::MODE;
            plugin.kind.params().get(param).map(|d| Scale::linear(d.min, if legacy { d.min + 1.0 } else { d.max }))
        };
        match *target {
            Target::ChannelVolume { channel } => self.channel(channel).map(|_| UNIT),
            Target::ChannelPan { channel } => self.channel(channel).map(|_| PAN),
            Target::ChannelPitch { channel } => self.channel(channel).map(|_| Scale::linear(-PITCH_RANGE, PITCH_RANGE)),
            Target::ChannelParam { channel, param: i } => param(&self.channel(channel)?.plugin, i),
            Target::ChannelSetting { channel, setting } => {
                let field = ChannelSettings::FIELDS.get(setting).filter(|field| !field.whole)?;
                self.channel(channel).map(|_| Scale::linear(field.desc.min, field.desc.max))
            }
            Target::InsertVolume { insert } => self.mixer.get(insert).map(|_| Scale { fader: true, ..UNIT }),
            Target::InsertPan { insert } => self.mixer.get(insert).map(|_| PAN),
            Target::SendLevel { insert, to } => self.send(insert, to).map(|_| UNIT),
            Target::EffectMix { insert, slot } | Target::EffectEnabled { insert, slot } => self.slot(insert, slot).map(|_| UNIT),
            Target::EffectParam { insert, slot, param: i } => param(&self.slot(insert, slot)?.plugin, i),
            Target::Tempo => Some(TEMPO),
            Target::ChannelPluginParam { .. } | Target::EffectPluginParam { .. } => self.plugin_param(target).map(|_| UNIT),
        }
    }

    /// The installed plugin (the uid of its loaded copy) and the id of the parameter a target of
    /// one names; `None` for every other target, and for a channel or slot that holds no
    /// installed plugin.
    pub fn plugin_param(&self, target: &Target) -> Option<(u64, u32)> {
        let (plugin, id) = match *target {
            Target::ChannelPluginParam { channel, id } => (&self.channel(channel)?.plugin, id),
            Target::EffectPluginParam { insert, slot, id } => (&self.slot(insert, slot)?.plugin, id),
            _ => return None,
        };
        Some((plugin.hosted.as_deref()?.uid, id))
    }

    /// What `target` is set to now, in its own units; `None` for an installed plugin's parameter,
    /// which the plugin keeps itself.
    pub fn automation_units(&self, target: &Target) -> Option<f32> {
        Some(match *target {
            Target::ChannelVolume { channel } => self.channel(channel)?.volume,
            Target::ChannelPan { channel } => self.channel(channel)?.pan,
            Target::ChannelPitch { channel } => self.channel(channel)?.pitch,
            Target::ChannelParam { channel, param } => self.channel(channel)?.plugin.get(param),
            Target::ChannelSetting { channel, setting } => (ChannelSettings::FIELDS.get(setting)?.get)(&self.channel(channel)?.settings),
            Target::InsertVolume { insert } => self.mixer.get(insert)?.volume,
            Target::InsertPan { insert } => self.mixer.get(insert)?.pan,
            Target::SendLevel { insert, to } => self.send(insert, to)?.level,
            Target::EffectMix { insert, slot } => self.slot(insert, slot)?.mix,
            Target::EffectEnabled { insert, slot } => f32::from(u8::from(self.slot(insert, slot)?.enabled)),
            Target::EffectParam { insert, slot, param } => self.slot(insert, slot)?.plugin.get(param),
            Target::Tempo => self.tempo,
            // The plugin keeps its parameters itself: the project does not know where they stand.
            Target::ChannelPluginParam { .. } | Target::EffectPluginParam { .. } => return None,
        })
    }

    /// Where `target` stands now on a curve's scale (0..1).
    pub fn automation_level(&self, target: &Target) -> Option<f32> {
        Some(self.automation_scale(target)?.level(self.automation_units(target)?))
    }

    /// Writes an automation value (0..1) onto its target, in the target's own units. A target the
    /// project does not have changes nothing.
    pub fn apply_automation(&mut self, target: &Target, value: f32) {
        let Some(units) = self.automation_scale(target).map(|scale| scale.units(value)) else { return };
        // Writes to what is there, and to nothing otherwise.
        fn put<T, R>(place: Option<T>, write: impl FnOnce(T) -> R) {
            if let Some(place) = place {
                write(place);
            }
        }
        match *target {
            Target::ChannelVolume { channel: id } => put(self.channel_mut(id), |c| c.volume = units),
            Target::ChannelPan { channel: id } => put(self.channel_mut(id), |c| c.pan = units),
            Target::ChannelPitch { channel: id } => put(self.channel_mut(id), |c| c.pitch = units),
            Target::ChannelParam { channel: id, param } => put(self.channel_mut(id), |c| c.plugin.set(param, units)),
            Target::ChannelSetting { channel: id, setting } => put(self.channel_mut(id), |c| c.settings.set_at(setting, units)),
            Target::InsertVolume { insert } => put(self.mixer.get_mut(insert), |i| i.volume = units),
            Target::InsertPan { insert } => put(self.mixer.get_mut(insert), |i| i.pan = units),
            Target::SendLevel { insert, to } => put(self.mixer.get_mut(insert).and_then(|i| i.sends.iter_mut().find(|s| s.to == to)), |s| s.level = units),
            Target::EffectMix { insert, slot: at } => put(self.slot_mut(insert, at), |fx| fx.mix = units),
            Target::EffectEnabled { insert, slot: at } => put(self.slot_mut(insert, at), |fx| fx.enabled = units >= 0.5),
            Target::EffectParam { insert, slot: at, param } => put(self.slot_mut(insert, at), |fx| fx.plugin.set(param, units)),
            Target::Tempo => self.tempo = units,
            // Sent to the plugin by the render instead ([`Project::plugin_param`]).
            Target::ChannelPluginParam { .. } | Target::EffectPluginParam { .. } => {}
        }
    }
}

impl Clip {
    pub fn end(&self) -> Tick {
        self.start.saturating_add(self.len)
    }

    /// Whether the clip is audio that plays backwards.
    pub fn plays_backwards(&self) -> bool {
        self.audio.reversed && matches!(self.source, ClipSource::Audio { .. })
    }

    /// What a reversed clip plays a part of: all of its own play, unless it was trimmed.
    pub fn untrimmed(&self) -> Untrimmed {
        self.audio.untrimmed.unwrap_or(Untrimmed { lead: 0.0, len: f64::from(self.len) })
    }

    /// The offset and the untrimmed play of what the clip plays from `by` ticks after its start.
    /// shortcut: a reversed clip without an untrimmed play is taken as if it played forwards; only a
    /// recorded performance asks that, where a take began in the middle of one.
    pub fn source_after(&self, by: Tick) -> (Tick, Option<Untrimmed>) {
        match self.audio.untrimmed.filter(|_| self.plays_backwards()) {
            Some(whole) => (self.offset, Some(whole.after(by))),
            None => (self.offset.saturating_add(by).min(MAX_TICK), None),
        }
    }

    /// Where the automatically added part of a final step yields to other clips.
    /// Slicing changes the offset, but keeps the original source ticks.
    pub fn automation_tail_start(&self, project: &Project) -> Option<Tick> {
        let (jump, added) = self.audio.automation_tail?;
        let limit = self.offset.saturating_add(self.len);
        if limit > jump.saturating_add(STEP) {
            return None;
        }
        let bar = project.bar_len_at(self.start.saturating_sub(self.offset));
        let tail = added.max(jump).max(bar);
        (tail < limit).then(|| self.start.saturating_add(tail.saturating_sub(self.offset)))
    }

    /// A clip a frozen track's audio stands for: muted and out of sight until the track is unfrozen.
    pub fn frozen_original(&self) -> bool {
        self.audio.frozen != 0 && self.source != ClipSource::Audio { channel: self.audio.frozen }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Track {
    pub name: String,
    pub color: Rgb,
    pub muted: bool,
    /// Locked to its content: the track takes only clips of the patterns, audio and automation
    /// it already holds.
    pub locked: bool,
    /// How tall the playlist draws it, in points ([`TRACK_HEIGHT`]).
    #[serde(deserialize_with = "track_height")]
    pub height: f32,
    /// The mixer track audio placed on it plays into; `None`, where its channel would by itself.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub insert: Option<usize>,
    /// The id of the [`TrackGroup`] it is in; 0 for none. A group's tracks follow one another
    /// ([`settle_groups`]).
    #[serde(skip_serializing_if = "is_zero")]
    pub group: u32,
    /// Soloed (`playlist.soloTrack`): it sounds though its group is muted, and the group keeps its
    /// mute for when the solo ends. Only while the solo holds, every other track muted: a track
    /// unmuted by hand ends it ([`Project::track_audible`]).
    #[serde(skip_serializing_if = "is_false")]
    pub soloed: bool,
}

impl Default for Track {
    fn default() -> Self {
        Track { name: String::new(), color: [86, 98, 108], muted: false, locked: false, height: TRACK_H, insert: None, group: 0, soloed: false }
    }
}

/// Playlist tracks that go together, one after another: the playlist draws a header row above
/// them that folds them away, and muting the group silences them all.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct TrackGroup {
    /// What its tracks' [`Track::group`] name it by: more than 0, and one of its own in the arrangement.
    pub id: u32,
    pub name: String,
    pub color: Rgb,
    /// Its tracks are hidden in the playlist, and their clips still play.
    #[serde(skip_serializing_if = "is_false")]
    pub folded: bool,
    /// Its tracks are silent, as each would be muted, whatever they are set to themselves.
    #[serde(skip_serializing_if = "is_false")]
    pub muted: bool,
}

/// Holds `groups` to the `tracks` they are of: a track in a group that is not there leaves it, a
/// group's tracks are the first run of them (a track apart from it leaves it), and a group without
/// tracks, or with the id of one before it or 0, goes. Answers how many things it changed.
pub fn settle_groups(tracks: &mut [Track], groups: &mut Vec<TrackGroup>) -> usize {
    let mut changed = 0;
    let mut seen = std::collections::BTreeSet::new();
    let before = groups.len();
    groups.retain(|g| g.id != 0 && seen.insert(g.id));
    changed += before - groups.len();
    // The groups whose run is over: a track of one of them further down is apart from it.
    let mut ended = std::collections::BTreeSet::new();
    let mut last = 0;
    for track in tracks.iter_mut() {
        if track.group != 0 && (!seen.contains(&track.group) || ended.contains(&track.group)) {
            track.group = 0;
            changed += 1;
        }
        if track.group != last && last != 0 {
            ended.insert(last);
        }
        last = track.group;
    }
    let before = groups.len();
    groups.retain(|g| tracks.iter().any(|t| t.group == g.id));
    changed + before - groups.len()
}

/// A playlist track's height in points: as it starts, and the least and most it can be.
pub const TRACK_H: f32 = 48.0;
pub const TRACK_HEIGHT: (f32, f32) = (16.0, 280.0);
/// The heights the track menu offers by name, as projects from before heights in points named them.
pub const TRACK_HEIGHTS: [(&str, f32); 3] = [("small", 24.0), ("normal", TRACK_H), ("large", 80.0)];

/// A track height as points, or by one of the [`TRACK_HEIGHTS`] names.
#[derive(Deserialize)]
#[serde(untagged)]
pub enum Height {
    Points(f32),
    Named(String),
}

impl Height {
    /// In points; `None` for a name that is none of the [`TRACK_HEIGHTS`].
    pub fn points(&self) -> Option<f32> {
        match self {
            Height::Points(points) => Some(*points),
            Height::Named(name) => TRACK_HEIGHTS.iter().find(|(named, _)| named == name).map(|(_, points)| *points),
        }
    }
}

fn track_height<'de, D: serde::Deserializer<'de>>(de: D) -> Result<f32, D::Error> {
    Height::deserialize(de)?.points().ok_or_else(|| serde::de::Error::custom("a track height is points or small, normal or large"))
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct EffectSlot {
    pub plugin: Plugin,
    pub enabled: bool,
    /// Dry/wet of the whole slot, 0..1.
    pub mix: f32,
    /// Smart disable: the effect is left out of the render while it has nothing to work on and
    /// its tail has rung out, and is back with the first sound that reaches it.
    pub smart_disable: bool,
    /// A controller only ([`PluginKind::controller`]): what its level drives ([`Project::can_link`]).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub link: Option<Target>,
    /// Which effect this is while the app runs: the same through edits of the project (a copy of
    /// the project keeps it), another for every effect made, loaded or pasted
    /// ([`EffectSlot::renew`]). The renderer knows an effect by it as the effects around it change.
    /// Never saved, and no part of what the effect is ([`PartialEq`]).
    #[serde(skip, default = "next_instance")]
    pub instance: u64,
}

/// A number no effect made before has had ([`EffectSlot::instance`]).
fn next_instance() -> u64 {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
    NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
}

impl EffectSlot {
    /// Makes this another effect for the renderer ([`EffectSlot::instance`]): for a copy that is
    /// put in beside, or in place of, the effect it is a copy of.
    pub fn renew(&mut self) {
        self.instance = next_instance();
    }
}

impl Default for EffectSlot {
    fn default() -> Self {
        EffectSlot { plugin: Plugin::new(PluginKind::Reverb), enabled: true, mix: 1.0, smart_disable: false, link: None, instance: next_instance() }
    }
}

/// Whether `a` and `b` hold the same tracks and effects in the same order, as the
/// renderer knows them ([`EffectSlot::instance`]): where projects that compare equal still differ
/// for it (a copy and its original moved past each other, a paste over its like).
pub fn same_effects(a: &Project, b: &Project) -> bool {
    let same = |x: &Insert, y: &Insert| {
        x.instance == y.instance && x.effects.len() == y.effects.len() && x.effects.iter().zip(&y.effects).all(|(s, t)| s.instance == t.instance)
    };
    a.mixer.len() == b.mixer.len() && a.mixer.iter().zip(&b.mixer).all(|(x, y)| same(x, y))
}

impl PartialEq for EffectSlot {
    fn eq(&self, other: &Self) -> bool {
        let EffectSlot { plugin, enabled, mix, smart_disable, link, instance: _ } = self;
        (plugin, enabled, mix, smart_disable, link) == (&other.plugin, &other.enabled, &other.mix, &other.smart_disable, &other.link)
    }
}

/// Routes an insert's post-fader signal into another insert.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Send {
    pub to: usize,
    /// Linear gain, 0..1.
    pub level: f32,
    /// Feeds the destination's sidechain bus (what a keyed compressor listens to) instead of its audio.
    pub sidechain: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct Insert {
    /// The same track through mixer edits and undo. Like an effect instance, this is never saved.
    #[serde(skip, default = "next_instance")]
    pub instance: u64,
    pub name: String,
    pub color: Rgb,
    /// Linear gain; 1.0 = 0 dB.
    pub volume: f32,
    pub pan: f32,
    /// Reverses the polarity of both sides after the level and pan, to line up recordings that cancel.
    pub invert: bool,
    /// Exchanges the left and right sides after the effects, before the width, level and pan.
    pub swap: bool,
    /// Stereo width, before the level and pan: 0 = mono, 1 = as it comes, 2 = twice the side signal.
    pub width: f32,
    pub muted: bool,
    pub solo: bool,
    pub effects: Vec<EffectSlot>,
    /// The whole effect chain is left out of the render (the track sounds dry); each slot keeps
    /// its own [`EffectSlot::enabled`] for when the chain is back.
    pub bypass: bool,
    /// Whether the insert feeds the master (ignored on the master itself).
    pub to_master: bool,
    pub sends: Vec<Send>,
}

impl PartialEq for Insert {
    fn eq(&self, other: &Self) -> bool {
        let Insert { instance: _, name, color, volume, pan, invert, swap, width, muted, solo, effects, bypass, to_master, sends } = self;
        (name, color, volume, pan, invert, swap, width, muted, solo, effects, to_master, sends)
            == (
                &other.name,
                &other.color,
                &other.volume,
                &other.pan,
                &other.invert,
                &other.swap,
                &other.width,
                &other.muted,
                &other.solo,
                &other.effects,
                &other.to_master,
                &other.sends,
            )
            && *bypass == other.bypass
    }
}

impl Default for Insert {
    fn default() -> Self {
        Insert {
            instance: next_instance(),
            name: String::new(),
            color: [86, 98, 108],
            volume: 1.0,
            pan: 0.0,
            invert: false,
            swap: false,
            width: 1.0,
            muted: false,
            solo: false,
            effects: Vec::new(),
            bypass: false,
            to_master: true,
            sends: Vec::new(),
        }
    }
}

/// One version of the song: playlist tracks, clips and markers of its own over the patterns,
/// channels, automation clips and mixer every arrangement shares. The current one is the one the
/// playlist shows and the song plays and exports: what it holds is in [`Project::tracks`],
/// [`Project::clips`] and [`Project::markers`], and its place in [`Project::arrangements`] keeps
/// only its name ([`Project::switch_arrangement`]).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Arrangement {
    pub name: String,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub tracks: Vec<Track>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub clips: Vec<Clip>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub markers: Vec<Marker>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub track_groups: Vec<TrackGroup>,
}

impl Arrangement {
    /// An empty arrangement with the tracks a new project has.
    pub fn new(name: String) -> Self {
        Arrangement { name, tracks: vec![Track::default(); DEFAULT_TRACKS], ..Arrangement::default() }
    }

    fn is_empty(&self) -> bool {
        self.tracks.is_empty() && self.clips.is_empty() && self.markers.is_empty() && self.track_groups.is_empty()
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Project {
    /// The file format the project was written in ([`VERSION`]); 0 for a file from before it was kept.
    #[serde(default)]
    pub version: u32,
    /// `Some` for a file [`Project::from_json`] could read only in part, as a later LoopCraft wrote
    /// it: what it says about that beyond what [`Project::sanitise`] says, which also clears it.
    #[serde(skip)]
    pub read_in_part: Option<Vec<String>>,
    pub title: String,
    pub tempo: f32,
    /// 0..1: how late every second sixteenth plays (1 = a full triplet shuffle).
    pub swing: f32,
    /// Cents (±[`MASTER_PITCH`]) every instrument plays above or below its notes; audio clips
    /// keep the pitch they were recorded at ([`Project::master_ratio`]).
    pub master_pitch: f32,
    /// The time signature: `beats_per_bar` beats, each the note value `beat_unit` names (4 = a quarter).
    /// It is in force from the start of the song, until a signature marker changes it ([`Project::bars`]),
    /// and it is the metre every pattern is written in.
    pub beats_per_bar: u32,
    pub beat_unit: u32,
    pub channels: Vec<Channel>,
    pub patterns: Vec<Pattern>,
    pub tracks: Vec<Track>,
    /// The groups of the playlist's tracks ([`TrackGroup`]); left out of the file when there are none.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub track_groups: Vec<TrackGroup>,
    pub clips: Vec<Clip>,
    pub automation: Vec<AutomationClip>,
    /// Named positions on the song's time line, sorted by tick.
    pub markers: Vec<Marker>,
    pub info: ProjectInfo,
    /// Insert 0 is the master.
    pub mixer: Vec<Insert>,
    /// MIDI remote control: which controller moves which parameter. Kept with the project, as the
    /// targets are its channels and mixer tracks.
    pub controllers: Vec<ControllerLink>,
    /// The control surface built in Tools ▸ Control creator, in the order it lays its controls out.
    pub surface: Vec<SurfaceControl>,
    /// Every arrangement of the song, in the playlist's order; at least one. A file from before
    /// there were several loads as one.
    pub arrangements: Vec<Arrangement>,
    /// The place of the current arrangement in `arrangements`.
    pub arrangement: usize,
    /// The line a jump in song playback waits for: a jump marker's, and one asked for while the song plays.
    pub jumps: perform::Quantize,
    /// A pattern clip that starts inside a note plays what is left of it from the clip's start;
    /// off, only the notes that start inside the clip sound. Left out of the file when off.
    #[serde(skip_serializing_if = "is_false")]
    pub play_cut_notes: bool,
}

/// The note values a beat can be: whole, half, quarter, eighth, sixteenth, thirty-second.
pub const BEAT_UNITS: [u32; 6] = [1, 2, 4, 8, 16, 32];
pub const DEFAULT_TRACKS: usize = 30;
/// The most bars a pattern can be set to.
pub const MAX_PATTERN_BARS: u32 = 64;
pub const DEFAULT_INSERTS: usize = 21;

impl Default for Project {
    /// The new-project template: a four-piece drum rack, one empty pattern.
    fn default() -> Self {
        let mut p = Project {
            version: VERSION,
            read_in_part: None,
            title: String::new(),
            tempo: 130.0,
            swing: 0.0,
            master_pitch: 0.0,
            beats_per_bar: 4,
            beat_unit: 4,
            channels: Vec::new(),
            patterns: vec![Pattern::default()],
            tracks: vec![Track::default(); DEFAULT_TRACKS],
            track_groups: Vec::new(),
            clips: Vec::new(),
            automation: Vec::new(),
            markers: Vec::new(),
            info: ProjectInfo::default(),
            mixer: (0..DEFAULT_INSERTS).map(|_| Insert::default()).collect(),
            controllers: Vec::new(),
            surface: Vec::new(),
            arrangements: vec![Arrangement { name: "Arrangement 1".into(), ..Arrangement::default() }],
            arrangement: 0,
            jumps: perform::Quantize::None,
            play_cut_notes: false,
        };
        for (i, (name, kind)) in [("Kick", 0.0), ("Clap", 2.0), ("Hat", 3.0), ("Snare", 1.0)].into_iter().enumerate() {
            let mut plugin = Plugin::new(PluginKind::DrumSynth);
            plugin.set(drum::KIND, kind);
            p.add_channel(Channel { name: name.into(), plugin, insert: i + 1, ..Channel::default() });
        }
        p
    }
}

impl Project {
    /// The master pitch as a speed: 1 exactly at 0 cents (or no number), so a render without one is
    /// what it was to the bit.
    pub fn master_ratio(&self) -> f32 {
        let cents = self.master_pitch;
        if cents == 0.0 || !cents.is_finite() { 1.0 } else { (cents.clamp(-MASTER_PITCH, MASTER_PITCH) / 1200.0).exp2() }
    }

    /// One beat of the base time signature in ticks: the metre of a pattern, wherever it plays. (A place
    /// in the song goes by [`Project::bars`].) A `beat_unit` that is no note value counts as a quarter.
    pub fn beat_ticks(&self) -> Tick {
        PPQ * 4 / if BEAT_UNITS.contains(&self.beat_unit) { self.beat_unit } else { 4 }
    }

    /// One bar of the base time signature in ticks: what counts, draws or snaps to bars inside a pattern
    /// asks here, what does so along the song asks [`Project::bars`].
    pub fn bar_ticks(&self) -> Tick {
        self.beat_ticks() * self.beats_per_bar.clamp(1, 32)
    }

    /// Whether the rack has room for `count` channels more: it holds [`MAX_CHANNELS`] at most, as
    /// many as an Envelope Controller's channel can name. What adds channels to a project the
    /// user has asks this first, for all it adds, and adds none when they do not fit.
    pub fn has_room_for_channels(&self, count: usize) -> bool {
        self.channels.len().saturating_add(count) <= MAX_CHANNELS
    }

    /// Appends a channel under a fresh id and returns its index; `None`, and nothing added, when
    /// the rack is full ([`Project::has_room_for_channels`]: what adds several asks that first).
    pub fn add_channel(&mut self, mut channel: Channel) -> Option<usize> {
        if !self.has_room_for_channels(1) {
            return None;
        }
        channel.id = self.channels.iter().map(|c| c.id).max().map_or(1, |m| m.saturating_add(1));
        self.channels.push(channel);
        Some(self.channels.len() - 1)
    }

    /// Playback length of a pattern: the bars it is set to, else its notes rounded up to whole
    /// bars, at least one bar. A set length wins over the notes: the pattern loops there, the rack
    /// shows that many steps and a new playlist clip is that long. Notes past it stay in the
    /// pattern (the piano roll still shows them) and the loop never reaches them.
    pub fn pattern_len(&self, index: usize) -> Tick {
        let bar = self.bar_ticks();
        let pattern = self.patterns.get(index);
        let bars = pattern.map_or(0, |p| p.bars).min(MAX_PATTERN_BARS);
        let bars = if bars > 0 { bars } else { pattern.map_or(0, Pattern::reach).div_ceil(bar).max(1) };
        bars.saturating_mul(bar)
    }

    /// Where the song ends: at its first end marker, else at the end of the last playlist clip.
    pub fn song_len(&self) -> Tick {
        self.end_marker().unwrap_or_else(|| self.clips.iter().map(Clip::end).max().unwrap_or(0))
    }

    /// Where the song's first end marker stops it, if it has one.
    pub fn end_marker(&self) -> Option<Tick> {
        self.markers.iter().filter(|m| m.kind == MarkerKind::End && m.tick > 0).map(|m| m.tick).min()
    }

    /// The region (start, end) the loop marker ahead of `tick` makes playback go round: from the
    /// marker before it (the start of the song without one) to it. `None` with no loop marker ahead.
    pub fn marker_loop(&self, tick: f64) -> Option<(Tick, Tick)> {
        let end = self.markers.iter().filter(|m| m.kind == MarkerKind::Loop && f64::from(m.tick) > tick).map(|m| m.tick).min()?;
        Some((self.markers.iter().map(|m| m.tick).filter(|at| *at < end).max().unwrap_or(0), end))
    }

    /// Swaps the playlist's tracks, clips and markers with what arrangement `i` keeps.
    fn swap_playlist(&mut self, i: usize) {
        if let Some(a) = self.arrangements.get_mut(i) {
            std::mem::swap(&mut self.tracks, &mut a.tracks);
            std::mem::swap(&mut self.clips, &mut a.clips);
            std::mem::swap(&mut self.markers, &mut a.markers);
            std::mem::swap(&mut self.track_groups, &mut a.track_groups);
        }
    }

    /// The group playlist track `track` is in.
    pub fn group_of(&self, track: usize) -> Option<&TrackGroup> {
        let id = self.tracks.get(track)?.group;
        self.track_groups.iter().find(|g| g.id == id && id != 0)
    }

    /// Track `track` sounds: it is not muted, and its group is not muted unless the track is
    /// soloed and its solo still holds (every other track muted). A track the project does not
    /// have mutes nothing (a clip on it plays).
    pub fn track_audible(&self, track: usize) -> bool {
        if self.tracks.get(track).is_some_and(|t| t.muted) {
            return false;
        }
        // (Every other track is looked at only for a soloed track of a muted group.)
        let soloed = || self.tracks.get(track).is_some_and(|t| t.soloed) && self.tracks.iter().enumerate().all(|(i, t)| i == track || t.muted);
        !self.group_of(track).is_some_and(|g| g.muted) || soloed()
    }

    /// Makes arrangement `i` the current one: the playlist leaves what it holds with the one it
    /// showed and takes what `i` holds. False when there is no arrangement `i`.
    pub fn switch_arrangement(&mut self, i: usize) -> bool {
        if i >= self.arrangements.len() {
            return false;
        }
        self.swap_playlist(self.arrangement);
        self.swap_playlist(i);
        self.arrangement = i;
        true
    }

    /// Arrangement `i` with all it holds, wherever that is kept.
    pub fn arrangement_at(&self, i: usize) -> Option<Arrangement> {
        let kept = self.arrangements.get(i)?;
        Some(if i == self.arrangement {
            Arrangement {
                name: kept.name.clone(),
                tracks: self.tracks.clone(),
                clips: self.clips.clone(),
                markers: self.markers.clone(),
                track_groups: self.track_groups.clone(),
            }
        } else {
            kept.clone()
        })
    }

    /// The playlist clips of every arrangement.
    pub fn all_clips(&self) -> impl Iterator<Item = &Clip> {
        self.clips.iter().chain(self.arrangements.iter().flat_map(|a| &a.clips))
    }

    /// The clip list of every arrangement, for what follows a pattern, channel or automation clip
    /// wherever it is played.
    pub fn clip_lists(&mut self) -> impl Iterator<Item = &mut Vec<Clip>> {
        std::iter::once(&mut self.clips).chain(self.arrangements.iter_mut().map(|a| &mut a.clips))
    }

    /// Every plugin of the project: the channels' instruments, then the mixer tracks' effects.
    pub fn plugins(&self) -> impl Iterator<Item = &Plugin> {
        self.channels.iter().map(|c| &c.plugin).chain(self.mixer.iter().flat_map(|i| &i.effects).map(|slot| &slot.plugin))
    }

    /// [`Project::plugins`], to change them.
    pub fn plugins_mut(&mut self) -> impl Iterator<Item = &mut Plugin> {
        self.channels.iter_mut().map(|c| &mut c.plugin).chain(self.mixer.iter_mut().flat_map(|i| &mut i.effects).map(|slot| &mut slot.plugin))
    }

    /// Whether a channel is audible given every channel's mute and solo state.
    pub fn channel_audible(&self, index: usize) -> bool {
        let any_solo = self.channels.iter().any(|c| c.solo);
        self.channels.get(index).is_some_and(|c| if any_solo { c.solo } else { !c.muted })
    }

    pub fn insert_audible(&self, index: usize) -> bool {
        let any_solo = self.mixer.iter().skip(1).any(|i| i.solo);
        self.mixer.get(index).is_some_and(|i| !i.muted && (index == 0 || !any_solo || i.solo))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_project_round_trips_through_json() {
        let p = Project::default();
        let json = serde_json::to_string(&p).unwrap();
        assert_eq!(serde_json::from_str::<Project>(&json).unwrap(), p);
        assert_eq!(p.channels.iter().map(|c| c.id).collect::<Vec<_>>(), [1, 2, 3, 4]);
    }

    #[test]
    fn a_mixer_tracks_reversed_polarity_and_swap_are_saved_and_older_files_load_them_off() {
        let mut p = Project::default();
        p.mixer[2].invert = true;
        p.mixer[3].swap = true;
        let json = serde_json::to_string(&p).unwrap();
        let reopened = serde_json::from_str::<Project>(&json).unwrap();
        assert!(reopened.mixer[2].invert && !reopened.mixer[1].invert);
        assert!(reopened.mixer[3].swap && !reopened.mixer[2].swap);
        assert_ne!(reopened.mixer[3], Insert { swap: false, ..reopened.mixer[3].clone() });
        let old: Insert = serde_json::from_str(r#"{"name": "Kick", "volume": 0.5}"#).unwrap();
        assert!(!old.invert && !old.swap && old.width == 1.0);
    }

    #[test]
    fn arrangements_keep_their_own_playlist_and_share_the_rest() {
        let mut p = Project::default();
        let clip =
            Clip { track: 0, start: 0, len: 96, offset: 0, source: ClipSource::Pattern { index: 0 }, muted: false, group: 0, audio: AudioProps::default() };
        p.clips.push(clip.clone());
        p.markers.push(Marker { tick: 384, name: "Verse".into(), ..Marker::default() });
        p.arrangements.push(Arrangement::new("Radio edit".into()));
        assert!(p.switch_arrangement(1) && !p.switch_arrangement(2));
        assert_eq!((p.arrangement, p.clips.len(), p.markers.len(), p.tracks.len()), (1, 0, 0, DEFAULT_TRACKS));
        assert_eq!(p.arrangements[1], Arrangement { name: "Radio edit".into(), ..Arrangement::default() }, "the shown one's place keeps its name only");
        assert_eq!(p.all_clips().count(), 1, "the other one's clip is still the project's");
        for clips in p.clip_lists() {
            clips.retain(|c| c.source != ClipSource::Pattern { index: 0 });
        }
        p.switch_arrangement(0);
        assert_eq!((p.clips.len(), p.markers[0].name.as_str()), (0, "Verse"));
        assert_eq!(p.arrangement_at(0).map(|a| a.markers.len()), Some(1));
        // It saves and loads as it is, and the sanitiser has nothing to say about it.
        let json = serde_json::to_string(&p).unwrap();
        assert_eq!(serde_json::from_str::<Project>(&json).unwrap(), p);
        assert!(p.clone().sanitise().is_empty());
    }

    #[test]
    fn a_file_from_before_arrangements_loads_as_one() {
        let p: Project =
            serde_json::from_str(r#"{"version": 2, "clips": [{"track": 0, "start": 0, "len": 96, "source": {"type": "pattern", "index": 0}}]}"#).unwrap();
        assert_eq!((p.arrangements.len(), p.arrangement, p.clips.len()), (1, 0, 1));
        assert_eq!((p.arrangements[0].name.as_str(), p.jumps), ("Arrangement 1", perform::Quantize::None));
        assert!(p.clone().sanitise().is_empty());
    }

    #[test]
    fn missing_and_unknown_fields_load_with_defaults() {
        let p: Project = serde_json::from_str(r#"{"tempo": 90, "future_field": 1, "channels": [{"name": "X"}]}"#).unwrap();
        assert_eq!(p.tempo, 90.0);
        assert_eq!(p.channels[0].volume, 0.78);
        assert_eq!(p.mixer.len(), DEFAULT_INSERTS);
    }

    #[test]
    fn an_audio_clip_from_before_loads_neutral_and_what_is_out_of_range_is_brought_in() {
        let clip: Clip = serde_json::from_str(r#"{"track": 0, "start": 0, "len": 96, "source": {"type": "audio", "channel": 1}, "fade_in": 4}"#).unwrap();
        assert_eq!(clip.audio, AudioProps { fade_in: 4, ..AudioProps::default() });
        assert!(clip.audio.stretch == 1.0 && !clip.audio.stretched() && clip.audio.speed() == 1.0 && !clip.frozen_original());
        // Repitched alone a clip runs through its sample faster; stretched, only the stretch says how fast.
        let up = AudioProps { transpose: 12.0, ..AudioProps::default() };
        assert_eq!((up.speed(), AudioProps { stretch: 2.0, ..up }.speed(), AudioProps { fine: 50.0, transpose: 11.5, ..up }.pitch()), (2.0, 0.5, 2.0));
        let mut p = Project::default();
        p.clips.push(Clip { audio: AudioProps { stretch: f32::NAN, transpose: 99.0, fine: -1e9, frozen: 3, ..clip.audio }, ..clip });
        assert_eq!(p.sanitise().len(), 1, "one line for the three");
        let audio = p.clips[0].audio;
        assert_eq!((audio.stretch, audio.transpose, audio.fine, p.clips[0].frozen_original()), (1.0, 24.0, -100.0, true));
        let json = serde_json::to_string(&AudioProps { curve_out: FadeCurve::SCurve, curve_in: FadeCurve::EqualPower, ..audio }).unwrap();
        assert!(json.contains(r#""curve_in":"equalPower","curve_out":"sCurve""#), "{json}");
    }

    #[test]
    fn automation_reaches_the_tempo_and_instrument_parameters() {
        let mut p = Project::default();
        p.apply_automation(&Target::Tempo, 0.5);
        p.apply_automation(&Target::ChannelParam { channel: 1, param: drum::DECAY }, 9.0);
        // A channel or a parameter that is not there changes nothing.
        p.apply_automation(&Target::ChannelParam { channel: 99, param: 0 }, 1.0);
        p.apply_automation(&Target::ChannelParam { channel: 1, param: 99 }, 1.0);
        let decay = PluginKind::DrumSynth.params()[drum::DECAY];
        assert_eq!((p.tempo, p.channels[0].plugin.get(drum::DECAY)), (266.0, decay.max));
        let clip = AutomationClip { target: Target::ChannelParam { channel: 1, param: 2 }, ..AutomationClip::default() };
        let json = serde_json::to_string(&(&clip, Target::Tempo)).unwrap();
        assert!(json.contains(r#"{"type":"channel-param","channel":1,"param":2}"#) && json.contains(r#"{"type":"tempo"}"#), "{json}");
        assert_eq!(serde_json::from_str::<(AutomationClip, Target)>(&json).unwrap(), (clip, Target::Tempo));
    }

    #[test]
    fn automation_reaches_sends_switches_pitch_and_note_settings_and_reads_them_back() {
        let mut p = Project::default();
        p.mixer[1].sends.push(Send { to: 2, level: 1.0, sidechain: true });
        p.mixer[1].effects.push(EffectSlot::default());
        let setting = |id: &str| ChannelSettings::FIELDS.iter().position(|f| f.desc.id == id).unwrap();
        let targets = [
            (Target::SendLevel { insert: 1, to: 2 }, 0.25, 0.25),
            (Target::EffectEnabled { insert: 1, slot: 0 }, 0.4, 0.0),
            (Target::ChannelPitch { channel: 1 }, 0.75, 24.0),
            (Target::ChannelSetting { channel: 1, setting: setting("porta") }, 0.5, 1000.0),
            (Target::InsertVolume { insert: 1 }, 0.8, 1.0),
            (Target::ChannelPan { channel: 1 }, 0.25, -0.5),
            (Target::Tempo, 0.5, 266.0),
        ];
        for (target, level, units) in &targets {
            p.apply_automation(target, *level);
            assert_eq!(p.automation_units(target), Some(*units), "{target:?}");
            // The switch reads back as one of its two ends; the rest as the level that was written.
            let back = p.automation_level(target).unwrap();
            assert!((back - if matches!(target, Target::EffectEnabled { .. }) { 0.0 } else { *level }).abs() < 1e-6, "{target:?} {back}");
            let json = serde_json::to_string(target).unwrap();
            assert_eq!(&serde_json::from_str::<Target>(&json).unwrap(), target, "{json}");
        }
        assert!(!p.mixer[1].effects[0].enabled && p.mixer[1].sends[0].level == 0.25 && p.channels[0].settings.porta() == 1000.0);
        p.apply_automation(&Target::EffectEnabled { insert: 1, slot: 0 }, 0.5);
        assert!(p.mixer[1].effects[0].enabled);
        // What is not there, and a setting that is a count or a choice, is not driven.
        let before = p.clone();
        for gone in [
            Target::SendLevel { insert: 1, to: 4 },
            Target::EffectEnabled { insert: 9, slot: 0 },
            Target::ChannelPitch { channel: 99 },
            Target::ChannelSetting { channel: 1, setting: setting("arp") },
            Target::ChannelSetting { channel: 1, setting: 999 },
        ] {
            p.apply_automation(&gone, 1.0);
            assert!(p == before && p.automation_scale(&gone).is_none() && p.automation_level(&gone).is_none(), "{gone:?}");
        }
    }

    #[test]
    fn a_curve_on_an_installed_plugins_parameter_names_its_loaded_copy_and_leaves_the_project_alone() {
        let mut p = Project::default();
        let hosted = |uid: u64| crate::hosted::Hosted { uid, name: "Synth".into(), ..Default::default() };
        p.channels[0].plugin = Plugin::of_hosted(hosted(7), true);
        p.mixer[1].effects.push(EffectSlot { plugin: Plugin::of_hosted(hosted(8), false), ..EffectSlot::default() });
        p.mixer[1].effects.push(EffectSlot::default());
        let (channel, effect) = (Target::ChannelPluginParam { channel: 1, id: 40 }, Target::EffectPluginParam { insert: 1, slot: 0, id: 41 });
        assert_eq!((p.plugin_param(&channel), p.plugin_param(&effect)), (Some((7, 40)), Some((8, 41))));
        assert_eq!(p.automation_scale(&channel).map(|scale| scale.units(0.25)), Some(0.25), "the curve is the parameter's own 0..1");
        // The plugin keeps where its parameters stand, and the render sends it the curve.
        let before = p.clone();
        p.apply_automation(&effect, 1.0);
        assert!(p == before && p.automation_units(&effect).is_none() && p.automation_level(&effect).is_none());
        // A built-in plugin, or no plugin at all, has no such parameters.
        for gone in [
            Target::EffectPluginParam { insert: 1, slot: 1, id: 41 },
            Target::EffectPluginParam { insert: 1, slot: 2, id: 41 },
            Target::ChannelPluginParam { channel: 99, id: 40 },
        ] {
            assert!(p.plugin_param(&gone).is_none() && p.automation_scale(&gone).is_none() && !p.can_link(&gone), "{gone:?}");
        }
        let json = serde_json::to_string(&(&channel, &effect)).unwrap();
        assert_eq!(json, r#"[{"type":"channel-plugin-param","channel":1,"id":40},{"type":"effect-plugin-param","insert":1,"slot":0,"id":41}]"#);
        assert_eq!(serde_json::from_str::<(Target, Target)>(&json).unwrap(), (channel, effect));
    }

    #[test]
    fn pattern_length_rounds_up_to_bars() {
        let mut p = Project::default();
        assert_eq!(p.pattern_len(0), 384);
        assert_eq!(p.pattern_len(99), 384);
        // A step late in the bar's last cell rings past the bar line without adding a bar; a longer note adds one.
        p.patterns[0].notes.insert(1, vec![Note { start: 380, len: STEP, ..Note::default() }]);
        assert_eq!(p.pattern_len(0), 384);
        p.patterns[0].notes.insert(1, vec![Note { start: 380, len: STEP + 1, ..Note::default() }]);
        assert_eq!(p.pattern_len(0), 768);
        // A chord is melodic, not a step, so a short one across the bar line still adds a bar,
        // while a shifted step on another row beside it does not.
        let chord = |key| Note { start: 380, len: STEP, key, ..Note::default() };
        p.patterns[0].notes.insert(1, vec![chord(60), chord(64)]);
        assert_eq!(p.pattern_len(0), 768);
        p.patterns[0].notes.insert(1, vec![Note { start: 380, len: STEP, ..Note::default() }]);
        p.patterns[0].notes.insert(2, vec![Note { start: 372, len: STEP, ..Note::default() }]);
        assert_eq!(p.pattern_len(0), 384);
        p.patterns[0].notes.insert(1, vec![Note { start: 380, len: STEP + 1, ..Note::default() }]);
        assert_eq!(p.pattern_len(0), 768);
        // A set length wins either way, and a file's nonsense is capped.
        for (bars, len) in [(1, 384), (4, 1536), (u32::MAX, MAX_PATTERN_BARS * 384)] {
            p.patterns[0].bars = bars;
            assert_eq!(p.pattern_len(0), len);
        }
        assert_eq!(serde_json::from_str::<Pattern>(r#"{"name": "Old"}"#).unwrap().bars, 0);
        assert!(!p.patterns[0].step_on(1, 0) && !p.patterns[0].step_on(9, 0));
    }

    #[test]
    fn a_note_writes_its_portamento_flag_only_when_it_is_on() {
        let plain = serde_json::to_value(Note::default()).unwrap();
        assert!(plain.get("porta").is_none() && plain.get("slide").is_some(), "{plain}");
        let flagged = Note { porta: true, ..Note::default() };
        let json = serde_json::to_string(&flagged).unwrap();
        assert!(json.contains("\"porta\":true"));
        assert_eq!(serde_json::from_str::<Note>(&json).unwrap(), flagged);
        // A note from before the flag is a plain one.
        assert!(!serde_json::from_str::<Note>(r#"{"start": 0, "len": 24, "key": 60, "slide": true}"#).unwrap().porta);
    }

    #[test]
    fn a_note_writes_its_color_group_only_when_it_is_not_the_first() {
        assert!(serde_json::to_value(Note::default()).unwrap().get("color").is_none());
        let grouped = Note { color: 3, ..Note::default() };
        let json = serde_json::to_string(&grouped).unwrap();
        assert!(json.contains("\"color\":3"), "{json}");
        assert_eq!(serde_json::from_str::<Note>(&json).unwrap(), grouped);
        // A note from before the groups is in the first.
        assert_eq!(serde_json::from_str::<Note>(r#"{"start": 0, "len": 24, "key": 60}"#).unwrap().color, 0);
    }

    #[test]
    fn solo_overrides_mute() {
        let mut p = Project::default();
        p.channels[0].muted = true;
        assert!(!p.channel_audible(0) && p.channel_audible(1));
        p.channels[0].solo = true;
        assert!(p.channel_audible(0) && !p.channel_audible(1));
        p.mixer[2].solo = true;
        assert!(p.insert_audible(0) && p.insert_audible(2) && !p.insert_audible(1) && !p.insert_audible(999));
    }

    #[test]
    fn plugin_params_clamp_and_default() {
        let mut pl = Plugin::new(PluginKind::Reverb);
        assert!(pl.set_by_id("wet", 7.0));
        assert_eq!(pl.get(pl.kind.param_index("wet").unwrap()), 1.0);
        assert!(!pl.set_by_id("nope", 1.0));
        pl.params.clear();
        assert_eq!(pl.get(0), PluginKind::Reverb.params()[0].default);
        assert_eq!(pl.get(999), 0.0);
        for kind in PluginKind::ALL {
            assert!(!kind.params().is_empty() && !kind.label().is_empty());
            assert_eq!(Plugin::new(*kind).params.len(), kind.params().len());
        }
    }

    #[test]
    fn track_groups_are_held_to_one_run_of_tracks_each_and_left_out_of_a_file_without_them() {
        let saved = serde_json::to_value(Project::default()).unwrap();
        assert!(saved.get("track_groups").is_none() && saved["tracks"][0].get("group").is_none());
        let group = |id: u32| TrackGroup { id, name: format!("G{id}"), ..TrackGroup::default() };
        let mut tracks: Vec<Track> = [1, 1, 0, 1, 2, 2, 9, 3].iter().map(|&group| Track { group, ..Track::default() }).collect();
        // 0 and a second 2 are no ids, and 4 has no tracks; 9 and 3 are no groups the list has.
        let mut groups = vec![group(1), group(0), group(2), group(2), group(4)];
        // The 0, the second 2, the 1 apart from its run, the 9, the 3 and the empty 4.
        assert_eq!(settle_groups(&mut tracks, &mut groups), 6);
        assert_eq!(tracks.iter().map(|t| t.group).collect::<Vec<_>>(), [1, 1, 0, 0, 2, 2, 0, 0]);
        assert_eq!(groups.iter().map(|g| g.id).collect::<Vec<_>>(), [1, 2]);
        assert_eq!(settle_groups(&mut tracks, &mut groups), 0, "settled stays");
        let p = Project { tracks, track_groups: vec![TrackGroup { muted: true, ..group(2) }, group(1)], ..Project::default() };
        assert_eq!((p.group_of(4).map(|g| g.id), p.group_of(2)), (Some(2), None));
        assert_eq!((0..7).map(|t| p.track_audible(t)).collect::<Vec<_>>(), [true, true, true, true, false, false, true]);
    }
}
