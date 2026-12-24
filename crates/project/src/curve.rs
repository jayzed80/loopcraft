//! Automation curves: the points, the shape of the stretch after each, the LFO a clip can lay on
//! top, and the pure functions that read and thin them. Everything here is a function of the
//! clip and a position, so a bounce and the live output read the same values.

use serde::{Deserialize, Serialize};

use crate::{PPQ, Rgb, Scale, TEMPO_RANGE, Target, Tick};

/// How the curve gets from a point to the next one.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum CurveMode {
    /// One curve, bent by the tension; a straight line without.
    #[default]
    Single,
    /// Stays at the point's level and jumps at the next point.
    Hold,
    /// An S-curve (smoothstep).
    Smooth,
    /// Half a sine period: an S-curve that leaves and arrives more gently.
    HalfSine,
    /// [`AutoPoint::stairs`] equal steps.
    Stairs,
    /// [`AutoPoint::stairs`] pulses between the two levels; the tension sets how long each stays low.
    Pulse,
    /// Time reflections of the stepped shapes, including which side owns each discontinuity.
    ReversedHold,
    ReversedStairs,
    ReversedPulse,
}

impl CurveMode {
    pub const ALL: [CurveMode; 6] = [CurveMode::Single, CurveMode::Hold, CurveMode::Smooth, CurveMode::HalfSine, CurveMode::Stairs, CurveMode::Pulse];

    pub fn label(self) -> &'static str {
        match self {
            CurveMode::Single => "Single curve",
            CurveMode::Hold => "Hold",
            CurveMode::Smooth => "Smooth",
            CurveMode::HalfSine => "Half sine",
            CurveMode::Stairs => "Stairs",
            CurveMode::Pulse => "Pulse",
            CurveMode::ReversedHold => "Reversed hold",
            CurveMode::ReversedStairs => "Reversed stairs",
            CurveMode::ReversedPulse => "Reversed pulse",
        }
    }

    /// The mode of the reflected stretch. Its tension also changes sign.
    pub fn mirrored(self) -> Self {
        match self {
            Self::Hold => Self::ReversedHold,
            Self::ReversedHold => Self::Hold,
            Self::Stairs => Self::ReversedStairs,
            Self::ReversedStairs => Self::Stairs,
            Self::Pulse => Self::ReversedPulse,
            Self::ReversedPulse => Self::Pulse,
            mode => mode,
        }
    }

    fn reversed(self) -> bool {
        matches!(self, Self::ReversedHold | Self::ReversedStairs | Self::ReversedPulse)
    }

    pub fn held(self) -> bool {
        matches!(self, Self::Hold | Self::ReversedHold)
    }

    /// Whether the mode counts steps ([`AutoPoint::steps`]).
    pub fn stepped(self) -> bool {
        matches!(self, CurveMode::Stairs | CurveMode::Pulse | CurveMode::ReversedStairs | CurveMode::ReversedPulse)
    }
}

/// The steps a stairs or pulse stretch has when none are set, and the most it can have.
pub const DEFAULT_STEPS: u8 = 4;
pub const MAX_STEPS: u8 = 64;

fn is_default<T: Default + PartialEq>(value: &T) -> bool {
    *value == T::default()
}

/// A point of an automation curve, and the shape of the stretch from it to the next point. A
/// point that only gives tick and value (every point of an older file) starts a straight line.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct AutoPoint {
    pub tick: Tick,
    /// 0..1
    pub value: f32,
    /// At a jump with coincident points, this point owns the exact tick. Defaults to the last one.
    #[serde(default, skip_serializing_if = "is_default")]
    pub exact: bool,
    /// -1..1: how far the stretch after the point is bent. Above 0 it leaves late, below 0 early.
    #[serde(default, skip_serializing_if = "is_default")]
    pub tension: f32,
    #[serde(flatten, with = "point_mode")]
    pub mode: CurveMode,
    /// How many steps a stairs or pulse stretch has; 0 is [`DEFAULT_STEPS`].
    #[serde(default, skip_serializing_if = "is_default")]
    pub steps: u8,
}

// Older project readers understand the base mode and ignore the direction flag.
mod point_mode {
    use super::*;
    use serde::{Deserializer, Serializer};

    #[derive(Serialize, Deserialize)]
    struct Shape {
        #[serde(default, skip_serializing_if = "is_default")]
        mode: CurveMode,
        #[serde(default, skip_serializing_if = "is_default")]
        reversed: bool,
    }

    pub fn serialize<S: Serializer>(mode: &CurveMode, serializer: S) -> Result<S::Ok, S::Error> {
        let reversed = mode.reversed();
        Shape { mode: if reversed { mode.mirrored() } else { *mode }, reversed }.serialize(serializer)
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(deserializer: D) -> Result<CurveMode, D::Error> {
        let shape = Shape::deserialize(deserializer)?;
        Ok(if shape.reversed { shape.mode.mirrored() } else { shape.mode })
    }
}

impl AutoPoint {
    /// A point that starts a straight line.
    pub fn at(tick: Tick, value: f32) -> Self {
        AutoPoint { tick, value, ..AutoPoint::default() }
    }

    /// The tension inside its range, whatever a file holds.
    pub fn bend(&self) -> f32 {
        if self.tension.is_finite() { self.tension.clamp(-1.0, 1.0) } else { 0.0 }
    }

    pub fn stairs(&self) -> u8 {
        if self.steps == 0 { DEFAULT_STEPS } else { self.steps.min(MAX_STEPS) }
    }

    /// The tension at which a single curve has got `mid` (0..1) of the way when half the time has
    /// passed: what puts the middle of a stretch where a hand drags it.
    pub fn tension_for(mid: f32) -> f32 {
        // Half way in time a bent curve is at 0.5 to the power of 1 + 4 × tension.
        let late = |part: f32| ((-part.clamp(1e-6, 0.5).log2() - 1.0) / 4.0).min(1.0);
        if !mid.is_finite() {
            0.0
        } else if mid <= 0.5 {
            late(mid)
        } else {
            -late(1.0 - mid)
        }
    }

    /// Whether the stretch after the point is a straight line.
    pub fn straight(&self) -> bool {
        self.mode == CurveMode::Single && self.bend() == 0.0
    }

    /// How far the curve has got from this point's level to the next one's (0..1) when `x` (0..1)
    /// of the time between them has passed. It starts at 0 in every mode, and but for the pulse
    /// never falls.
    pub fn shape(&self, x: f32) -> f32 {
        self.interpolate(0.0, 1.0, f64::from(x), 1.0 - f64::from(x), 1.0, false)
    }

    /// Sample this stretch at a playback or drawing position between its points.
    pub fn level_at(&self, next: &Self, tick: f64) -> f32 {
        self.level(next, tick, false)
    }

    /// The level governing the interval right after `elapsed` ticks into this stretch, measured
    /// as [`AutoPoint::next_step`] measures its steps.
    pub fn level_after(&self, next: &Self, elapsed: f64) -> f32 {
        let span = f64::from(next.tick) - f64::from(self.tick);
        self.interpolate(self.value, next.value, elapsed, span - elapsed, span.max(1.0), true)
    }

    fn level(&self, next: &Self, tick: f64, following: bool) -> f32 {
        let start = f64::from(self.tick);
        let end = f64::from(next.tick);
        self.interpolate(self.value, next.value, tick - start, end - tick, (end - start).max(1.0), following)
    }

    fn pulse(&self) -> bool {
        matches!(self.mode, CurveMode::Pulse | CurveMode::ReversedPulse)
    }

    fn intervals(&self) -> u8 {
        self.stairs() * if self.pulse() { 2 } else { 1 }
    }

    /// Distance from the start of the stretch to its i-th interior transition, in playback order.
    fn step_offset(&self, i: u8, span: f64) -> f64 {
        let reversed = self.mode.reversed();
        let i = if reversed { self.intervals() - i } else { i };
        let tension = if reversed { -self.bend() } else { self.bend() };
        let steps = f64::from(self.stairs());
        let x = if self.pulse() {
            let duty = if i % 2 == 1 { f64::from(0.5 + 0.45 * tension) } else { 0.0 };
            (f64::from(i / 2) + duty) / steps
        } else {
            let level = f64::from(i) / steps;
            let power = 1.0 / f64::from(1.0 + 4.0 * tension.abs());
            if tension < 0.0 { 1.0 - (1.0 - level).powf(power) } else { level.powf(power) }
        };
        if reversed { span - span * x } else { span * x }
    }

    fn step_index(&self, span: f64, elapsed: f64) -> u8 {
        let (mut lo, mut hi) = (0, self.intervals());
        while hi - lo > 1 {
            let mid = lo + (hi - lo) / 2;
            let edge = self.step_offset(mid, span);
            if elapsed >= edge {
                lo = mid;
            } else {
                hi = mid;
            }
        }
        lo
    }

    /// The next interior step after a position in this stretch, measured from its start.
    pub fn next_step(&self, span: f64, elapsed: f64) -> Option<f64> {
        if !self.mode.stepped() {
            return None;
        }
        let next = self.step_index(span, elapsed) + 1;
        (next < self.intervals()).then(|| self.step_offset(next, span))
    }

    fn interpolate(&self, from: f32, to: f32, elapsed: f64, remaining: f64, span: f64, following: bool) -> f32 {
        // Measure from the original start before rounding to f32, even when playing backwards.
        let reversed = self.mode.reversed();
        if reversed && elapsed == 0.0 && !following {
            return from;
        }
        // Interval tempo and its schedules use the same boundaries. Exact point samples keep
        // the original shape and its ownership of the discontinuity when reflected.
        if following && self.mode.stepped() {
            let step = self.step_index(span, elapsed);
            let step = if reversed { self.intervals() - 1 - step } else { step };
            let level = if self.pulse() { f32::from(step % 2) } else { f32::from(step) / f32::from(self.stairs()) };
            let (a, b) = if reversed { (to, from) } else { (from, to) };
            return a + (b - a) * level;
        }
        let x = ((if reversed { remaining } else { elapsed }) / span) as f32;
        let tension = if reversed { -self.bend() } else { self.bend() };
        // The tension bends time. Without, time is left as it is: a straight line stays one to the bit.
        let bent = if tension > 0.0 {
            x.powf(1.0 + 4.0 * tension)
        } else if tension < 0.0 {
            1.0 - (1.0 - x).powf(1.0 - 4.0 * tension)
        } else {
            x
        };
        let steps = f32::from(self.stairs());
        let progress = match self.mode {
            CurveMode::Single => bent,
            CurveMode::Hold | CurveMode::ReversedHold => 0.0,
            CurveMode::Smooth => (bent * bent * (3.0 - 2.0 * bent)).min(1.0),
            CurveMode::HalfSine => 0.5 - 0.5 * (std::f32::consts::PI * bent).cos(),
            CurveMode::Stairs | CurveMode::ReversedStairs => (bent * steps).floor() / steps,
            CurveMode::Pulse | CurveMode::ReversedPulse => f32::from(u8::from((x * steps).fract() >= 0.5 + 0.45 * tension)),
        };
        let (start, end) = if reversed { (to, from) } else { (from, to) };
        start + (end - start) * progress
    }
}

/// The wave of a clip's LFO.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum LfoShape {
    #[default]
    Sine,
    Triangle,
    Saw,
    Square,
    /// A new level every cycle, held for it.
    Random,
}

impl LfoShape {
    pub const ALL: [LfoShape; 5] = [LfoShape::Sine, LfoShape::Triangle, LfoShape::Saw, LfoShape::Square, LfoShape::Random];

    pub fn label(self) -> &'static str {
        match self {
            LfoShape::Sine => "Sine",
            LfoShape::Triangle => "Triangle",
            LfoShape::Saw => "Saw",
            LfoShape::Square => "Square",
            LfoShape::Random => "Random hold",
        }
    }
}

/// The cycle lengths in beats a tempo-synced LFO is offered, and the range it takes; the clock's range in Hz.
pub const LFO_BEATS: [f32; 9] = [0.125, 0.25, 0.5, 1.0, 2.0, 4.0, 8.0, 16.0, 32.0];
pub const LFO_BEAT_RANGE: (f32, f32) = (1.0 / 32.0, 64.0);
pub const LFO_HZ_RANGE: (f32, f32) = (0.01, 40.0);

/// An oscillation laid over an automation clip's drawn curve. It is read off the position inside
/// the clip alone (the random shape hashes the number of the cycle), so it is the same on every pass.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Lfo {
    pub on: bool,
    pub shape: LfoShape,
    /// Timed by the song (`beats` quarter notes to a cycle) or by the clock (`hz`, at the stored tempo).
    pub sync: bool,
    pub beats: f32,
    pub hz: f32,
    /// 0..1 of the whole range.
    pub depth: f32,
    /// 0..1 of a cycle.
    pub phase: f32,
    /// Scales the drawn curve (between `1 - depth` of it and all of it) instead of adding to it.
    pub multiply: bool,
}

impl Default for Lfo {
    fn default() -> Self {
        Lfo { on: false, shape: LfoShape::Sine, sync: true, beats: 1.0, hz: 2.0, depth: 0.5, phase: 0.0, multiply: false }
    }
}

/// A number from a file inside its range; `fallback` for one that is no number.
fn sane(value: f32, (min, max): (f32, f32), fallback: f32) -> f32 {
    if value.is_finite() { value.clamp(min, max) } else { fallback }
}

impl Lfo {
    /// One cycle in ticks at `tempo`.
    pub fn cycle(&self, tempo: f32) -> f64 {
        if self.sync {
            f64::from(sane(self.beats, LFO_BEAT_RANGE, 1.0)) * f64::from(PPQ)
        } else {
            f64::from(sane(tempo, TEMPO_RANGE, 120.0)) * f64::from(PPQ) / 60.0 / f64::from(sane(self.hz, LFO_HZ_RANGE, 2.0))
        }
    }

    /// The wave (-1..1) at `tick` of the clip.
    pub fn wave(&self, tick: f64, tempo: f32) -> f32 {
        let turns = tick / self.cycle(tempo) + f64::from(sane(self.phase, (0.0, 1.0), 0.0));
        let (cycle, at) = (turns.floor(), (turns - turns.floor()) as f32);
        match self.shape {
            LfoShape::Sine => (std::f32::consts::TAU * at).sin(),
            LfoShape::Triangle => 4.0 * ((at + 0.75).fract() - 0.5).abs() - 1.0,
            LfoShape::Saw => 2.0 * at - 1.0,
            LfoShape::Square => {
                if at < 0.5 {
                    1.0
                } else {
                    -1.0
                }
            }
            LfoShape::Random => {
                // SplitMix64 of the cycle's number: every cycle its own level, the same on every pass.
                let mut z = (cycle as i64 as u64).wrapping_add(0x9e37_79b9_7f4a_7c15);
                z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
                z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
                ((z ^ (z >> 31)) >> 40) as f32 / (1u64 << 23) as f32 - 1.0
            }
        }
    }

    /// `level` of the drawn curve with the LFO on it; `level` itself while the LFO is off.
    pub fn apply(&self, level: f32, tick: f64, tempo: f32) -> f32 {
        if !self.on {
            return level;
        }
        let (depth, wave) = (sane(self.depth, (0.0, 1.0), 0.0), self.wave(tick, tempo));
        let moved = if self.multiply { level * (1.0 - depth * (0.5 - 0.5 * wave)) } else { level + 0.5 * depth * wave };
        moved.clamp(0.0, 1.0)
    }
}

fn is_one(value: &f32) -> bool {
    *value == 1.0
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct AutomationClip {
    pub name: String,
    pub color: Rgb,
    pub target: Target,
    /// Sorted by tick; each point shapes the stretch to the next ([`AutoPoint::shape`]), and the
    /// curve is flat before the first and after the last.
    pub points: Vec<AutoPoint>,
    #[serde(skip_serializing_if = "is_default")]
    pub lfo: Lfo,
    /// Output at the bottom and top of the curve after the LFO. Either can be higher.
    #[serde(skip_serializing_if = "is_default")]
    pub min: f32,
    #[serde(skip_serializing_if = "is_one")]
    pub max: f32,
    /// Starred in the browser: kept with the clip, so the star stays on it wherever it moves in
    /// the list and never passes to another project's clip.
    #[serde(skip_serializing_if = "is_default")]
    pub favorite: bool,
}

impl Default for AutomationClip {
    fn default() -> Self {
        AutomationClip {
            name: "Automation".into(),
            color: [206, 150, 84],
            target: Target::InsertVolume { insert: 0 },
            points: Vec::new(),
            lfo: Lfo::default(),
            min: 0.0,
            max: 1.0,
            favorite: false,
        }
    }
}

impl AutomationClip {
    /// The drawn curve's value at `tick`; `None` for a clip without points. The points either side
    /// are found by halving (they are sorted by tick), so a dense curve costs little more to read
    /// than a sparse one.
    pub fn curve_at(&self, tick: f64) -> Option<f32> {
        self.curve_level(tick, false)
    }

    fn curve_level(&self, tick: f64, following: bool) -> Option<f32> {
        let after = self.points.partition_point(|p| f64::from(p.tick) <= tick);
        let Some((a, before)) = self.points.get(..after)?.split_last() else { return self.points.first().map(|p| p.value) };
        if !following && tick == f64::from(a.tick) {
            return Some(before.iter().rev().take_while(|p| p.tick == a.tick).find(|p| p.exact).unwrap_or(a).value);
        }
        Some(self.points.get(after).map_or(a.value, |b| a.level(b, tick, following)))
    }

    /// The scale from the LFO's output to the target level.
    pub fn output_range(&self) -> Scale {
        Scale::linear(sane(self.min, (0.0, 1.0), 0.0), sane(self.max, (0.0, 1.0), 1.0))
    }

    /// Apply the clip's LFO and output range to a drawn level.
    pub fn output(&self, level: f32, tick: f64, tempo: f32) -> f32 {
        self.output_range().units(self.lfo.apply(level, tick, tempo))
    }

    /// What the clip sets its target to at `tick`, including the LFO and output range. `tempo` is
    /// the stored one, which times an LFO that runs by the clock.
    pub fn value_at(&self, tick: f64, tempo: f32) -> Option<f32> {
        self.curve_at(tick).map(|level| self.output(level, tick, tempo))
    }

    /// The value governing the interval immediately after `tick`, including at a jump.
    pub fn value_after(&self, tick: f64, tempo: f32) -> Option<f32> {
        self.curve_level(tick, true).map(|level| self.output(level, tick, tempo))
    }

    /// Whether the clip is straight lines between its points and nothing more.
    pub fn straight(&self) -> bool {
        !self.lfo.on && self.points.iter().all(AutoPoint::straight)
    }

    pub fn end(&self) -> Tick {
        self.points.last().map_or(0, |p| p.tick)
    }

    /// A placement excludes its end tick. Give a level reached only at the last point
    /// a step to play. At a shared tick the curve arrives at the first point and leaves
    /// at the last, even when the stretch leading up to them is a straight line.
    pub fn playback_end(&self) -> Tick {
        let Some(last) = self.points.last() else { return 0 };
        let first = self.points.partition_point(|p| p.tick < last.tick);
        let (earlier, on_end) = self.points.split_at(first);
        let first_level = on_end.first().map_or(last.value, |p| p.value);
        let arrival = match earlier.last() {
            Some(p) if p.mode == CurveMode::Hold => p.value,
            Some(p) if p.mode == CurveMode::Stairs => {
                let steps = f32::from(p.stairs());
                p.value + (first_level - p.value) * ((steps - 1.0) / steps)
            }
            _ => first_level,
        };
        if arrival == last.value { last.tick } else { last.tick.saturating_add(crate::STEP).min(crate::MAX_TICK) }
    }
}

/// Thins a curve (Ramer–Douglas–Peucker, measured in level): which of `points` (sorted by tick)
/// stay when every point is dropped that a straight line between the ones kept passes within
/// `tolerance` of. The first and the last stay, and so does every point that starts a stretch
/// that is no straight line, with the point that stretch ends at.
pub fn simplify(points: &[AutoPoint], tolerance: f32) -> Vec<bool> {
    let mut keep: Vec<bool> = (0..points.len()).map(|i| i == 0 || i + 1 == points.len()).collect();
    for i in (0..points.len()).filter(|i| points.get(*i).is_some_and(|point| !point.straight())) {
        keep.iter_mut().skip(i).take(2).for_each(|kept| *kept = true);
    }
    let kept: Vec<usize> = (0..points.len()).filter(|i| keep.get(*i) == Some(&true)).collect();
    let mut open: Vec<(usize, usize)> = kept.windows(2).filter_map(|w| Some((*w.first()?, *w.get(1)?))).collect();
    while let Some((lo, hi)) = open.pop() {
        let (Some(a), Some(b)) = (points.get(lo), points.get(hi)) else { continue };
        let span = f64::from(b.tick.saturating_sub(a.tick)).max(1.0);
        let off = |p: &AutoPoint| (p.value - (a.value + (b.value - a.value) * (f64::from(p.tick.saturating_sub(a.tick)) / span) as f32)).abs();
        let far = points.iter().enumerate().take(hi).skip(lo + 1).map(|(i, p)| (i, off(p))).max_by(|x, y| x.1.total_cmp(&y.1));
        if let Some((i, _)) = far.filter(|(_, distance)| *distance > tolerance)
            && let Some(kept) = keep.get_mut(i)
        {
            *kept = true;
            open.extend([(lo, i), (i, hi)]);
        }
    }
    keep
}

#[cfg(test)]
mod tests {
    use super::*;

    fn clip(points: &[AutoPoint]) -> AutomationClip {
        AutomationClip { points: points.to_vec(), ..AutomationClip::default() }
    }

    /// What the curve was before points had shapes: a straight line between two of them.
    fn line(a: AutoPoint, b: AutoPoint, tick: f64) -> f32 {
        a.value + (b.value - a.value) * ((tick - f64::from(a.tick)) / f64::from(b.tick - a.tick).max(1.0)) as f32
    }

    #[test]
    fn flipped_points_save_with_modes_understood_by_older_readers() {
        // The point reader in format 3 accepts only these six mode names and ignores
        // unknown point fields. Exercise that schema on the points from a saved project.
        #[derive(Deserialize)]
        #[serde(rename_all = "kebab-case")]
        enum PreviousMode {
            Single,
            Hold,
            Smooth,
            HalfSine,
            Stairs,
            Pulse,
        }
        #[derive(Deserialize)]
        struct PreviousPoint {
            mode: PreviousMode,
        }
        let points = [CurveMode::ReversedHold, CurveMode::ReversedStairs, CurveMode::ReversedPulse]
            .into_iter()
            .enumerate()
            .map(|(i, mode)| AutoPoint { mode, ..AutoPoint::at(i as Tick, 0.5) })
            .collect();
        let mut project = crate::Project::default();
        project.automation.push(AutomationClip { points, ..Default::default() });
        let saved = serde_json::to_value(&project).unwrap();
        let old: Vec<PreviousPoint> = serde_json::from_value(saved["automation"][0]["points"].clone()).unwrap();
        assert!(matches!(
            old.as_slice(),
            [PreviousPoint { mode: PreviousMode::Hold }, PreviousPoint { mode: PreviousMode::Stairs }, PreviousPoint { mode: PreviousMode::Pulse }]
        ));
        assert_eq!(serde_json::from_value::<crate::Project>(saved).unwrap(), project);
    }

    #[test]
    fn automation_range_follows_the_lfo_and_defaults_to_the_original_curve() {
        let mut auto = clip(&[AutoPoint::at(0, 0.0), AutoPoint::at(96, 1.0)]);
        let old = serde_json::to_value(&auto).unwrap();
        assert!(old.get("min").is_none() && old.get("max").is_none());
        assert_eq!(serde_json::from_value::<AutomationClip>(old).unwrap(), auto);
        auto.min = 0.9;
        auto.max = 0.1;
        auto.lfo = Lfo { on: true, depth: 1.0, phase: 0.25, ..Lfo::default() };
        assert!((auto.value_at(0.0, 120.0).unwrap() - 0.5).abs() < 1e-6);
        assert_eq!(auto.value_after(96.0, 120.0), Some(0.1));
        auto.min = f32::NAN;
        auto.max = 2.0;
        assert_eq!(auto.value_at(0.0, 120.0), Some(0.5));
    }

    #[test]
    fn a_point_without_a_shape_is_the_straight_line_it_was_bit_for_bit() {
        let (a, b, c) = (AutoPoint::at(0, 0.2), AutoPoint::at(384, 0.7), AutoPoint::at(500, 0.1));
        let auto = clip(&[a, b, c]);
        for step in 0..=2000 {
            let tick = f64::from(step) * 0.25;
            let was = if tick >= 500.0 {
                c.value
            } else if tick >= 384.0 {
                line(b, c, tick)
            } else {
                line(a, b, tick)
            };
            assert_eq!(auto.value_at(tick, 140.0).map(f32::to_bits), Some(was.to_bits()), "{tick}");
        }
        assert!(auto.straight() && clip(&[]).value_at(0.0, 120.0).is_none());
        // An older file's point has no shape, and a point without one is written as it was.
        let old: AutoPoint = serde_json::from_str(r#"{"tick": 5, "value": 0.5}"#).unwrap();
        assert_eq!((old, serde_json::to_string(&old).unwrap().as_str()), (AutoPoint::at(5, 0.5), r#"{"tick":5,"value":0.5}"#));
        assert!(!serde_json::to_string(&auto).unwrap().contains("lfo"));
    }

    #[test]
    fn every_shape_meets_its_points_and_all_but_the_pulse_only_rise() {
        for mode in CurveMode::ALL {
            for tension in [-1.0, -0.4, 0.0, 0.3, 1.0, f32::NAN, 9.0] {
                for steps in [0, 1, 3, 200] {
                    let a = AutoPoint { tick: 96, value: 0.25, tension, mode, steps, ..AutoPoint::default() };
                    let auto = clip(&[AutoPoint::at(0, 0.9), a, AutoPoint::at(480, 0.75)]);
                    let what = format!("{mode:?} {tension} {steps}");
                    assert_eq!((auto.curve_at(96.0), auto.curve_at(480.0), auto.curve_at(9e9)), (Some(0.25), Some(0.75), Some(0.75)), "{what}");
                    let levels: Vec<f32> = (96..480).map(|tick| auto.curve_at(f64::from(tick)).unwrap()).collect();
                    assert!(levels.iter().all(|v| (0.25..=0.75).contains(v)), "{what}");
                    // To a rounding error: where a bent curve is all but flat, its last bit may waver.
                    assert!(mode == CurveMode::Pulse || levels.windows(2).all(|w| w[0] <= w[1] + 1e-6), "{what}");
                }
            }
        }
        let levels = |a: AutoPoint| {
            let auto = clip(&[a, AutoPoint::at(400, 1.0)]);
            [0.0, 99.0, 100.0, 200.0, 399.0].map(|tick| auto.curve_at(tick).unwrap())
        };
        assert_eq!(levels(AutoPoint { mode: CurveMode::Hold, tension: 0.7, ..AutoPoint::default() }), [0.0; 5]);
        assert_eq!(levels(AutoPoint { mode: CurveMode::Stairs, ..AutoPoint::default() }), [0.0, 0.0, 0.25, 0.5, 0.75]);
        assert_eq!(levels(AutoPoint { mode: CurveMode::Pulse, steps: 2, ..AutoPoint::default() }), [0.0, 0.0, 1.0, 0.0, 1.0]);
        // Tension above 0 leaves late, below 0 early; the S-curves cross the middle half way.
        let mid = |mode, tension| clip(&[AutoPoint { mode, tension, ..AutoPoint::default() }, AutoPoint::at(400, 1.0)]).curve_at(200.0).unwrap();
        assert!(mid(CurveMode::Single, 0.5) < 0.2 && mid(CurveMode::Single, -0.5) > 0.8 && mid(CurveMode::Single, 0.0) == 0.5);
        assert!((mid(CurveMode::Smooth, 0.0) - 0.5).abs() < 1e-6 && (mid(CurveMode::HalfSine, 0.0) - 0.5).abs() < 1e-6);
        // A dragged handle asks for the tension that puts the middle of the stretch under it.
        for wanted in [0.05, 0.2, 0.5, 0.8, 0.95] {
            assert!((mid(CurveMode::Single, AutoPoint::tension_for(wanted)) - wanted).abs() < 1e-4, "{wanted}");
        }
        assert_eq!([0.0, 1.0, 0.5, f32::NAN, -3.0].map(AutoPoint::tension_for), [1.0, -1.0, 0.0, 0.0, 1.0]);
    }

    #[test]
    fn the_lfo_is_a_function_of_the_position_alone() {
        let flat = |lfo: Lfo| AutomationClip { lfo, ..clip(&[AutoPoint::at(0, 0.5), AutoPoint::at(960, 0.5)]) };
        let on = Lfo { on: true, depth: 1.0, ..Lfo::default() };
        // A sine a beat long, half the range deep either way; off, the curve is left alone.
        let sine = flat(on);
        let at = |auto: &AutomationClip, tick: f64| auto.value_at(tick, 120.0).unwrap();
        assert!((at(&sine, 0.0) - 0.5).abs() < 1e-6 && (at(&sine, 24.0) - 1.0).abs() < 1e-6 && (at(&sine, 72.0) - 0.0).abs() < 1e-6);
        assert!(!sine.straight() && at(&flat(Lfo { on: false, ..on }), 24.0) == 0.5);
        assert!((at(&flat(Lfo { phase: 0.25, ..on }), 0.0) - 1.0).abs() < 1e-6);
        // Multiplying takes away from the curve, down to nothing at full depth.
        let scaled = flat(Lfo { multiply: true, ..on });
        assert!((at(&scaled, 24.0) - 0.5).abs() < 1e-6 && at(&scaled, 72.0).abs() < 1e-6);
        // By the clock: 2 Hz at 120 BPM is a beat, at 60 BPM half a beat.
        let clock = flat(Lfo { sync: false, hz: 2.0, ..on });
        assert!((clock.value_at(24.0, 120.0).unwrap() - 1.0).abs() < 1e-6 && (clock.value_at(12.0, 60.0).unwrap() - 1.0).abs() < 1e-6);
        for shape in LfoShape::ALL {
            let auto = flat(Lfo { shape, ..on });
            let levels: Vec<f32> = (0..960).map(|tick| at(&auto, f64::from(tick))).collect();
            assert!(levels.iter().all(|v| (0.0..=1.0).contains(v)), "{shape:?}");
            assert!(levels.iter().any(|v| *v > 0.7) && levels.iter().any(|v| *v < 0.3), "{shape:?} moves");
            assert_eq!(levels, (0..960).map(|tick| at(&auto, f64::from(tick))).collect::<Vec<_>>(), "{shape:?} repeats");
        }
        // Random holds one level a cycle and takes another for the next.
        let random = flat(Lfo { shape: LfoShape::Random, ..on });
        assert!(at(&random, 0.0) == at(&random, 95.0) && at(&random, 95.0) != at(&random, 96.0));
        // Nonsense from a file is brought into range, never a NaN.
        let wild = flat(Lfo { beats: f32::NAN, hz: 0.0, depth: f32::INFINITY, phase: f32::NAN, ..on });
        assert!(wild.value_at(10.0, f32::NAN).unwrap().is_finite() && flat(Lfo { sync: false, ..wild.lfo }).value_at(10.0, 0.0).unwrap().is_finite());
        let json = serde_json::to_string(&sine).unwrap();
        assert!(json.contains(r#""shape":"sine""#) && serde_json::from_str::<AutomationClip>(&json).unwrap() == sine, "{json}");
    }

    #[test]
    fn simplifying_drops_what_a_straight_line_already_says() {
        // A ramp with a bump: the points on the ramp go, the bump and the ends stay.
        let ramp: Vec<AutoPoint> = (0..=10).map(|i| AutoPoint::at(i * 10, if i == 5 { 0.9 } else { i as f32 / 10.0 })).collect();
        let kept = |points: &[AutoPoint], tolerance| simplify(points, tolerance).iter().enumerate().filter(|(_, k)| **k).map(|(i, _)| i).collect::<Vec<_>>();
        assert_eq!(kept(&ramp, 0.01), [0, 4, 5, 6, 10]);
        assert_eq!(kept(&ramp, 0.5), [0, 10]);
        // A shaped stretch keeps both its ends.
        let mut shaped = ramp.clone();
        shaped[2].mode = CurveMode::Hold;
        assert_eq!(kept(&shaped, 0.5), [0, 2, 3, 10]);
        assert_eq!((simplify(&[], 0.1), simplify(&ramp[..1], 0.1), simplify(&ramp[..2], 0.1)), (vec![], vec![true], vec![true, true]));
    }
}
